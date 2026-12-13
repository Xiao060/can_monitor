use std::env;
use std::process::ExitCode;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};

use zqwl_core::{
    ArbBaud, CanChannelConfig, CanFrame, CustomTiming, DataBaud, MAX_HW_FILTERS_PER_CHANNEL,
    SystemControl,
};
use zqwl_driver::{WireEvent, ZqwlPort, scan_zqwl_devices};

fn hex_slice(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn resolve_port(explicit: Option<String>) -> Result<String, String> {
    if let Some(p) = explicit {
        return Ok(p);
    }
    let devs = scan_zqwl_devices().map_err(|e| format!("scan failed: {e}"))?;
    devs.into_iter()
        .next()
        .map(|d| d.port_name)
        .ok_or_else(|| "no ZQWL-CANFD USB device found (VID 0x3562)".into())
}

fn parse_kbps(raw: &str) -> Result<u32, String> {
    let s = raw.trim().to_ascii_lowercase();
    if let Some(v) = s.strip_suffix("m") {
        let m: f64 = v.parse().map_err(|_| format!("invalid baud: {raw}"))?;
        return Ok((m * 1000.0).round() as u32);
    }
    let trimmed = s.strip_suffix("kbps").or_else(|| s.strip_suffix('k')).unwrap_or(&s);
    trimmed
        .parse::<u32>()
        .map_err(|_| format!("invalid baud kbps: {raw}"))
}

fn cmd_scan() -> Result<(), String> {
    let devs = scan_zqwl_devices().map_err(|e| format!("scan failed: {e}"))?;
    if devs.is_empty() {
        println!("No ZQWL CAN/CANFD devices found.");
        return Ok(());
    }
    for (i, d) in devs.iter().enumerate() {
        println!(
            "[{i}] {} | {:04X}:{:04X} ({}, {}ch, FD={}) | USB SN={} | Product={}",
            d.port_name,
            d.vid,
            d.pid,
            d.kind.label(),
            d.kind.channel_count(),
            d.kind.supports_fd(),
            d.usb_serial.as_deref().unwrap_or("-"),
            d.product.as_deref().unwrap_or("-"),
        );
    }
    Ok(())
}

fn cmd_info(args: &[String]) -> Result<(), String> {
    let mut port_arg = None;
    let mut show_filters = false;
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
            other => return Err(format!("unknown argument for info: {other}")),
        }
    }
    let port_name = resolve_port(port_arg)?;
    println!("Opening {port_name} ...");
    let mut dev = ZqwlPort::open(&port_name).map_err(|e| e.to_string())?;
    // Ensure device is in config mode in case a previous session left a channel running.
    dev.stop_all_channels().map_err(|e| e.to_string())?;

    let info = dev.read_device_info().map_err(|e| e.to_string())?;
    let sn = dev.read_serial().map_err(|e| e.to_string())?;
    println!("Model    : {}", info.model);
    println!("Firmware : {}", info.firmware);
    println!("HW Serial: {}", hex_slice(&sn));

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
        println!("          raw: {}", hex_slice(&raw));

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
        return Err("usage: zqwl-probe calc <baud_hz> [sample_point_pct]".into());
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
    let port_name = resolve_port(port_arg)?;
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
                        println!("         raw: {}", hex_slice(raw));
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
                        hex_slice(f.payload()),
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
        println!("Last HB raw: {}", hex_slice(&raw));
    }
    if missing > 0 || corrupted > 0 || duplicates > 0 || out_of_order > 0 {
        return Err(format!(
            "loopback verification failed: missing={missing}, dup={duplicates}, corrupted={corrupted}, ooo={out_of_order}"
        ));
    }
    Ok(())
}

fn usage() {
    println!("zqwl-probe — ZQWL-UCANFD-200U Phase 0 protocol & hardware verification CLI");
    println!("Commands:");
    println!("  scan");
    println!("  info     [--port /dev/ttyACM0] [--filters]");
    println!("  calc     <baud_hz> [sample_point_pct]");
    println!("  monitor  [--port ...] [--arb 500k] [--data 2000k] [--seconds 5] [--raw-hb]");
    println!("  loopback [--port ...] [--arb 1000k] [--data 5000k] [--fd] [--brs] [--len 64] [--count 1000] [--raw-hb]");
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        usage();
        return ExitCode::SUCCESS;
    }
    let res = match args[0].as_str() {
        "scan" => cmd_scan(),
        "info" => cmd_info(&args[1..]),
        "calc" => cmd_calc(&args[1..]),
        "monitor" => cmd_monitor(&args[1..]),
        "loopback" => cmd_loopback(&args[1..]),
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
