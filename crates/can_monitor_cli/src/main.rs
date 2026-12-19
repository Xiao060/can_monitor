mod mcp;

use std::collections::HashMap;
use std::env;
use std::path::Path;
use std::process::ExitCode;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use can_monitor_core::store::TraceFilter;
use can_monitor_core::{
    ArbBaud, CanChannelConfig, CanFrame, CustomTiming, DataBaud, MAX_HW_FILTERS_PER_CHANNEL,
    SystemControl,
};
use can_monitor_driver::ai_bridge::{
    AiBusSummaryDto, analyze_log_file, arb_from_kbps, build_ai_bus_summary, data_from_kbps,
    enrich_trace_row, hex_spaced, load_dbcs_into, load_eds_into, parse_hex_bytes, parse_kbps,
    parse_u32_auto,
};
use can_monitor_driver::local_api::{LocalApiClient, LocalApiHealth, default_discovery_path};
use can_monitor_driver::{
    CanSession, DataRule, SendFrameRequest, StartChannelsRequest, WireEvent, ZqwlPort,
    scan_zqwl_devices,
};
use can_monitor_log::LogFormat;
use can_monitor_proto::uds::{IsoTpConfig, UdsStepDto};

#[derive(Default)]
struct GuiTargetOpts {
    force_gui: bool,
    force_standalone: bool,
    api_url: Option<String>,
    api_token: Option<String>,
}

fn try_parse_gui_opt(args: &[String], i: &mut usize, opts: &mut GuiTargetOpts) -> bool {
    match args[*i].as_str() {
        "--gui" => {
            opts.force_gui = true;
            *i += 1;
            true
        }
        "--standalone" => {
            opts.force_standalone = true;
            *i += 1;
            true
        }
        "--api-url" if *i + 1 < args.len() => {
            opts.api_url = Some(args[*i + 1].clone());
            opts.force_gui = true;
            *i += 2;
            true
        }
        "--api-token" if *i + 1 < args.len() => {
            opts.api_token = Some(args[*i + 1].clone());
            *i += 2;
            true
        }
        _ => false,
    }
}

/// Resolves whether a CLI command should share a running GUI session via Local API.
fn resolve_gui_client(
    opts: &GuiTargetOpts,
    explicit_port: Option<&str>,
) -> Result<Option<(LocalApiClient, LocalApiHealth)>, String> {
    if opts.force_standalone {
        return Ok(None);
    }
    if let Some(ref url) = opts.api_url {
        let token = opts
            .api_token
            .as_deref()
            .ok_or("--api-url requires --api-token <token>")?;
        let client = LocalApiClient::from_url_and_token(url, token)?;
        let health = client.health()?;
        return Ok(Some((client, health)));
    }
    if opts.force_gui {
        return LocalApiClient::discover_live()
            .map(Some)
            .ok_or_else(|| {
                format!(
                    "未检测到运行中的 CAN Monitor 桌面窗口（发现文件: {}）",
                    default_discovery_path().display()
                )
            });
    }
    // Auto-share only if user didn't explicitly request mock://... and GUI is actively connected.
    if explicit_port.is_some_and(|p| p.starts_with("mock://")) {
        return Ok(None);
    }
    if let Some((client, health)) = LocalApiClient::discover_live()
        && health.connected
    {
        eprintln!(
            "[info] sharing active GUI session at {} ({})",
            client.info.url,
            health.port_name.as_deref().unwrap_or("connected")
        );
        return Ok(Some((client, health)));
    }
    Ok(None)
}

fn resolve_port(explicit: Option<String>) -> Result<String, String> {
    if let Some(p) = explicit {
        return Ok(p);
    }
    CanSession::list_devices()
        .into_iter()
        .find(|d| !d.is_mock)
        .map(|d| d.port_name)
        .ok_or_else(|| {
            "no CAN analyzer found (TSMaster / H7-TOOL / SocketCAN / PCAN / ZQWL); pass --port mock://virtual-200u for virtual mode"
                .into()
        })
}

fn resolve_zqwl_port(explicit: Option<String>) -> Result<String, String> {
    if let Some(p) = explicit {
        return Ok(p);
    }
    let devs = scan_zqwl_devices().map_err(|e| format!("scan failed: {e}"))?;
    devs.into_iter()
        .next()
        .map(|d| d.port_name)
        .ok_or_else(|| "no ZQWL-CANFD USB device found (VID 0x3562)".into())
}

fn print_json<T: serde::Serialize>(val: &T) -> Result<(), String> {
    let s = serde_json::to_string_pretty(val).map_err(|e| e.to_string())?;
    println!("{s}");
    Ok(())
}

fn print_human_summary(summary: &AiBusSummaryDto) {
    println!(
        "Frames: stored={} matched={} (Rx={}, Tx={}) | Unique IDs={}",
        summary.total_stored,
        summary.total_matched,
        summary.total_rx,
        summary.total_tx,
        summary.unique_ids.len()
    );
    if !summary.unique_ids.is_empty() {
        println!(
            "{:<4} {:<3} {:<10} {:<4} {:<8} {:<10} {:<24} {}",
            "CH", "DIR", "ID", "LEN", "COUNT", "PERIOD_MS", "DBC", "LATEST"
        );
        for u in &summary.unique_ids {
            let dbc_name = u
                .decoded
                .as_ref()
                .map(|d| d.message_name.as_str())
                .unwrap_or("-");
            println!(
                "CAN{} {:<3} {:<10} {:<4} {:<8} {:<10.2} {:<24} {}",
                u.channel,
                u.direction,
                u.id_hex,
                u.len,
                u.count,
                u.period_ms,
                dbc_name,
                u.latest_hex
            );
        }
    }
    if !summary.dbc_signal_stats.is_empty() {
        println!("\nDBC Signals ({}):", summary.dbc_signal_stats.len());
        for s in &summary.dbc_signal_stats {
            let enum_str = s
                .latest_enum
                .as_deref()
                .map(|e| format!(" [{e}]"))
                .unwrap_or_default();
            let unit = if s.unit.is_empty() {
                String::new()
            } else {
                format!(" {}", s.unit)
            };
            println!(
                "  {}.{}: latest={:.3}{}{} (min={:.3}, max={:.3}, n={})",
                s.message, s.signal, s.latest, unit, enum_str, s.min, s.max, s.samples
            );
        }
    }
    if let Some(co) = &summary.canopen {
        println!(
            "\nCANopen: {} node(s), {} recent event(s)",
            co.nodes.len(),
            co.recent_events.len()
        );
        for n in &co.nodes {
            println!(
                "  Node {} (0x{:02X}): state={} hb={} sdo={} emcy={}",
                n.node_id, n.node_id, n.nmt_state, n.heartbeat_count, n.sdo_count, n.emcy_count
            );
        }
    }
    if let Some(j) = &summary.j1939 {
        println!(
            "\nJ1939: {} PGN(s), {} DTC(s), {} multipacket(s)",
            j.pgns.len(),
            j.dtcs.len(),
            j.multipackets.len()
        );
        for d in &j.dtcs {
            println!(
                "  {} SA=0x{:02X} SPN={} FMI={} OC={} ({})",
                d.kind, d.sa, d.spn, d.fmi, d.oc, d.fmi_desc
            );
        }
    }
}

fn cmd_scan(args: &[String]) -> Result<(), String> {
    let mut as_json = false;
    for a in args {
        match a.as_str() {
            "--json" => as_json = true,
            other => return Err(format!("unknown argument for scan: {other}")),
        }
    }
    if as_json {
        return print_json(&CanSession::list_devices());
    }
    let devs: Vec<_> = CanSession::list_devices()
        .into_iter()
        .filter(|d| !d.is_mock)
        .collect();
    if devs.is_empty() {
        println!("No CAN/CANFD devices found (TSMaster / H7-TOOL / SocketCAN / PCAN / ZQWL).");
        return Ok(());
    }
    for (i, d) in devs.iter().enumerate() {
        println!(
            "[{i}] {} | {:04X}:{:04X} ({}, {}ch, FD={}) | SN={} | {}",
            d.port_name,
            d.vid,
            d.pid,
            d.kind.label(),
            d.channel_count,
            d.supports_fd,
            d.usb_serial.as_deref().unwrap_or("-"),
            d.label,
        );
    }
    Ok(())
}

