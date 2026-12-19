import { useEffect, useState } from "react";
import {
  ArrowLeftRight,
  Calculator,
  Cpu,
  Play,
  Plug,
  PlugZap,
  Radar,
  RefreshCw,
  Square,
  Zap,
} from "lucide-react";
import { canApi, isTauriRuntime } from "../api/canApi";
import { useWorkbench } from "../context/WorkbenchContext";
import {
  ARB_BAUD_OPTIONS,
  DATA_BAUD_OPTIONS,
  type ArbBaud,
  type CanChannelConfig,
  type DataBaud,
  type RelayConfigDto,
} from "../types/can";

export function DevicePanel() {
  const {
    status,
    devices,
    draftConfigs,
    setDraftConfigs,
    enabledChannels,
    setEnabledChannels,
    saveToFlash,
    setSaveToFlash,
    autoReconnect,
    setAutoReconnect,
    reconnecting,
    busy,
    setErrorMsg,
    refreshDevices,
    connect,
    disconnect,
    startChannels,
    stopChannels,
    setMockTraffic,
  } = useWorkbench();

  const [selectedPort, setSelectedPort] = useState<string>("");
  const [detectingCh, setDetectingCh] = useState<number | null>(null);
  const [detectMsg, setDetectMsg] = useState<string | null>(null);
  const [relay, setRelay] = useState<RelayConfigDto>({
    can0ToCan1: false,
    can1ToCan0: false,
    relayedCount: 0,
  });
  const [solverTarget, setSolverTarget] = useState<Record<string, { baud: string; sp: string }>>({
    "0-arb": { baud: "500000", sp: "80" },
    "0-data": { baud: "2000000", sp: "75" },
    "1-arb": { baud: "500000", sp: "80" },
    "1-data": { baud: "2000000", sp: "75" },
    "2-arb": { baud: "500000", sp: "80" },
    "2-data": { baud: "2000000", sp: "75" },
    "3-arb": { baud: "500000", sp: "80" },
    "3-data": { baud: "2000000", sp: "75" },
  });

  useEffect(() => {
    if (!isTauriRuntime()) return;
    canApi.getRelayConfig().then(setRelay).catch(() => {});
  }, []);

  useEffect(() => {
    if (!isTauriRuntime() || (!relay.can0ToCan1 && !relay.can1ToCan0)) return;
    const t = window.setInterval(() => {
      canApi.getRelayConfig().then(setRelay).catch(() => {});
    }, 500);
    return () => window.clearInterval(t);
  }, [relay.can0ToCan1, relay.can1ToCan0]);

  const toggleRelay = async (c0to1: boolean, c1to0: boolean) => {
    try {
      setRelay(await canApi.setRelayConfig(c0to1, c1to0));
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  useEffect(() => {
    if (devices.length === 0) return;
    if (!selectedPort || (!status?.connected && !devices.some((d) => d.portName === selectedPort))) {
      setSelectedPort(devices[0].portName);
    }
  }, [devices, selectedPort, status?.connected]);

  const updateChannel = (ch: number, patch: Partial<CanChannelConfig>) => {
    setDraftConfigs((prev) =>
      prev.map((cfg, idx) => (idx === ch ? { ...cfg, ...patch } : cfg))
    );
  };

  const handleSolveTiming = async (ch: number, phase: "arb" | "data") => {
    const key = `${ch}-${phase}`;
    const targetBaud = Number.parseInt(solverTarget[key].baud, 10);
    const targetSp = Number.parseFloat(solverTarget[key].sp);
    if (!Number.isFinite(targetBaud) || targetBaud <= 0) {
      setErrorMsg("请输入有效的目标波特率 (Hz)");
      return;
    }
    try {
      const res = await canApi.calcCustomTiming(targetBaud, Number.isFinite(targetSp) ? targetSp : 80);
      if (phase === "arb") {
        updateChannel(ch, { arb_timing: res.timing });
      } else {
        updateChannel(ch, { data_timing: res.timing });
      }
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handleDetectBaud = async (ch: number) => {
    setDetectingCh(ch);
    setDetectMsg(null);
    setErrorMsg(null);
    try {
      const res = await canApi.detectBaudrate(ch, 350);
      if (res.found && res.arbBaud) {
        updateChannel(ch, { use_custom_baud: false, arb_baud: res.arbBaud });
        setDetectMsg(
          `CAN${ch} 探测成功：${res.arbKbps} kbps（捕获 ${res.rxFrames} 帧，已自动填入）`
        );
      } else {
        setDetectMsg(
          `CAN${ch} 未检测到总线活动帧（已测 ${res.testedKbps.join("/")} kbps）`
        );
      }
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setDetectingCh(null);
    }
  };

  const connected = status?.connected ?? false;
  const running = status?.running ?? false;
  const selectedDevice = devices.find((d) => d.portName === selectedPort);
  const activePortName = (connected ? status?.portName : selectedPort) ?? "";
  const isSocketCan = activePortName.startsWith("socketcan://");
  const isPcanWin = activePortName.startsWith("pcan://");
  const isTsMaster = activePortName.startsWith("tsmaster://");
  const isH7Tool = activePortName.startsWith("h7tool://");
  const isSerialCanFd = !isSocketCan && !isPcanWin && !isTsMaster && !isH7Tool;
  const channelCount = connected
    ? (status?.channelCount ?? 2)
    : (selectedDevice?.channelCount ?? 2);
  const supportsFd = connected
    ? (status?.supportsFd ?? true)
    : (selectedDevice?.supportsFd ?? true);
  const visibleChannels: number[] = Array.from(
    { length: Math.max(1, Math.min(4, channelCount)) },
    (_, i) => i
  );
  const channelAccents = [
    { text: "text-sky-700 dark:text-sky-300", border: "border-sky-500/40 dark:border-sky-500/40" },
    { text: "text-emerald-700 dark:text-emerald-300", border: "border-emerald-500/40 dark:border-emerald-500/40" },
    { text: "text-amber-700 dark:text-amber-300", border: "border-amber-500/40 dark:border-amber-500/40" },
    { text: "text-violet-700 dark:text-violet-300", border: "border-violet-500/40 dark:border-violet-500/40" },
  ];

  return (
    <div className="flex h-full flex-col gap-3 overflow-y-auto bg-slate-100 p-3 text-xs text-slate-900 dark:bg-[#141923] dark:text-slate-100">
      {/* Device Connection Box */}
      <section className="rounded-md border border-slate-300 bg-white p-2.5 dark:border-slate-700 dark:bg-[#1c2331]">
        <div className="mb-2 flex items-center justify-between">
          <span className="flex items-center gap-1.5 font-semibold text-slate-900 dark:text-slate-100">
            <Cpu className="h-3.5 w-3.5 text-sky-600 dark:text-sky-400" />
            设备连接（TSMaster / H7-TOOL / PCAN / SocketCAN）
          </span>
          <button
            type="button"
            onClick={() => refreshDevices()}
            disabled={connected || busy}
            className="inline-flex items-center gap-1 rounded border border-slate-300 bg-slate-50 px-1.5 py-0.5 text-[0.75rem] text-slate-800 hover:bg-slate-200 disabled:opacity-50 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100 dark:hover:bg-slate-700"
            title="重新扫描 USB 设备（请先断开当前连接）"
          >
            <RefreshCw className="h-3 w-3" />
            扫描
          </button>
        </div>

        <select
          value={selectedPort}
          onChange={(e) => setSelectedPort(e.target.value)}
          disabled={connected || busy}
          className="mb-2 w-full rounded border border-slate-300 bg-white px-2 py-1.5 text-xs text-slate-900 outline-none focus:border-sky-500 disabled:opacity-60 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
        >
          {devices.length === 0 && <option value="">未发现设备</option>}
          {devices.map((d) => (
            <option key={d.portName} value={d.portName}>
              {d.label}
            </option>
          ))}
        </select>

        <div className="flex gap-2">
          {!connected ? (
            <button
              type="button"
              disabled={!selectedPort || busy}
              onClick={() => connect(selectedPort)}
              className="flex flex-1 items-center justify-center gap-1.5 rounded bg-sky-600 px-2.5 py-1.5 font-medium text-white hover:bg-sky-500 disabled:opacity-50"
            >
              <Plug className="h-3.5 w-3.5" />
              {busy ? "连接中..." : "连接设备"}
            </button>
          ) : (
            <button
              type="button"
              disabled={busy}
              onClick={() => disconnect()}
              className="flex flex-1 items-center justify-center gap-1.5 rounded bg-rose-600 px-2.5 py-1.5 font-medium text-white hover:bg-rose-500 disabled:opacity-50"
            >
              <PlugZap className="h-3.5 w-3.5" />
              断开连接
            </button>
          )}
        </div>

        <label className="mt-2 flex cursor-pointer items-center justify-between text-[0.75rem] text-slate-700 dark:text-slate-300">
          <span className="flex items-center gap-1.5">
            <input
              type="checkbox"
              checked={autoReconnect}
              onChange={(e) => setAutoReconnect(e.target.checked)}
              className="accent-sky-500"
            />
            USB 拔插断线自动重连
          </span>
          {reconnecting && (
            <span className="animate-pulse font-semibold text-amber-600 dark:text-amber-300">
              等待设备重连...
            </span>
          )}
        </label>

        {connected && status?.deviceInfo && (
          <div className="mt-2.5 grid grid-cols-2 gap-x-2 gap-y-1 rounded border border-slate-200 bg-slate-50 px-2 py-1.5 font-mono-code text-[0.75rem] dark:border-slate-700 dark:bg-[#141923]">
            <span className="text-slate-600 dark:text-slate-300">型号</span>
            <span className="truncate text-right font-semibold text-sky-700 dark:text-sky-300">
              {status.deviceInfo.model}
            </span>
            <span className="text-slate-600 dark:text-slate-300">固件</span>
            <span className="text-right text-slate-900 dark:text-slate-100">
              {status.deviceInfo.firmware}
            </span>
            <span className="text-slate-600 dark:text-slate-300">序列号</span>
            <span
              className="truncate text-right text-slate-900 dark:text-slate-100"
              title={status.hwSerial ?? ""}
            >
              {status.hwSerial ?? "-"}
            </span>
            <span className="text-slate-600 dark:text-slate-300">端口</span>
            <span className="truncate text-right text-slate-900 dark:text-slate-100">
              {status.portName}
            </span>
          </div>
        )}
        {isSocketCan && (
          <div className="mt-2 rounded border border-sky-500/35 bg-sky-500/10 px-2 py-1 text-[0.7rem] text-sky-800 dark:text-sky-200">
            Linux SocketCAN 模式（兼容 PEAK PCAN-USB 等）：启动时自动检测或通过 Polkit 配置波特率并拉起接口。
          </div>
        )}
        {isTsMaster && (
          <div className="mt-2 rounded border border-emerald-500/35 bg-emerald-500/10 px-2 py-1 text-[0.7rem] text-emerald-800 dark:text-emerald-200">
            TOSUN TSMaster 硬件模式（支持 CAN 2.0 / ISO CAN-FD；丝印 CAN1..CAN{channelCount} 对应 CAN0..CAN{channelCount - 1}；短接环回 4M/5M 时请勿双端同时勾选 120Ω，仅单端勾选或均不勾选即可）。
          </div>
        )}
        {isH7Tool && (
          <div className="mt-2 rounded border border-amber-500/35 bg-amber-500/10 px-2 py-1 text-[0.7rem] text-amber-900 dark:text-amber-200">
            Armfly H7-TOOL 原生 USB HID 模式（单通道 CAN 2.0 / CAN-FD，支持自动波特率分频、硬件 TEC/REC 监控，无需安装 Wine 或额外驱动；硬件本体不含 120Ω 终端电阻）。
          </div>
        )}
      </section>

      {/* Channel Config (1ch / 2ch / 4ch adaptive) */}
      {visibleChannels.map((ch) => {
        const cfg = draftConfigs[ch];
        const accent = channelAccents[ch % channelAccents.length];
        const chAccent = accent.text;
        const chBorder = accent.border;
        return (
          <section
            key={ch}
            className={`rounded-md border bg-white p-2.5 dark:bg-[#1c2331] ${chBorder}`}
          >
            <div className="mb-2 flex items-center justify-between">
              <label className="flex cursor-pointer items-center gap-1.5 font-semibold">
                <input
                  type="checkbox"
                  checked={enabledChannels[ch] ?? false}
                  disabled={running}
                  onChange={(e) =>
                    setEnabledChannels((prev) =>
                      prev.map((v, idx) => (idx === ch ? e.target.checked : v))
                    )
                  }
                  className="accent-sky-500"
                />
                <span className={chAccent}>
                  {isTsMaster ? `CAN${ch} (硬件 CAN${ch + 1})` : `CAN${ch} 通道`}
                </span>
              </label>

              <div className="flex items-center gap-2">
                <button
                  type="button"
                  disabled={!connected || running || detectingCh !== null}
                  onClick={() => handleDetectBaud(ch)}
                  className="inline-flex items-center gap-0.5 rounded border border-slate-300 bg-slate-50 px-1.5 py-0.5 text-[0.6875rem] font-medium text-slate-800 hover:bg-slate-200 disabled:opacity-45 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100 dark:hover:bg-slate-700"
                  title="逐档扫描常见波特率识别总线真实速率"
                >
                  <Radar className="h-2.5 w-2.5 text-sky-500" />
                  {detectingCh === ch ? "探测中..." : "波特率探测"}
                </button>
                {isTsMaster && (
                  <label
                    className="flex cursor-pointer items-center gap-1 text-[0.75rem] text-slate-700 dark:text-slate-300"
                    title="启用该通道内置 120Ω 终端电阻（接入已终端化实车总线或短接测试时建议关闭）"
                  >
                    <input
                      type="checkbox"
                      checked={cfg.term_120_ohm ?? false}
                      disabled={running}
                      onChange={(e) => updateChannel(ch, { term_120_ohm: e.target.checked })}
                      className="accent-emerald-500"
                    />
                    120Ω
                  </label>
                )}
                {isSerialCanFd && (
                  <label className="flex cursor-pointer items-center gap-1 text-[0.75rem] text-slate-700 dark:text-slate-300">
                    <input
                      type="checkbox"
                      checked={cfg.use_custom_baud}
                      disabled={running}
                      onChange={(e) => updateChannel(ch, { use_custom_baud: e.target.checked })}
                      className="accent-sky-500"
                    />
                    自定义
                  </label>
                )}
              </div>
            </div>

            {!cfg.use_custom_baud || !isSerialCanFd ? (
              <div className={supportsFd ? "grid grid-cols-2 gap-2" : "grid grid-cols-1 gap-2"}>
                <div>
                  <div className="mb-1 text-[0.75rem] text-slate-600 dark:text-slate-300">
                    {supportsFd ? "仲裁域波特率" : "CAN 波特率（经典 CAN 2.0）"}
                  </div>
                  <select
                    value={cfg.arb_baud}
                    disabled={running}
                    onChange={(e) =>
                      updateChannel(ch, { arb_baud: e.target.value as ArbBaud })
                    }
                    className="w-full rounded border border-slate-300 bg-white px-1.5 py-1 font-mono-code text-xs text-slate-900 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
                  >
                    {ARB_BAUD_OPTIONS.map((o) => (
                      <option key={o.value} value={o.value}>
                        {o.label}
                      </option>
                    ))}
                  </select>
                </div>
                {supportsFd && (
                  <div>
                    <div className="mb-1 text-[0.75rem] text-slate-600 dark:text-slate-300">
                      数据域波特率 (FD)
                    </div>
                    <select
                      value={cfg.data_baud}
                      disabled={running}
                      onChange={(e) =>
                        updateChannel(ch, { data_baud: e.target.value as DataBaud })
                      }
                      className="w-full rounded border border-slate-300 bg-white px-1.5 py-1 font-mono-code text-xs text-slate-900 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
                    >
                      {DATA_BAUD_OPTIONS.map((o) => (
                        <option key={o.value} value={o.value}>
                          {o.label}
                        </option>
                      ))}
                    </select>
                  </div>
                )}
              </div>
            ) : (
              <div className="space-y-2">
                {(["arb", "data"] as const).map((phase) => {
                  const key = `${ch}-${phase}`;
                  const timing = phase === "arb" ? cfg.arb_timing : cfg.data_timing;
                  const setField = (field: keyof typeof timing, val: number) => {
                    const next = { ...timing, [field]: val };
                    updateChannel(
                      ch,
                      phase === "arb" ? { arb_timing: next } : { data_timing: next }
                    );
                  };
                  return (
                    <div
                      key={phase}
                      className="rounded border border-slate-200 bg-slate-50 p-1.5 dark:border-slate-700 dark:bg-[#141923]"
                    >
                      <div className="mb-1 flex items-center justify-between text-[0.75rem]">
                        <span className="font-medium text-slate-700 dark:text-slate-200">
                          {phase === "arb" ? "仲裁域" : "数据域"}
                        </span>
                        <div className="flex items-center gap-1">
                          <input
                            type="text"
                            value={solverTarget[key].baud}
                            disabled={running}
                            onChange={(e) =>
                              setSolverTarget((prev) => ({
                                ...prev,
                                [key]: { ...prev[key], baud: e.target.value },
                              }))
                            }
                            className="w-16 rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code text-[0.6875rem] text-slate-900 dark:border-slate-600 dark:bg-[#1c2331] dark:text-slate-100"
                            title="目标波特率 Hz"
                          />
                          <input
                            type="text"
                            value={solverTarget[key].sp}
                            disabled={running}
                            onChange={(e) =>
                              setSolverTarget((prev) => ({
                                ...prev,
                                [key]: { ...prev[key], sp: e.target.value },
                              }))
                            }
                            className="w-9 rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code text-[0.6875rem] text-slate-900 dark:border-slate-600 dark:bg-[#1c2331] dark:text-slate-100"
                            title="目标采样点 %"
                          />
                          <button
                            type="button"
                            disabled={running}
                            onClick={() => handleSolveTiming(ch, phase)}
                            className="inline-flex items-center gap-0.5 rounded bg-slate-200 px-1.5 py-0.5 text-[0.6875rem] font-medium text-slate-900 hover:bg-slate-300 dark:bg-slate-700 dark:text-slate-100 dark:hover:bg-slate-600"
                            title="按 60MHz 时钟自动求解寄存器"
                          >
                            <Calculator className="h-2.5 w-2.5" />
                            计算
                          </button>
                        </div>
                      </div>
                      <div className="grid grid-cols-4 gap-1 font-mono-code text-[0.75rem]">
                        {(
                          [
                            ["sjw", "SJW", 0, 3],
                            ["tseg1", "TS1", 0, 15],
                            ["tseg2", "TS2", 0, 7],
                            ["brp", "BRP", 1, 1024],
                          ] as const
                        ).map(([field, lbl, min, max]) => (
                          <label key={field} className="flex flex-col">
                            <span className="text-[0.6875rem] text-slate-600 dark:text-slate-300">
                              {lbl}
                            </span>
                            <input
                              type="number"
                              min={min}
                              max={max}
                              disabled={running}
                              value={timing[field]}
                              onChange={(e) =>
                                setField(field, Number.parseInt(e.target.value, 10) || min)
                              }
                              className="rounded border border-slate-300 bg-white px-1 py-0.5 text-slate-900 dark:border-slate-600 dark:bg-[#1c2331] dark:text-slate-100"
                            />
                          </label>
                        ))}
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </section>
        );
      })}

      {detectMsg && (
        <div className="rounded-md border border-sky-500/40 bg-sky-500/10 px-2.5 py-1.5 text-[0.75rem] text-sky-800 dark:text-sky-200">
          {detectMsg}
        </div>
      )}

      {/* Start / Stop Actions */}
      <section className="rounded-md border border-slate-300 bg-white p-2.5 dark:border-slate-700 dark:bg-[#1c2331]">
        {isSerialCanFd && (
          <label className="mb-2 flex cursor-pointer items-center gap-1.5 text-[0.75rem] text-slate-700 dark:text-slate-300">
            <input
              type="checkbox"
              checked={saveToFlash}
              disabled={running}
              onChange={(e) => setSaveToFlash(e.target.checked)}
              className="accent-amber-500"
            />
            参数写入设备 Flash（默认关闭以保护 Flash 寿命）
          </label>
        )}

        {!running ? (
          <button
            type="button"
            disabled={!connected || busy}
            onClick={() => startChannels()}
            className="flex w-full items-center justify-center gap-1.5 rounded bg-emerald-600 px-3 py-2 font-semibold text-white hover:bg-emerald-500 disabled:opacity-50"
          >
            <Play className="h-3.5 w-3.5 fill-current" />
            启动所选通道
          </button>
        ) : (
          <button
            type="button"
            disabled={busy}
            onClick={() => stopChannels()}
            className="flex w-full items-center justify-center gap-1.5 rounded bg-amber-600 px-3 py-2 font-semibold text-white hover:bg-amber-500 disabled:opacity-50"
          >
            <Square className="h-3.5 w-3.5 fill-current" />
            停止所有通道
          </button>
        )}
      </section>

      {/* CAN0 <-> CAN1 Bridge Relay (Dual-channel devices only) */}
      {channelCount >= 2 && (
        <section className="rounded-md border border-slate-300 bg-white p-2.5 dark:border-slate-700 dark:bg-[#1c2331]">
          <div className="mb-1.5 flex items-center justify-between">
            <span className="flex items-center gap-1 font-semibold text-slate-900 dark:text-white">
              <ArrowLeftRight className="h-3.5 w-3.5 text-cyan-600 dark:text-cyan-400" />
              CAN0 ↔ CAN1 软件透传中继
            </span>
            <span className="font-mono-code text-[0.6875rem] text-slate-600 dark:text-slate-300">
              已转发: {relay.relayedCount.toLocaleString()}
            </span>
          </div>
          <div className="flex items-center gap-3 text-[0.75rem]">
            <label className="flex cursor-pointer items-center gap-1 text-slate-800 dark:text-slate-200">
              <input
                type="checkbox"
                checked={relay.can0ToCan1}
                onChange={(e) => toggleRelay(e.target.checked, relay.can1ToCan0)}
                className="accent-cyan-500"
              />
              CAN0 → CAN1
            </label>
            <label className="flex cursor-pointer items-center gap-1 text-slate-800 dark:text-slate-200">
              <input
                type="checkbox"
                checked={relay.can1ToCan0}
                onChange={(e) => toggleRelay(relay.can0ToCan1, e.target.checked)}
                className="accent-cyan-500"
              />
              CAN1 → CAN0
            </label>
          </div>
          {(relay.can0ToCan1 || relay.can1ToCan0) && (
            <div className="mt-1 text-[0.6875rem] text-amber-700 dark:text-amber-300">
              注意：若 CAN0 与 CAN1 物理短接，请勿开启透传中继以免形成总线广播风暴。
            </div>
          )}
        </section>
      )}

      {/* Mock High-Throughput Traffic Generator */}
      {status?.isMock && running && (
        <section className="rounded-md border border-violet-500/40 bg-violet-500/10 p-2.5">
          <div className="mb-1.5 flex items-center justify-between">
            <span className="flex items-center gap-1 font-semibold text-violet-700 dark:text-violet-300">
              <Zap className="h-3.5 w-3.5" />
              虚拟流量压测发生器
            </span>
            <span className="font-mono-code text-[0.75rem] font-semibold text-violet-700 dark:text-violet-200">
              {status.mockTrafficFps} fps
            </span>
          </div>
          <div className="grid grid-cols-4 gap-1">
            {[0, 1000, 10000, 20000].map((fps) => (
              <button
                key={fps}
                type="button"
                onClick={() => setMockTraffic(fps)}
                className={`rounded px-1.5 py-1 font-mono-code text-[0.75rem] font-medium transition ${
                  status.mockTrafficFps === fps
                    ? "bg-violet-600 text-white"
                    : "border border-slate-300 bg-white text-slate-800 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#1c2331] dark:text-slate-100 dark:hover:bg-slate-700"
                }`}
              >
                {fps === 0 ? "停止" : `${fps / 1000}k`}
              </button>
            ))}
          </div>
        </section>
      )}
    </div>
  );
}