fn cmd_info(args: &[String]) -> Result<(), String> {
    let mut port_arg = None;
    let mut show_filters = false;
    let mut as_json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--port" | "-p" if i + 1 < args.len() => {
                port_arg = Some(args[i + 1].clone());
                i += 2;
            }
            "--filters" => {
                show_filters = true;
                i += 1;
            }
            "--json" => {
                as_json = true;
                i += 1;
            }
            other => return Err(format!("unknown argument for info: {other}")),
        }
    }
    let port_name = resolve_zqwl_port(port_arg)?;
    if !as_json {
        println!("Opening {port_name} ...");
    }
    let mut dev = ZqwlPort::open(&port_name).map_err(|e| e.to_string())?;
    // Ensure device is in config mode in case a previous session left a channel running.
    dev.stop_all_channels().map_err(|e| e.to_string())?;

    let info = dev.read_device_info().map_err(|e| e.to_string())?;
    let sn = dev.read_serial().map_err(|e| e.to_string())?;
    if as_json {
        let mut ch_list = Vec::new();
        for ch in 0..2u8 {
            let (cfg, raw) = dev.read_can_params(ch).map_err(|e| e.to_string())?;
            let mut filters = Vec::new();
            if show_filters {
                for g in 0..MAX_HW_FILTERS_PER_CHANNEL {
                    let (flt, _) = dev.read_filter(ch, g).map_err(|e| e.to_string())?;
                    if flt.enabled || g == 0 {
                        filters.push(json!({
                            "group": g,
                            "enabled": flt.enabled,
                            "isExtended": flt.is_extended,
                            "acceptanceId": format!("0x{:08X}", flt.acceptance_id),
                            "mask": format!("0x{:08X}", flt.mask),
                        }));
                    }
                }
            }
            ch_list.push(json!({
                "channel": ch,
                "useCustomBaud": cfg.use_custom_baud,
                "arbKbps": cfg.arb_baud.kbps(),
                "dataKbps": cfg.data_baud.kbps(),
                "filterMasterEnable": cfg.filter_master_enable,
                "rawHex": hex_spaced(&raw),
                "filters": filters,
            }));
        }
        return print_json(&json!({
            "port": port_name,
            "model": info.model,
            "firmware": info.firmware,
            "hwSerial": hex_spaced(&sn),
            "channels": ch_list,
        }));
    }

    println!("Model    : {}", info.model);
    println!("Firmware : {}", info.firmware);
    println!("HW Serial: {}", hex_spaced(&sn));

    for ch in 0..2u8 {
        let (cfg, raw) = dev.read_can_params(ch).map_err(|e| e.to_string())?;
        println!(
            "CAN{ch} Cfg : custom={} preset={}/{} kbps filter_master={} reserved=[{:02X}, {:02X}]",
            cfg.use_custom_baud,
            cfg.arb_baud.kbps(),
            cfg.data_baud.kbps(),
            cfg.filter_master_enable,
            cfg.reserved[0],
            cfg.reserved[1],
        );
        println!(
            "          arb_timing(sjw={} tseg1={} tseg2={} brp={}) data_timing(sjw={} tseg1={} tseg2={} brp={})",
            cfg.arb_timing.sjw,
            cfg.arb_timing.tseg1,
            cfg.arb_timing.tseg2,
            cfg.arb_timing.brp,
            cfg.data_timing.sjw,
            cfg.data_timing.tseg1,
            cfg.data_timing.tseg2,
            cfg.data_timing.brp,
        );
        println!("          raw: {}", hex_spaced(&raw));

        if show_filters {
            for g in 0..MAX_HW_FILTERS_PER_CHANNEL {
                let (flt, _) = dev.read_filter(ch, g).map_err(|e| e.to_string())?;
                if flt.enabled || g == 0 {
                    println!(
                        "          filter[{g:02}]: enabled={} ext={} id=0x{:08X} mask=0x{:08X}",
                        flt.enabled, flt.is_extended, flt.acceptance_id, flt.mask
                    );
                }
            }
        }
    }
    Ok(())
}

fn cmd_calc(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("usage: can_monitor_cli calc <baud_hz> [sample_point_pct]".into());
    }
    let baud: u32 = args[0]
        .parse()
        .map_err(|_| format!("invalid baud_hz: {}", args[0]))?;
    let sp: f64 = args
        .get(1)
        .map(|s| s.parse().map_err(|_| format!("invalid sample_point_pct: {s}")))
        .transpose()?
        .unwrap_or(80.0);
    let t = CustomTiming::solve(baud, sp).ok_or("no valid timing found")?;
    println!(
        "Target={} Hz ({:.1}%) => SJW={} TSEG1={} TSEG2={} BRP={} | Actual={:.2} Hz, SP={:.2}%",
        baud,
        sp,
        t.sjw,
        t.tseg1,
        t.tseg2,
        t.brp,
        t.baud_hz().unwrap(),
        t.sample_point_pct().unwrap()
    );
    Ok(())
}

fn cmd_monitor(args: &[String]) -> Result<(), String> {
    let mut port_arg = None;
    let mut arb_kbps = 500u32;
    let mut data_kbps = 2000u32;
    let mut seconds = 5u64;
    let mut raw_hb = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--port" | "-p" if i + 1 < args.len() => {
                port_arg = Some(args[i + 1].clone());
                i += 2;
            }
            "--arb" if i + 1 < args.len() => {
                arb_kbps = parse_kbps(&args[i + 1])?;
                i += 2;
            }
            "--data" if i + 1 < args.len() => {
                data_kbps = parse_kbps(&args[i + 1])?;
                i += 2;
            }
            "--seconds" | "-t" if i + 1 < args.len() => {
                seconds = args[i + 1]
                    .parse()
                    .map_err(|_| format!("invalid seconds: {}", args[i + 1]))?;
                i += 2;
            }
            "--raw-hb" => {
                raw_hb = true;
                i += 1;
            }
            other => return Err(format!("unknown argument for monitor: {other}")),
        }
    }

    let arb = ArbBaud::from_kbps(arb_kbps)
        .ok_or_else(|| format!("unsupported preset arb kbps: {arb_kbps}"))?;
    let data = DataBaud::from_kbps(data_kbps)
        .ok_or_else(|| format!("unsupported preset data kbps: {data_kbps}"))?;
    let port_name = resolve_zqwl_port(port_arg)?;
    let mut dev = ZqwlPort::open(&port_name).map_err(|e| e.to_string())?;
    dev.stop_all_channels().map_err(|e| e.to_string())?;

    for ch in 0..2u8 {
        dev.write_can_params(&CanChannelConfig::preset(ch, arb, data))
            .map_err(|e| e.to_string())?;
    }
    dev.set_system_control(&SystemControl {
        save_to_flash: false,
        reset: false,
        channel_enable: [true, true, false, false],
    })
    .map_err(|e| e.to_string())?;

    println!(
        "Monitoring {port_name} (CAN0 & CAN1 @ {arb_kbps}k/{data_kbps}k) for {seconds}s ..."
    );
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut events = Vec::with_capacity(64);
    let mut rx_count = 0u64;
    let mut hb_count = 0u64;

    while Instant::now() < end {
        events.clear();
        dev.poll_events(&mut events).map_err(|e| e.to_string())?;
        for ev in &events {
            match ev {
                WireEvent::Heartbeat { heartbeat, raw } => {
                    hb_count += 1;
                    let c0 = heartbeat.channels[0];
                    let c1 = heartbeat.channels[1];
                    println!(
                        "[HB #{hb_count}] CAN0(en={} st={} tx={} rx={} tec={} rec={}) | CAN1(en={} st={} tx={} rx={} tec={} rec={})",
                        c0.enabled,
                        c0.bus_state.map(|s| s.to_string()).unwrap_or_default(),
                        c0.tx_fps,
                        c0.rx_fps,
                        c0.tec,
                        c0.rec,
                        c1.enabled,
                        c1.bus_state.map(|s| s.to_string()).unwrap_or_default(),
                        c1.tx_fps,
                        c1.rx_fps,
                        c1.tec,
                        c1.rec,
                    );
                    if raw_hb {
                        println!("         raw: {}", hex_spaced(raw));
                    }
                }
                WireEvent::CanFrame(f) => {
                    rx_count += 1;
                    println!(
                        "[{:>10}us] CAN{} {} {} {:08X} [{}] {}",
                        f.timestamp_us,
                        f.channel,
                        if f.is_fd {
                            if f.is_brs { "FD+BRS" } else { "FD" }
                        } else {
                            "CAN"
                        },
                        if f.is_extended { "EXT" } else { "STD" },
                        f.id,
                        f.len,
                        hex_spaced(f.payload()),
                    );
                }
                WireEvent::Config(_) => {}
            }
        }
    }

    let _ = dev.stop_all_channels();
    println!(
        "Done: rx_frames={rx_count}, heartbeats={hb_count}, dropped_bytes={}",
        dev.dropped_bytes()
    );
    Ok(())
}

fn cmd_loopback(args: &[String]) -> Result<(), String> {
    let mut port_arg = None;
    let mut arb_kbps = 1000u32;
    let mut data_kbps = 5000u32;
    let mut is_fd = false;
    let mut is_brs = false;
    let mut payload_len = 8u8;
    let mut count = 1000u32;
    let mut pace_us_override: Option<f64> = None;
    let mut raw_hb = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--port" | "-p" if i + 1 < args.len() => {
                port_arg = Some(args[i + 1].clone());
                i += 2;
            }
            "--arb" if i + 1 < args.len() => {
                arb_kbps = parse_kbps(&args[i + 1])?;
                i += 2;
            }
            "--data" if i + 1 < args.len() => {
                data_kbps = parse_kbps(&args[i + 1])?;
                i += 2;
            }
            "--fd" => {
                is_fd = true;
                i += 1;
            }
            "--brs" => {
                is_fd = true;
                is_brs = true;
                i += 1;
            }
            "--len" if i + 1 < args.len() => {
                payload_len = args[i + 1]
                    .parse()
                    .map_err(|_| format!("invalid len: {}", args[i + 1]))?;
                if payload_len > 8 {
                    is_fd = true;
                }
                i += 2;
            }
            "--count" | "-n" if i + 1 < args.len() => {
                count = args[i + 1]
                    .parse()
                    .map_err(|_| format!("invalid count: {}", args[i + 1]))?;
                i += 2;
            }
            "--pace-us" if i + 1 < args.len() => {
                pace_us_override = Some(
                    args[i + 1]
                        .parse()
                        .map_err(|_| format!("invalid pace-us: {}", args[i + 1]))?,
                );
                i += 2;
            }
            "--raw-hb" => {
                raw_hb = true;
                i += 1;
            }
            other => return Err(format!("unknown argument for loopback: {other}")),
        }
    }

    let arb = ArbBaud::from_kbps(arb_kbps)
        .ok_or_else(|| format!("unsupported preset arb kbps: {arb_kbps}"))?;
    let data = DataBaud::from_kbps(data_kbps)
        .ok_or_else(|| format!("unsupported preset data kbps: {data_kbps}"))?;
    let port_name = resolve_port(port_arg)?;

    if port_name.starts_with(can_monitor_driver::TSMASTER_PREFIX) {
        return run_tsmaster_loopback(
            &port_name,
            arb_kbps,
            data_kbps,
            is_fd,
            is_brs,
            payload_len,
            count,
            pace_us_override,
        );
    }

    let mut tx_dev = ZqwlPort::open(&port_name).map_err(|e| e.to_string())?;
    tx_dev.stop_all_channels().map_err(|e| e.to_string())?;

    for ch in 0..2u8 {
        tx_dev
            .write_can_params(&CanChannelConfig::preset(ch, arb, data))
            .map_err(|e| e.to_string())?;
    }
    tx_dev
        .set_system_control(&SystemControl {
            save_to_flash: false,
            reset: false,
            channel_enable: [true, true, false, false],
        })
        .map_err(|e| e.to_string())?;

    let mut sample_frame =
        CanFrame::new(0, 0x123, &vec![0x55u8; payload_len as usize]).map_err(|e| e.to_string())?;
    sample_frame.is_fd = is_fd;
    sample_frame.is_brs = is_brs;
    let pace_us = pace_us_override
        .unwrap_or_else(|| sample_frame.estimate_airtime_us(arb_kbps, data_kbps));

    println!(
        "Loopback test (CAN0 -> CAN1): count={count}, len={payload_len}, fd={is_fd}, brs={is_brs}, baud={arb_kbps}k/{data_kbps}k, pace={pace_us:.1}us/frame"
    );

    // Spawn dedicated RX thread so USB IN bulk packets drain continuously with zero stalls.
    let mut rx_dev = tx_dev.try_clone().map_err(|e| e.to_string())?;
    let done_tx = Arc::new(AtomicBool::new(false));
    let done_tx_rx = Arc::clone(&done_tx);

    let rx_handle = thread::spawn(move || {
        let mut seen = vec![false; count as usize];
        let mut rx_on_can1 = 0u32;
        let mut duplicates = 0u32;
        let mut corrupted = 0u32;
        let mut out_of_order = 0u32;
        let mut last_seq: Option<u32> = None;
        let mut last_hb_raw: Option<Vec<u8>> = None;
        let mut max_tec = 0u8;
        let mut max_rec = 0u8;
        let mut events = Vec::with_capacity(256);
        let mut drain_deadline: Option<Instant> = None;

        loop {
            events.clear();
            if rx_dev.poll_events(&mut events).is_err() {
                break;
            }
            for ev in &events {
                match ev {
                    WireEvent::CanFrame(rx) if rx.channel == 1 && rx.id == 0x123 => {
                        rx_on_can1 += 1;
                        let p = rx.payload();
                        let ok = rx.len == payload_len
                            && rx.is_fd == is_fd
                            && rx.is_brs == is_brs
                            && (p.len() < 4 || p[4..].iter().all(|&b| b == 0x55));
                        if !ok {
                            corrupted += 1;
                        } else if p.len() >= 4 {
                            let seq = u32::from_be_bytes([p[0], p[1], p[2], p[3]]);
                            if (seq as usize) >= seen.len() {
                                corrupted += 1;
                            } else {
                                if seen[seq as usize] {
                                    duplicates += 1;
                                } else {
                                    seen[seq as usize] = true;
                                }
                                if let Some(prev) = last_seq
                                    && seq != prev + 1
                                {
                                    out_of_order += 1;
                                }
                                last_seq = Some(seq);
                            }
                        }
                    }
                    WireEvent::Heartbeat { heartbeat, raw } => {
                        max_tec = max_tec.max(heartbeat.channels[0].tec).max(heartbeat.channels[1].tec);
                        max_rec = max_rec.max(heartbeat.channels[0].rec).max(heartbeat.channels[1].rec);
                        last_hb_raw = Some(raw.clone());
                    }
                    _ => {}
                }
            }

            if rx_on_can1 >= count {
                break;
            }
            if done_tx_rx.load(Ordering::Acquire) {
                let deadline = *drain_deadline.get_or_insert_with(|| Instant::now() + Duration::from_millis(800));
                if Instant::now() >= deadline {
                    break;
                }
            }
        }
        let missing = if payload_len >= 4 {
            seen.iter().filter(|&&v| !v).count() as u32
        } else {
            count.saturating_sub(rx_on_can1)
        };
        (
            rx_on_can1,
            missing,
            duplicates,
            corrupted,
            out_of_order,
            max_tec,
            max_rec,
            rx_dev.dropped_bytes(),
            last_hb_raw,
        )
    });

    // Token-bucket TX pacing: keep burst <= 64 frames to stay well under analyzer ~640-frame TX FIFO.
    let start = Instant::now();
    let mut payload = vec![0x55u8; payload_len as usize];
    for seq in 0..count {
        if payload.len() >= 4 {
            payload[0..4].copy_from_slice(&seq.to_be_bytes());
        }
        let mut f = CanFrame::new(0, 0x123, &payload).map_err(|e| e.to_string())?;
        f.is_fd = is_fd;
        f.is_brs = is_brs;
        tx_dev.send_frame(&f).map_err(|e| e.to_string())?;

        if seq % 32 == 31 || seq + 1 == count {
            tx_dev.flush().map_err(|e| e.to_string())?;
        }
        if pace_us > 0.0 && seq >= 64 {
            let target_us = ((seq - 64) as f64) * pace_us;
            while (start.elapsed().as_micros() as f64) < target_us {
                thread::yield_now();
            }
        }
    }
    done_tx.store(true, Ordering::Release);

    let (
        rx_on_can1,
        missing,
        duplicates,
        corrupted,
        out_of_order,
        max_tec,
        max_rec,
        dropped_bytes,
        last_hb_raw,
    ) = rx_handle.join().map_err(|_| "RX thread panicked")?;
    let elapsed = start.elapsed().as_secs_f64();

    let _ = tx_dev.stop_all_channels();

    println!(
        "Result: sent={count}, rx_can1={rx_on_can1}, missing={missing}, dup={duplicates}, corrupted={corrupted}, ooo={out_of_order}, max_tec={max_tec}, max_rec={max_rec}, dropped_bytes={dropped_bytes}, elapsed={elapsed:.3}s ({:.1} fps)",
        rx_on_can1 as f64 / elapsed.max(1e-6),
    );
    if let Some(raw) = last_hb_raw
        && (raw_hb || missing > 0)
    {
        println!("Last HB raw: {}", hex_spaced(&raw));
    }
    if missing > 0 || corrupted > 0 || duplicates > 0 || out_of_order > 0 {
        return Err(format!(
            "loopback verification failed: missing={missing}, dup={duplicates}, corrupted={corrupted}, ooo={out_of_order}"
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_tsmaster_loopback(
    port_name: &str,
    arb_kbps: u32,
    data_kbps: u32,
    is_fd: bool,
    is_brs: bool,
    payload_len: u8,
    count: u32,
    pace_us_override: Option<f64>,
) -> Result<(), String> {
    use can_monitor_driver::tsmaster::{TsMasterDevice, TsMasterEvent};

    let dev = Arc::new(TsMasterDevice::open(port_name)?);
    if dev.info.channel_count < 2 {
        return Err(format!(
            "TOSUN device {} only has {} channel; loopback requires >= 2 channels (CAN1 <-> CAN2)",
            dev.info.model, dev.info.channel_count
        ));
    }
    dev.configure_channel(0, arb_kbps, data_kbps, false, false)?;
    dev.configure_channel(1, arb_kbps, data_kbps, false, false)?;
    thread::sleep(Duration::from_millis(20));
    dev.clear_buffers(2);

    let mut sample_frame =
        CanFrame::new(0, 0x123, &vec![0x55u8; payload_len as usize]).map_err(|e| e.to_string())?;
    sample_frame.is_fd = is_fd;
    sample_frame.is_brs = is_brs;
    let pace_us = pace_us_override
        .unwrap_or_else(|| sample_frame.estimate_airtime_us(arb_kbps, data_kbps).max(200.0));

    println!(
        "TSMaster Loopback ({} · {} | CAN0/CH1 -> CAN1/CH2): count={count}, len={payload_len}, fd={is_fd}, brs={is_brs}, baud={arb_kbps}k/{data_kbps}k, pace={pace_us:.1}us/frame",
        dev.info.model,
        dev.backend_label()
    );

    let rx_dev = Arc::clone(&dev);
    let done_tx = Arc::new(AtomicBool::new(false));
    let done_tx_rx = Arc::clone(&done_tx);

    let rx_handle = thread::spawn(move || {
        let mut seen = vec![false; count as usize];
        let mut rx_on_can1 = 0u32;
        let mut duplicates = 0u32;
        let mut corrupted = 0u32;
        let mut out_of_order = 0u32;
        let mut bus_errors = 0u32;
        let mut last_seq: Option<u32> = None;
        let mut events = Vec::with_capacity(256);
        let mut drain_deadline: Option<Instant> = None;
        let enabled = [false, true, false, false];

        loop {
            events.clear();
            match rx_dev.receive_batch(&enabled, 0, &mut events) {
                Ok(0) => thread::sleep(Duration::from_millis(1)),
                Ok(_) => {
                    for ev in &events {
                        match ev {
                            TsMasterEvent::Frame(rx) if rx.channel == 1 && rx.id == 0x123 => {
                                rx_on_can1 += 1;
                                let p = rx.payload();
                                let ok = rx.len == payload_len
                                    && rx.is_fd == is_fd
                                    && rx.is_brs == is_brs
                                    && (p.len() < 4 || p[4..].iter().all(|&b| b == 0x55));
                                if !ok {
                                    corrupted += 1;
                                } else if p.len() >= 4 {
                                    let seq = u32::from_be_bytes([p[0], p[1], p[2], p[3]]);
                                    if (seq as usize) >= seen.len() {
                                        corrupted += 1;
                                    } else {
                                        if seen[seq as usize] {
                                            duplicates += 1;
                                        } else {
                                            seen[seq as usize] = true;
                                        }
                                        if let Some(prev) = last_seq
                                            && seq != prev + 1
                                        {
                                            out_of_order += 1;
                                        }
                                        last_seq = Some(seq);
                                    }
                                }
                            }
                            TsMasterEvent::BusError { .. } => bus_errors += 1,
                            _ => {}
                        }
                    }
                }
                Err(_) => break,
            }
            if rx_on_can1 >= count {
                break;
            }
            if done_tx_rx.load(Ordering::Acquire) {
                let deadline =
                    *drain_deadline.get_or_insert_with(|| Instant::now() + Duration::from_millis(1000));
                if Instant::now() >= deadline {
                    break;
                }
            }
        }
        let missing = if payload_len >= 4 {
            seen.iter().filter(|&&v| !v).count() as u32
        } else {
            count.saturating_sub(rx_on_can1)
        };
        (rx_on_can1, missing, duplicates, corrupted, out_of_order, bus_errors)
    });

    let start = Instant::now();
    let mut payload = vec![0x55u8; payload_len as usize];
    for seq in 0..count {
        if payload.len() >= 4 {
            payload[0..4].copy_from_slice(&seq.to_be_bytes());
        }
        let mut f = CanFrame::new(0, 0x123, &payload).map_err(|e| e.to_string())?;
        f.is_fd = is_fd;
        f.is_brs = is_brs;
        dev.send_frame(&f)?;
        if pace_us > 0.0 && seq >= 16 {
            let target_us = ((seq - 16) as f64) * pace_us;
            while (start.elapsed().as_micros() as f64) < target_us {
                thread::yield_now();
            }
        }
    }
    done_tx.store(true, Ordering::Release);

    let (rx_on_can1, missing, duplicates, corrupted, out_of_order, bus_errors) =
        rx_handle.join().map_err(|_| "RX thread panicked")?;
    let elapsed = start.elapsed().as_secs_f64();
    println!(
        "Result: sent={count}, rx_can1={rx_on_can1}, missing={missing}, dup={duplicates}, corrupted={corrupted}, ooo={out_of_order}, bus_errors={bus_errors}, elapsed={elapsed:.3}s ({:.1} fps)",
        rx_on_can1 as f64 / elapsed.max(1e-6),
    );
    if missing > 0 || corrupted > 0 || duplicates > 0 || out_of_order > 0 {
        return Err(format!(
            "TSMaster loopback failed: missing={missing}, dup={duplicates}, corrupted={corrupted}, ooo={out_of_order}"
        ));
    }
    Ok(())
}

fn start_session(
    port_arg: Option<String>,
    arb_kbps: u32,
    data_kbps: u32,
    enabled: Vec<bool>,
) -> Result<CanSession, String> {
    let arb = arb_from_kbps(arb_kbps)?;
    let data = data_from_kbps(data_kbps)?;
    let port_name = resolve_port(port_arg)?;
    let mut session = CanSession::new();
    session.connect(&port_name)?;
    session.configure_and_start(StartChannelsRequest {
        channels: (0..4u8)
            .map(|ch| CanChannelConfig::preset(ch, arb, data))
            .collect(),
        enabled,
        save_to_flash: false,
    })?;
    Ok(session)
}

fn cmd_capture(args: &[String]) -> Result<(), String> {
    let mut port_arg = None;
    let mut arb_kbps = 500u32;
    let mut data_kbps = 2000u32;
    let mut enabled = vec![true, true, false, false];
    let mut seconds = 3.0f64;
    let mut dbc_paths: Vec<String> = Vec::new();
    let mut use_demo_dbc = false;
    let mut eds_path: Option<String> = None;
    let mut save_path: Option<String> = None;
    let mut mock_fps: Option<u32> = None;
    let mut filter = TraceFilter::default();
    let mut sample_limit = 30usize;
    let mut as_json = false;
    let mut gui_opts = GuiTargetOpts::default();

    let mut i = 0;
    while i < args.len() {
        if try_parse_gui_opt(args, &mut i, &mut gui_opts) {
            continue;
        }
        match args[i].as_str() {
            "--port" | "-p" if i + 1 < args.len() => {
                port_arg = Some(args[i + 1].clone());
                i += 2;
            }
            "--arb" if i + 1 < args.len() => {
                arb_kbps = parse_kbps(&args[i + 1])?;
                i += 2;
            }
            "--data" if i + 1 < args.len() => {
                data_kbps = parse_kbps(&args[i + 1])?;
                i += 2;
            }
            "--ch" if i + 1 < args.len() => {
                match args[i + 1].as_str() {
                    "0" => {
                        enabled = vec![true, false, false, false];
                        filter.channel = Some(0);
                    }
                    "1" => {
                        enabled = vec![false, true, false, false];
                        filter.channel = Some(1);
                    }
                    "2" => {
                        enabled = vec![false, false, true, false];
                        filter.channel = Some(2);
                    }
                    "3" => {
                        enabled = vec![false, false, false, true];
                        filter.channel = Some(3);
                    }
                    "both" => enabled = vec![true, true, false, false],
                    "all" => enabled = vec![true, true, true, true],
                    other => {
                        return Err(format!(
                            "invalid --ch value: {other} (use 0, 1, 2, 3, both, or all)"
                        ));
                    }
                }
                i += 2;
            }
            "--seconds" | "-t" if i + 1 < args.len() => {
                seconds = args[i + 1]
                    .parse()
                    .map_err(|_| format!("invalid seconds: {}", args[i + 1]))?;
                i += 2;
            }
            "--dbc" if i + 1 < args.len() => {
                dbc_paths.push(args[i + 1].clone());
                i += 2;
            }
            "--demo-dbc" => {
                use_demo_dbc = true;
                i += 1;
            }
            "--eds" if i + 1 < args.len() => {
                eds_path = Some(args[i + 1].clone());
                i += 2;
            }
            "--save" if i + 1 < args.len() => {
                save_path = Some(args[i + 1].clone());
                i += 2;
            }
            "--mock-fps" if i + 1 < args.len() => {
                mock_fps = Some(
                    args[i + 1]
                        .parse()
                        .map_err(|_| format!("invalid mock-fps: {}", args[i + 1]))?,
                );
                i += 2;
            }
            "--id" if i + 1 < args.len() => {
                filter.id_query = Some(args[i + 1].clone());
                i += 2;
            }
            "--data-pattern" if i + 1 < args.len() => {
                filter.data_pattern = Some(args[i + 1].clone());
                i += 2;
            }
            "--samples" if i + 1 < args.len() => {
                sample_limit = args[i + 1]
                    .parse()
                    .map_err(|_| format!("invalid samples: {}", args[i + 1]))?;
                i += 2;
            }
            "--json" => {
                as_json = true;
                i += 1;
            }
            other => return Err(format!("unknown argument for capture: {other}")),
        }
    }

    if let Some((client, health)) = resolve_gui_client(&gui_opts, port_arg.as_deref())? {
        if use_demo_dbc {
            client.call_tool("can_load_dbc", &json!({ "demo": true }))?;
        }
        for p in &dbc_paths {
            client.call_tool("can_load_dbc", &json!({ "path": p }))?;
        }
        if let Some(ref eds) = eds_path {
            client.call_tool(
                "can_canopen_sdo",
                &json!({ "action": "load_eds", "edsPath": eds }),
            )?;
        }
        let rec_started = if let Some(ref p) = save_path {
            let fmt = LogFormat::from_path(Path::new(p));
            client.call_tool(
                "can_record",
                &json!({ "action": "start", "path": p, "format": fmt.extension() }),
            )?;
            true
        } else {
            false
        };

        let mut sum_args = serde_json::Map::new();
        sum_args.insert(
            "waitMs".into(),
            json!((seconds.max(0.0) * 1000.0).round() as u64),
        );
        sum_args.insert("sampleLimit".into(), json!(sample_limit));
        if let Some(ch) = filter.channel {
            sum_args.insert("channel".into(), json!(ch));
        }
        if let Some(ref q) = filter.id_query {
            sum_args.insert("idQuery".into(), json!(q));
        }
        if let Some(ref pat) = filter.data_pattern {
            sum_args.insert("dataPattern".into(), json!(pat));
        }
        let summary_val = client.call_tool("can_get_summary", &Value::Object(sum_args))?;
        let rec_status = if rec_started {
            Some(client.call_tool("can_record", &json!({ "action": "stop" }))?)
        } else {
            None
        };

        if as_json {
            return print_json(&json!({
                "backend": "gui-shared",
                "apiUrl": client.info.url,
                "port": health.port_name,
                "recorder": rec_status,
                "summary": summary_val,
            }));
        } else {
            println!(
                "GUI Shared Capture ({}) — stored={} matched={} (Rx={}, Tx={})",
                client.info.url,
                summary_val["totalStored"],
                summary_val["totalMatched"],
                summary_val["totalRx"],
                summary_val["totalTx"]
            );
            return print_json(&summary_val);
        }
    }

    let mut session = start_session(port_arg, arb_kbps, data_kbps, enabled)?;
    {
        let mut dbc = session.dbc.write().unwrap();
        load_dbcs_into(&mut dbc, &dbc_paths, use_demo_dbc)?;
    }
    load_eds_into(&session.proto, eds_path.as_deref(), false)?;
    if let Some(fps) = mock_fps {
        session.set_mock_traffic_fps(fps);
    }
    let rec_started = if let Some(ref p) = save_path {
        let fmt = LogFormat::from_path(Path::new(p));
        session.start_recording(p.clone(), fmt)?;
        true
    } else {
        false
    };

    if seconds > 0.0 {
        thread::sleep(Duration::from_secs_f64(seconds.min(3600.0)));
    }

    let rec_status = if rec_started {
        Some(session.stop_recording())
    } else {
        None
    };

    let summary = {
        let store = session.store.read().unwrap();
        let dbc = session.dbc.read().unwrap();
        build_ai_bus_summary(&store, &dbc, &session.proto, &filter, sample_limit)
    };
    let status = session.status();
    session.disconnect();

    if as_json {
        print_json(&json!({
            "port": status.port_name,
            "deviceInfo": status.device_info,
            "recorder": rec_status,
            "summary": summary,
        }))
    } else {
        print_human_summary(&summary);
        if let Some(r) = rec_status {
            println!(
                "\nSaved recording: {} ({} frames, {} bytes)",
                r.path.as_deref().unwrap_or("-"),
                r.frames_written,
                r.bytes_written
            );
        }
        Ok(())
    }
}

fn cmd_analyze(args: &[String]) -> Result<(), String> {
    let mut log_path: Option<String> = None;
    let mut dbc_paths: Vec<String> = Vec::new();
    let mut use_demo_dbc = false;
    let mut eds_path: Option<String> = None;
    let mut filter = TraceFilter::default();
    let mut sample_limit = 30usize;
    let mut as_json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dbc" if i + 1 < args.len() => {
                dbc_paths.push(args[i + 1].clone());
                i += 2;
            }
            "--demo-dbc" => {
                use_demo_dbc = true;
                i += 1;
            }
            "--eds" if i + 1 < args.len() => {
                eds_path = Some(args[i + 1].clone());
                i += 2;
            }
            "--ch" if i + 1 < args.len() => {
                filter.channel = Some(
                    args[i + 1]
                        .parse()
                        .map_err(|_| format!("invalid --ch: {}", args[i + 1]))?,
                );
                i += 2;
            }
            "--id" if i + 1 < args.len() => {
                filter.id_query = Some(args[i + 1].clone());
                i += 2;
            }
            "--data-pattern" if i + 1 < args.len() => {
                filter.data_pattern = Some(args[i + 1].clone());
                i += 2;
            }
            "--samples" if i + 1 < args.len() => {
                sample_limit = args[i + 1]
                    .parse()
                    .map_err(|_| format!("invalid samples: {}", args[i + 1]))?;
                i += 2;
            }
            "--json" => {
                as_json = true;
                i += 1;
            }
            other if !other.starts_with('-') && log_path.is_none() => {
                log_path = Some(other.to_string());
                i += 1;
            }
            other => return Err(format!("unknown argument for analyze: {other}")),
        }
    }
    let path = log_path.ok_or("usage: can_monitor_cli analyze <file.asc|csv|zlog> [options]")?;
    let summary = analyze_log_file(
        &path,
        &dbc_paths,
        use_demo_dbc,
        eds_path.as_deref(),
        &filter,
        sample_limit,
    )?;
    if as_json {
        print_json(&summary)
    } else {
        print_human_summary(&summary);
        Ok(())
    }
}

fn cmd_send(args: &[String]) -> Result<(), String> {
    let mut port_arg = None;
    let mut arb_kbps = 500u32;
    let mut data_kbps = 2000u32;
    let mut channel = 0u8;
    let mut raw_id: Option<u32> = None;
    let mut payload_hex = String::new();
    let mut dbc_paths: Vec<String> = Vec::new();
    let mut use_demo_dbc = false;
    let mut msg_name: Option<String> = None;
    let mut sig_values: HashMap<String, f64> = HashMap::new();
    let mut is_ext: Option<bool> = None;
    let mut is_fd: Option<bool> = None;
    let mut is_brs: Option<bool> = None;
    let mut count = 1u32;
    let mut interval_ms = 0u32;
    let mut listen_ms = 0u64;
    let mut as_json = false;
    let mut gui_opts = GuiTargetOpts::default();

    let mut i = 0;
    while i < args.len() {
        if try_parse_gui_opt(args, &mut i, &mut gui_opts) {
            continue;
        }
        match args[i].as_str() {
            "--port" | "-p" if i + 1 < args.len() => {
                port_arg = Some(args[i + 1].clone());
                i += 2;
            }
            "--arb" if i + 1 < args.len() => {
                arb_kbps = parse_kbps(&args[i + 1])?;
                i += 2;
            }
            "--data" if i + 1 < args.len() => {
                data_kbps = parse_kbps(&args[i + 1])?;
                i += 2;
            }
            "--ch" if i + 1 < args.len() => {
                channel = args[i + 1]
                    .parse()
                    .map_err(|_| format!("invalid --ch: {}", args[i + 1]))?;
                i += 2;
            }
            "--id" if i + 1 < args.len() => {
                raw_id = Some(parse_u32_auto(&args[i + 1])?);
                i += 2;
            }
            "--payload" if i + 1 < args.len() => {
                payload_hex = args[i + 1].clone();
                i += 2;
            }
            "--dbc" if i + 1 < args.len() => {
                dbc_paths.push(args[i + 1].clone());
                i += 2;
            }
            "--demo-dbc" => {
                use_demo_dbc = true;
                i += 1;
            }
            "--msg" if i + 1 < args.len() => {
                msg_name = Some(args[i + 1].clone());
                i += 2;
            }
            "--sig" if i + 1 < args.len() => {
                let kv = &args[i + 1];
                let (k, v) = kv
                    .split_once('=')
                    .ok_or_else(|| format!("invalid --sig '{kv}', expected name=value"))?;
                let num: f64 = v
                    .parse()
                    .map_err(|_| format!("invalid signal number '{v}' for '{k}'"))?;
                sig_values.insert(k.trim().to_string(), num);
                i += 2;
            }
            "--ext" => {
                is_ext = Some(true);
                i += 1;
            }
            "--fd" => {
                is_fd = Some(true);
                i += 1;
            }
            "--brs" => {
                is_fd = Some(true);
                is_brs = Some(true);
                i += 1;
            }
            "--count" | "-n" if i + 1 < args.len() => {
                count = args[i + 1]
                    .parse()
                    .map_err(|_| format!("invalid count: {}", args[i + 1]))?;
                i += 2;
            }
            "--interval-ms" if i + 1 < args.len() => {
                interval_ms = args[i + 1]
                    .parse()
                    .map_err(|_| format!("invalid interval-ms: {}", args[i + 1]))?;
                i += 2;
            }
            "--listen-ms" if i + 1 < args.len() => {
                listen_ms = args[i + 1]
                    .parse()
                    .map_err(|_| format!("invalid listen-ms: {}", args[i + 1]))?;
                i += 2;
            }
            "--json" => {
                as_json = true;
                i += 1;
            }
            other => return Err(format!("unknown argument for send: {other}")),
        }
    }

    if let Some((client, _health)) = resolve_gui_client(&gui_opts, port_arg.as_deref())? {
        if use_demo_dbc {
            client.call_tool("can_load_dbc", &json!({ "demo": true }))?;
        }
        for p in &dbc_paths {
            client.call_tool("can_load_dbc", &json!({ "path": p }))?;
        }
        let mut send_args = serde_json::Map::new();
        send_args.insert("channel".into(), json!(channel));
        send_args.insert("count".into(), json!(count.clamp(1, 10_000)));
        send_args.insert("intervalMs".into(), json!(interval_ms));
        if let Some(ref name) = msg_name {
            send_args.insert("dbcMessage".into(), json!(name));
            let sig_map: serde_json::Map<String, Value> = sig_values
                .iter()
                .map(|(k, v)| (k.clone(), json!(v)))
                .collect();
            send_args.insert("signals".into(), Value::Object(sig_map));
        } else {
            let id_val = raw_id.ok_or("provide --id <hex> (or --msg <dbc_message>)")?;
            send_args.insert("id".into(), json!(id_val));
            send_args.insert("payloadHex".into(), json!(payload_hex));
        }
        if let Some(e) = is_ext {
            send_args.insert("isExtended".into(), json!(e));
        }
        if let Some(f) = is_fd {
            send_args.insert("isFd".into(), json!(f));
        }
        if let Some(b) = is_brs {
            send_args.insert("isBrs".into(), json!(b));
        }
        let mut res = client.call_tool("can_send_frame", &Value::Object(send_args))?;
        if listen_ms > 0 {
            thread::sleep(Duration::from_millis(listen_ms.min(30_000)));
            let rx = client.call_tool(
                "can_query_frames",
                &json!({ "direction": "Rx", "count": 50 }),
            )?;
            if let Some(obj) = res.as_object_mut() {
                obj.insert("rxReplies".into(), rx["rows"].clone());
            }
        }
        if let Some(obj) = res.as_object_mut() {
            obj.insert("backend".into(), json!("gui-shared"));
        }
        return print_json(&res);
    }

    let mut session = start_session(port_arg, arb_kbps, data_kbps, vec![true, true, true, true])?;
    if !dbc_paths.is_empty() || use_demo_dbc {
        let mut dbc = session.dbc.write().unwrap();
        load_dbcs_into(&mut dbc, &dbc_paths, use_demo_dbc)?;
    }

    let (id, ext, fd, brs, bytes) = if let Some(ref name) = msg_name {
        let dbc = session.dbc.read().unwrap();
        let found = dbc
            .list()
            .into_iter()
            .find_map(|db| {
                db.messages
                    .into_iter()
                    .find(|m| m.name.eq_ignore_ascii_case(name))
                    .map(|m| (db.db_id, m))
            })
            .ok_or_else(|| format!("DBC message '{name}' not found (pass --dbc or --demo-dbc)"))?;
        let (msg, data) = dbc.encode_message(&found.0, found.1.id, found.1.is_extended, &sig_values)?;
        let f = is_fd.unwrap_or(msg.is_fd || data.len() > 8);
        let b = is_brs.unwrap_or(f);
        (msg.id, is_ext.unwrap_or(msg.is_extended), f, b, data)
    } else {
        let id_val = raw_id.ok_or("provide --id <hex> (or --msg <dbc_message>)")?;
        let data = parse_hex_bytes(&payload_hex)?;
        let e = is_ext.unwrap_or(id_val > 0x7FF);
        let f = is_fd.unwrap_or(data.len() > 8);
        let b = is_brs.unwrap_or(f);
        (id_val, e, f, b, data)
    };

    session.send_frame(SendFrameRequest {
        channel,
        id,
        is_extended: ext,
        is_remote: false,
        is_fd: fd,
        is_brs: brs,
        single_shot: false,
        data: bytes.clone(),
        count: count.clamp(1, 10_000),
        interval_ms,
        data_rule: DataRule::Static,
    })?;

    if listen_ms > 0 {
        thread::sleep(Duration::from_millis(listen_ms.min(30_000)));
    }

    let rx_rows = if listen_ms > 0 {
        let store = session.store.read().unwrap();
        let dbc = session.dbc.read().unwrap();
        let filter = TraceFilter {
            direction: Some(can_monitor_core::FrameDirection::Rx),
            ..TraceFilter::default()
        };
        let win = store.query_window(0, 100, &filter);
        win.rows.iter().map(|r| enrich_trace_row(r, &dbc)).collect::<Vec<_>>()
    } else {
        Vec::new()
    };

    session.disconnect();

    if as_json {
        print_json(&json!({
            "sent": true,
            "channel": channel,
            "idHex": format!("0x{:X}", id),
            "isExtended": ext,
            "isFd": fd,
            "isBrs": brs,
            "count": count,
            "dataHex": hex_spaced(&bytes),
            "rxReplies": rx_rows,
        }))
    } else {
        println!(
            "Sent {count}x CAN{channel} 0x{:X} [{}] {}",
            id,
            bytes.len(),
            hex_spaced(&bytes)
        );
        for r in &rx_rows {
            println!(
                "  RX CAN{} {} [{}] {}",
                r.channel, r.id_hex, r.len, r.data_hex
            );
        }
        Ok(())
    }
}

fn cmd_uds(args: &[String]) -> Result<(), String> {
    let mut port_arg = None;
    let mut arb_kbps = 500u32;
    let mut data_kbps = 2000u32;
    let mut cfg = IsoTpConfig::default();
    let mut virtual_ecu = false;
    let mut reqs: Vec<String> = Vec::new();
    let mut as_json = false;
    let mut gui_opts = GuiTargetOpts::default();

    let mut i = 0;
    while i < args.len() {
        if try_parse_gui_opt(args, &mut i, &mut gui_opts) {
            continue;
        }
        match args[i].as_str() {
            "--port" | "-p" if i + 1 < args.len() => {
                port_arg = Some(args[i + 1].clone());
                i += 2;
            }
            "--arb" if i + 1 < args.len() => {
                arb_kbps = parse_kbps(&args[i + 1])?;
                i += 2;
            }
            "--data" if i + 1 < args.len() => {
                data_kbps = parse_kbps(&args[i + 1])?;
                i += 2;
            }
            "--ch" if i + 1 < args.len() => {
                cfg.channel = args[i + 1]
                    .parse()
                    .map_err(|_| format!("invalid --ch: {}", args[i + 1]))?;
                i += 2;
            }
            "--tx-id" if i + 1 < args.len() => {
                cfg.tx_id = parse_u32_auto(&args[i + 1])?;
                i += 2;
            }
            "--rx-id" if i + 1 < args.len() => {
                cfg.rx_id = parse_u32_auto(&args[i + 1])?;
                i += 2;
            }
            "--ext" => {
                cfg.is_extended = true;
                i += 1;
            }
            "--fd" => {
                cfg.is_fd = true;
                cfg.tx_dl = 64;
                i += 1;
            }
            "--brs" => {
                cfg.is_fd = true;
                cfg.is_brs = true;
                cfg.tx_dl = 64;
                i += 1;
            }
            "--tx-dl" if i + 1 < args.len() => {
                cfg.tx_dl = args[i + 1]
                    .parse()
                    .map_err(|_| format!("invalid --tx-dl: {}", args[i + 1]))?;
                i += 2;
            }
            "--pad" if i + 1 < args.len() => {
                cfg.pad_byte = parse_u32_auto(&args[i + 1])? as u8;
                i += 2;
            }
            "--virtual-ecu" => {
                virtual_ecu = true;
                i += 1;
            }
            "--req" | "-r" if i + 1 < args.len() => {
                reqs.push(args[i + 1].clone());
                i += 2;
            }
            "--json" => {
                as_json = true;
                i += 1;
            }
            other => return Err(format!("unknown argument for uds: {other}")),
        }
    }

    if reqs.is_empty() {
        return Err("provide at least one --req \"<hex>\" (e.g. --req \"22 F1 90\")".into());
    }
    let mut steps = Vec::with_capacity(reqs.len());
    for (idx, r) in reqs.iter().enumerate() {
        steps.push(UdsStepDto {
            name: format!("step_{}", idx + 1),
            payload: parse_hex_bytes(r)?,
            delay_after_ms: 20,
        });
    }

    if (!virtual_ecu || gui_opts.force_gui)
        && let Some((client, _health)) = resolve_gui_client(&gui_opts, port_arg.as_deref())?
    {
        let res = client.call_tool(
            "can_uds_exchange",
            &json!({
                "channel": cfg.channel,
                "txId": cfg.tx_id,
                "rxId": cfg.rx_id,
                "isExtended": cfg.is_extended,
                "isFd": cfg.is_fd,
                "isBrs": cfg.is_brs,
                "txDl": cfg.tx_dl,
                "padByte": cfg.pad_byte,
                "virtualEcu": virtual_ecu,
                "requests": reqs,
            }),
        )?;
        return print_json(&res);
    }

    let mut session = if virtual_ecu {
        CanSession::new()
    } else {
        start_session(port_arg, arb_kbps, data_kbps, vec![true, true, true, true])?
    };
    session.proto.set_virtual_ecu(&cfg, virtual_ecu);

    let results = session
        .proto
        .uds_run_sequence(&cfg, &steps, &session.store, |f| session.send_raw_frame(f));
    if !virtual_ecu {
        session.disconnect();
    }

    if as_json {
        print_json(&results)
    } else {
        for r in &results {
            let status = if r.result.ok && r.result.is_positive {
                "OK"
            } else if r.result.ok {
                "NRC"
            } else {
                "ERR"
            };
            let detail = if !r.result.summary.is_empty() {
                r.result.summary.as_str()
            } else {
                r.result.error.as_deref().unwrap_or("-")
            };
            println!(
                "[{}] {} ({:.1} ms) | TX: {} => RX: {} | {}",
                status,
                r.name,
                r.result.elapsed_ms,
                hex_spaced(&r.result.req_data),
                hex_spaced(&r.result.resp_data),
                detail
            );
        }
        Ok(())
    }
}

fn cmd_sdo(args: &[String]) -> Result<(), String> {
    let mut port_arg = None;
    let mut arb_kbps = 500u32;
    let mut data_kbps = 2000u32;
    let mut channel = 0u8;
    let mut node_id: Option<u8> = None;
    let mut index: Option<u16> = None;
    let mut sub_index = 0u8;
    let mut write_hex: Option<String> = None;
    let mut eds_path: Option<String> = None;
    let mut use_demo_eds = false;
    let mut timeout_ms = 600u32;
    let mut as_json = false;
    let mut gui_opts = GuiTargetOpts::default();

    let mut i = 0;
    while i < args.len() {
        if try_parse_gui_opt(args, &mut i, &mut gui_opts) {
            continue;
        }
        match args[i].as_str() {
            "--port" | "-p" if i + 1 < args.len() => {
                port_arg = Some(args[i + 1].clone());
                i += 2;
            }
            "--arb" if i + 1 < args.len() => {
                arb_kbps = parse_kbps(&args[i + 1])?;
                i += 2;
            }
            "--data" if i + 1 < args.len() => {
                data_kbps = parse_kbps(&args[i + 1])?;
                i += 2;
            }
            "--ch" if i + 1 < args.len() => {
                channel = args[i + 1]
                    .parse()
                    .map_err(|_| format!("invalid --ch: {}", args[i + 1]))?;
                i += 2;
            }
            "--node" if i + 1 < args.len() => {
                node_id = Some(parse_u32_auto(&args[i + 1])? as u8);
                i += 2;
            }
            "--index" if i + 1 < args.len() => {
                index = Some(parse_u32_auto(&args[i + 1])? as u16);
                i += 2;
            }
            "--sub" if i + 1 < args.len() => {
                sub_index = parse_u32_auto(&args[i + 1])? as u8;
                i += 2;
            }
            "--write" if i + 1 < args.len() => {
                write_hex = Some(args[i + 1].clone());
                i += 2;
            }
            "--eds" if i + 1 < args.len() => {
                eds_path = Some(args[i + 1].clone());
                i += 2;
            }
            "--demo-eds" => {
                use_demo_eds = true;
                i += 1;
            }
            "--timeout-ms" if i + 1 < args.len() => {
                timeout_ms = args[i + 1]
                    .parse()
                    .map_err(|_| format!("invalid --timeout-ms: {}", args[i + 1]))?;
                i += 2;
            }
            "--json" => {
                as_json = true;
                i += 1;
            }
            other => return Err(format!("unknown argument for sdo: {other}")),
        }
    }

    let node = node_id.ok_or("missing --node <1..127>")?;
    let idx = index.ok_or("missing --index <hex>")?;

    if let Some((client, _health)) = resolve_gui_client(&gui_opts, port_arg.as_deref())? {
        if use_demo_eds || eds_path.is_some() {
            client.call_tool(
                "can_canopen_sdo",
                &json!({
                    "action": "load_eds",
                    "useDemoEds": use_demo_eds,
                    "edsPath": eds_path,
                }),
            )?;
        }
        let sdo_args = if let Some(ref hex) = write_hex {
            json!({
                "action": "write",
                "channel": channel,
                "nodeId": node,
                "index": idx,
                "subIndex": sub_index,
                "dataHex": hex,
                "timeoutMs": timeout_ms,
            })
        } else {
            json!({
                "action": "read",
                "channel": channel,
                "nodeId": node,
                "index": idx,
                "subIndex": sub_index,
                "timeoutMs": timeout_ms,
            })
        };
        let res = client.call_tool("can_canopen_sdo", &sdo_args)?;
        return print_json(&res);
    }

    let mut session = start_session(port_arg, arb_kbps, data_kbps, vec![true, true, true, true])?;
    load_eds_into(&session.proto, eds_path.as_deref(), use_demo_eds)?;

    let op = if write_hex.is_some() { "WRITE" } else { "READ" };
    let res = if let Some(hex) = write_hex {
        let bytes = parse_hex_bytes(&hex)?;
        session
            .proto
            .canopen_sdo_download(channel, node, idx, sub_index, &bytes, timeout_ms, |f| {
                session.send_raw_frame(f)
            })
    } else {
        session
            .proto
            .canopen_sdo_upload(channel, node, idx, sub_index, timeout_ms, |f| {
                session.send_raw_frame(f)
            })
    };
    session.disconnect();

    if as_json {
        print_json(&res)
    } else {
        let detail = if !res.formatted.is_empty() {
            res.formatted.as_str()
        } else {
            res.abort_desc
                .as_deref()
                .or(res.error.as_deref())
                .unwrap_or("-")
        };
        println!(
            "SDO {op} Node {} 0x{:04X}:{:02X} => ok={} ({:.1} ms) data=[{}] decoded={}",
            res.node_id,
            res.index,
            res.sub_index,
            res.ok,
            res.elapsed_ms,
            hex_spaced(&res.data),
            detail
        );
        Ok(())
    }
}

fn cmd_api_info(args: &[String]) -> Result<(), String> {
    let mut as_json = false;
    for a in args {
        match a.as_str() {
            "--json" => as_json = true,
            other => return Err(format!("unknown argument for api-info: {other}")),
        }
    }
    let disc = default_discovery_path();
    match LocalApiClient::discover_live() {
        Some((client, health)) => {
            if as_json {
                print_json(&json!({
                    "running": true,
                    "api": client.info,
                    "health": health,
                }))
            } else {
                println!("GUI Local API : RUNNING");
                println!("URL           : {}", client.info.url);
                println!("PID           : {}", client.info.pid);
                println!(
                    "Bus Session   : connected={} running={} port={}",
                    health.connected,
                    health.running,
                    health.port_name.as_deref().unwrap_or("-")
                );
                println!("Token         : {}", client.info.token);
                println!("Discovery File: {}", disc.display());
                println!(
                    "\ncurl example:\n  curl -H \"Authorization: Bearer {}\" \"{}/api/summary?sampleLimit=10\"",
                    client.info.token, client.info.url
                );
                Ok(())
            }
        }
        None => {
            if as_json {
                print_json(&json!({
                    "running": false,
                    "discoveryFile": disc.to_string_lossy(),
                }))
            } else {
                println!(
                    "GUI Local API is not running (checked {}).",
                    disc.display()
                );
                Ok(())
            }
        }
    }
}

fn cmd_status(args: &[String]) -> Result<(), String> {
    let mut gui_opts = GuiTargetOpts {
        force_gui: true,
        ..GuiTargetOpts::default()
    };
    let mut as_json = false;
    let mut i = 0;
    while i < args.len() {
        if try_parse_gui_opt(args, &mut i, &mut gui_opts) {
            continue;
        }
        match args[i].as_str() {
            "--json" => {
                as_json = true;
                i += 1;
            }
            other => return Err(format!("unknown argument for status: {other}")),
        }
    }
    let (client, _) =
        resolve_gui_client(&gui_opts, None)?.ok_or("GUI Local API is not running")?;
    let st = client.call_tool("can_status", &json!({}))?;
    if as_json {
        print_json(&st)
    } else {
        println!(
            "Backend={} | Connected={} | Running={} | Port={} | Stored={} (RX={} TX={})",
            st["backend"].as_str().unwrap_or("-"),
            st["session"]["connected"],
            st["session"]["running"],
            st["session"]["portName"].as_str().unwrap_or("-"),
            st["session"]["totalStored"],
            st["session"]["totalRx"],
            st["session"]["totalTx"],
        );
        if let Some(dbcs) = st["loadedDbcs"].as_array()
            && !dbcs.is_empty()
        {
            println!("Loaded DBCs: {}", dbcs.len());
            for d in dbcs {
                println!(
                    "  - {} ({} messages)",
                    d["name"].as_str().unwrap_or("-"),
                    d["messageCount"]
                );
            }
        }
        Ok(())
    }
}

fn cmd_mcp(args: &[String]) -> Result<(), String> {
    let mut gui_opts = GuiTargetOpts::default();
    let mut i = 0;
    while i < args.len() {
        if try_parse_gui_opt(args, &mut i, &mut gui_opts) {
            continue;
        }
        return Err(format!("unknown argument for mcp: {}", args[i]));
    }
    let explicit_client = if let Some(ref url) = gui_opts.api_url {
        let token = gui_opts
            .api_token
            .as_deref()
            .ok_or("--api-url requires --api-token <token>")?;
        Some(LocalApiClient::from_url_and_token(url, token)?)
    } else {
        None
    };
    let mode = if gui_opts.force_standalone {
        mcp::McpMode::Standalone
    } else if gui_opts.force_gui {
        mcp::McpMode::Gui
    } else {
        mcp::McpMode::Auto
    };
    mcp::McpServer::with_options(mode, explicit_client).run_stdio()
}

fn usage() {
    println!("can_monitor_cli — Multi-Hardware CAN / CAN-FD Headless CLI, GUI Bridge & MCP Server");
    println!("Commands:");
    println!("  scan     [--json]");
    println!("  info     [--port /dev/ttyACM0] [--filters] [--json]");
    println!("  api-info [--json]                    Show running GUI Local API URL, token & curl example");
    println!("  status   [--api-url ... --api-token ...] [--json]");
    println!("                                       Query live status of running GUI shared CAN session");
    println!("  calc     <baud_hz> [sample_point_pct]");
    println!("  monitor  [--port ...] [--arb 500k] [--data 2000k] [--seconds 5] [--raw-hb]");
    println!("  loopback [--port ...] [--arb 1000k] [--data 5000k] [--fd] [--brs] [--len 64] [--count 1000]");
    println!("  capture  [--gui|--standalone] [--port ...|mock://virtual-200u] [--arb 500k] [--data 2000k]");
    println!("           [--ch 0|1|both] [--seconds 3] [--dbc <file>]... [--demo-dbc] [--eds <file>]");
    println!("           [--save <file.asc|csv|zlog>] [--mock-fps <n>] [--id <filter>] [--samples 30] [--json]");
    println!("  analyze  <file.asc|csv|zlog> [--dbc <file>]... [--demo-dbc] [--eds <file>]");
    println!("           [--ch 0|1] [--id <filter>] [--data-pattern <hex>] [--samples 30] [--json]");
    println!("  send     [--gui|--standalone] [--port ...] [--arb 500k] [--data 2000k] [--ch 0]");
    println!("           (--id <hex> --payload \"<hex>\" | --dbc <file>|--demo-dbc --msg <name> [--sig k=v]...)");
    println!("           [--ext] [--fd] [--brs] [--count 1] [--interval-ms 0] [--listen-ms 0] [--json]");
    println!("  uds      [--gui|--standalone] [--port ...] [--arb 500k] [--data 2000k] [--ch 0]");
    println!("           [--tx-id 0x7E0] [--rx-id 0x7E8] [--ext] [--fd] [--brs] [--virtual-ecu] --req \"<hex>\"... [--json]");
    println!("  sdo      [--gui|--standalone] [--port ...] [--arb 500k] [--ch 0] --node <1..127> --index <hex>");
    println!("           [--sub 0] [--write \"<hex>\"] [--eds <file>] [--demo-eds] [--timeout-ms 600] [--json]");
    println!("  mcp      [--gui|--standalone] [--api-url ... --api-token ...]");
    println!("           Run stdio JSON-RPC 2.0 MCP Server (auto-shares GUI serial session when GUI is running)");
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        usage();
        return ExitCode::SUCCESS;
    }
    let res = match args[0].as_str() {
        "scan" => cmd_scan(&args[1..]),
        "info" => cmd_info(&args[1..]),
        "api-info" => cmd_api_info(&args[1..]),
        "status" => cmd_status(&args[1..]),
        "calc" => cmd_calc(&args[1..]),
        "monitor" => cmd_monitor(&args[1..]),
        "loopback" => cmd_loopback(&args[1..]),
        "capture" => cmd_capture(&args[1..]),
        "analyze" => cmd_analyze(&args[1..]),
        "send" => cmd_send(&args[1..]),
        "uds" => cmd_uds(&args[1..]),
        "sdo" => cmd_sdo(&args[1..]),
        "mcp" => cmd_mcp(&args[1..]),
        "-h" | "--help" | "help" => {
            usage();
            Ok(())
        }
        other => Err(format!("unknown command: {other}")),
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use encoding_rs::GB18030;
    use serde_json::Value;
    use std::fs::{self, File};
    use can_monitor_log::write_frame;
    use can_monitor_proto::j1939::build_demo_j1939_frames;

    #[test]
    fn headless_analyze_log_with_gbk_dbc_and_j1939_dm1() {
        let dir = env::temp_dir().join(format!("can_monitor_headless_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dbc_path = dir.join("gbk_motor.dbc");
        let log_path = dir.join("capture.asc");

        let dbc_utf8 = concat!(
            "VERSION \"\"\n\nNS_ :\n\nBS_:\n\nBU_: VCU MCU\n\n",
            "BO_ 256 MotorState: 8 VCU\n",
            " SG_ SpeedRpm : 0|16@1+ (1,0) [0|20000] \"rpm\" MCU\n",
            " SG_ WorkMode : 16|8@1+ (1,0) [0|7] \"\" MCU\n\n",
            "CM_ SG_ 256 SpeedRpm \"电机转速\";\n",
            "VAL_ 256 WorkMode 0 \"待机\" 1 \"行驶\" 2 \"故障\" ;\n"
        );
        let (gbk_bytes, _, _) = GB18030.encode(dbc_utf8);
        fs::write(&dbc_path, gbk_bytes).unwrap();

        {
            let mut f = File::create(&log_path).unwrap();
            use std::io::Write;
            writeln!(f, "date Sat Dec 13 00:00:00 2026").unwrap();
            writeln!(f, "base hex  timestamps absolute").unwrap();

            // Write 3 standard CAN frames on 0x100 with increasing speed & WorkMode=1 ("行驶")
            for (idx, rpm) in [1000u16, 1500u16, 2000u16].iter().enumerate() {
                let lo = (*rpm & 0xFF) as u8;
                let hi = (*rpm >> 8) as u8;
                let mut fr = CanFrame::new(0, 0x100, &[lo, hi, 1, 0, 0, 0, 0, 0]).unwrap();
                fr.timestamp_us = (idx as u64 + 1) * 10_000;
                write_frame(&mut f, LogFormat::Asc, &fr, 0).unwrap();
            }
            // Write J1939 demo frames (EEC1 + BAM DM1 multi-packet DTCs)
            for mut jf in build_demo_j1939_frames(0) {
                jf.timestamp_us += 50_000;
                write_frame(&mut f, LogFormat::Asc, &jf, 0).unwrap();
            }
        }

        let summary = analyze_log_file(
            log_path.to_str().unwrap(),
            &[dbc_path.to_str().unwrap().to_string()],
            false,
            None,
            &TraceFilter::default(),
            20,
        )
        .unwrap();

        assert!(summary.total_stored >= 6);
        let rpm_stat = summary
            .dbc_signal_stats
            .iter()
            .find(|s| s.signal == "SpeedRpm")
            .expect("SpeedRpm decoded");
        assert!((rpm_stat.min - 1000.0).abs() < 1e-6);
        assert!((rpm_stat.max - 2000.0).abs() < 1e-6);
        assert!((rpm_stat.latest - 2000.0).abs() < 1e-6);

        let mode_stat = summary
            .dbc_signal_stats
            .iter()
            .find(|s| s.signal == "WorkMode")
            .expect("WorkMode decoded");
        assert_eq!(mode_stat.latest_enum.as_deref(), Some("行驶"));

        let j1939 = summary.j1939.expect("J1939 summary present");
        assert!(!j1939.pgns.is_empty());
        assert!(!j1939.dtcs.is_empty(), "DM1 DTCs should be decoded from BAM");

        let _ = fs::remove_dir_all(&dir);
    }

    fn call_mcp(srv: &mut mcp::McpServer, req: Value) -> Value {
        let resp = srv
            .handle_line(&req.to_string())
            .expect("JSON-RPC response expected");
        serde_json::from_str(&resp).unwrap()
    }

    fn extract_tool_json(resp: &Value) -> Value {
        assert_eq!(resp["result"]["isError"], json!(false), "tool failed: {resp}");
        let txt = resp["result"]["content"][0]["text"].as_str().unwrap();
        serde_json::from_str(txt).unwrap()
    }

    #[test]
    fn mcp_stdio_full_session_mock_dbc_and_uds() {
        let mut srv = mcp::McpServer::with_options(mcp::McpMode::Standalone, None);

        // 1. initialize
        let init = call_mcp(
            &mut srv,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2024-11-05" }
            }),
        );
        assert_eq!(init["result"]["serverInfo"]["name"], "can_monitor_mcp");

        // 2. notification must produce no reply
        assert!(
            srv.handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
                .is_none()
        );

        // 3. tools/list => 14 tools
        let tools = call_mcp(
            &mut srv,
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        );
        assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 14);

        // 4. connect mock & start channels
        let conn = extract_tool_json(&call_mcp(
            &mut srv,
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "can_connect", "arguments": { "portName": "mock://virtual-200u" } }
            }),
        ));
        assert_eq!(conn["connected"], json!(true));

        let started = extract_tool_json(&call_mcp(
            &mut srv,
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "can_start_channels",
                    "arguments": { "arbKbps": 500, "dataKbps": 2000, "mockTrafficFps": 200 }
                }
            }),
        ));
        assert_eq!(started["running"], json!(true));

        // 5. load demo DBC & send a frame by DBC signal values
        let dbc = extract_tool_json(&call_mcp(
            &mut srv,
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": { "name": "can_load_dbc", "arguments": { "demo": true } }
            }),
        ));
        assert!(dbc["messageCount"].as_u64().unwrap() >= 3);

        let sent = extract_tool_json(&call_mcp(
            &mut srv,
            json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "can_send_frame",
                    "arguments": {
                        "channel": 0,
                        "dbcMessage": "VCU_DriveCmd",
                        "signals": { "MotorSpeedRpm": 3200.0, "MotorTorqueNm": 85.5, "DriveMode": 1.0 }
                    }
                }
            }),
        ));
        assert_eq!(sent["sent"], json!(true));
        assert_eq!(sent["idHex"], json!("0x100"));

        // 6. get AI bus summary after brief wait
        let summary = extract_tool_json(&call_mcp(
            &mut srv,
            json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": { "name": "can_get_summary", "arguments": { "waitMs": 80, "sampleLimit": 10 } }
            }),
        ));
        assert!(summary["totalStored"].as_u64().unwrap() > 0);
        assert!(!summary["dbcSignalStats"].as_array().unwrap().is_empty());

        // 7. UDS diagnostic exchange against built-in virtual ECU
        let uds = extract_tool_json(&call_mcp(
            &mut srv,
            json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "tools/call",
                "params": {
                    "name": "can_uds_exchange",
                    "arguments": {
                        "virtualEcu": true,
                        "requests": ["10 03", "22 F1 90", "19 02 FF"]
                    }
                }
            }),
        ));
        let steps = uds.as_array().unwrap();
        assert_eq!(steps.len(), 3);
        for st in steps {
            assert_eq!(st["result"]["ok"], json!(true));
            assert_eq!(st["result"]["isPositive"], json!(true));
        }

        // 8. stop & disconnect cleanly
        let disc = extract_tool_json(&call_mcp(
            &mut srv,
            json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": { "name": "can_stop_and_disconnect", "arguments": { "disconnect": true } }
            }),
        ));
        assert_eq!(disc["connected"], json!(false));
    }

    #[test]
    fn mcp_auto_mode_proxies_to_running_gui_session() {
        use can_monitor_driver::{CanSessionHandle, LocalApiServer};

        let gui_handle = CanSessionHandle::new_standalone();
        let disc_path = env::temp_dir().join(format!("can_monitor_mcp_gui_proxy_{}.json", std::process::id()));
        let gui_srv = LocalApiServer::start_with_options(gui_handle.clone(), 0, disc_path).unwrap();

        // Simulate GUI connected to mock hardware
        {
            let mut sess = gui_handle.session.lock().unwrap();
            sess.connect("mock://virtual-200u").unwrap();
            sess.configure_and_start(StartChannelsRequest {
                channels: vec![
                    CanChannelConfig::preset(
                        0,
                        ArbBaud::from_kbps(500).unwrap(),
                        DataBaud::from_kbps(2000).unwrap(),
                    ),
                    CanChannelConfig::preset(
                        1,
                        ArbBaud::from_kbps(500).unwrap(),
                        DataBaud::from_kbps(2000).unwrap(),
                    ),
                ],
                enabled: vec![true, true],
                save_to_flash: false,
            })
            .unwrap();
        }

        let client = LocalApiClient::from_info(gui_srv.info());
        let mut mcp_srv = mcp::McpServer::with_options(mcp::McpMode::Auto, Some(client));

        // 1. can_status transparently reports gui-shared backend and GUI's live port
        let st = extract_tool_json(&call_mcp(
            &mut mcp_srv,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "can_status", "arguments": {} }
            }),
        ));
        assert_eq!(st["backend"], json!("gui-shared"));
        assert_eq!(st["session"]["connected"], json!(true));
        assert_eq!(st["session"]["portName"], json!("mock://virtual-200u"));

        // 2. Sending a frame via MCP writes directly into the GUI's shared CanSession
        let tx = extract_tool_json(&call_mcp(
            &mut mcp_srv,
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "can_send_frame",
                    "arguments": { "channel": 0, "id": "0x321", "payloadHex": "DE AD BE EF" }
                }
            }),
        ));
        assert_eq!(tx["sent"], json!(true));
        assert!(gui_handle.store.read().unwrap().total_tx >= 1);

        gui_handle.disconnect();
        drop(gui_srv);
    }
}
