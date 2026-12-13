import { useEffect, useState } from "react";
import {
  Activity,
  Bot,
  KeyRound,
  ListChecks,
  Play,
  Send,
  ShieldCheck,
  Stethoscope,
  Trash2,
} from "lucide-react";
import { canApi, isTauriRuntime } from "../api/canApi";
import { useWorkbench } from "../context/WorkbenchContext";
import type {
  IsoTpConfig,
  SecurityAlgo,
  TesterPresentStatusDto,
  UdsExchangeResultDto,
  UdsStepDto,
} from "../types/can";

const DEFAULT_ISOTP: IsoTpConfig = {
  channel: 0,
  txId: 0x7e0,
  rxId: 0x7e8,
  isExtended: false,
  isFd: false,
  isBrs: false,
  txDl: 8,
  padEnabled: true,
  padByte: 0x55,
  blockSize: 0,
  stMin: 0,
  p2Ms: 500,
  p2StarMs: 5000,
  nCrMs: 1000,
};

const QUICK_SERVICES: { label: string; hex: string; desc: string }[] = [
  { label: "10 01 默认会话", hex: "10 01", desc: "DefaultSession" },
  { label: "10 03 扩展会话", hex: "10 03", desc: "ExtendedDiagnosticSession" },
  { label: "11 01 硬复位", hex: "11 01", desc: "HardReset" },
  { label: "22 F1 90 读 VIN", hex: "22 F1 90", desc: "Read VIN (17B 多帧)" },
  { label: "22 F1 87 零件号", hex: "22 F1 87", desc: "SparePartNumber" },
  { label: "22 F1 95 软件版本", hex: "22 F1 95", desc: "SoftwareVersion" },
  { label: "19 02 FF 读 DTC", hex: "19 02 FF", desc: "ReportDTCByStatusMask" },
  { label: "14 FF FF FF 清 DTC", hex: "14 FF FF FF", desc: "ClearDiagnosticInfo" },
  { label: "27 01 请求 Seed", hex: "27 01", desc: "SecurityAccess RequestSeed" },
  { label: "31 01 FF 00 例行", hex: "31 01 FF 00", desc: "RoutineControl Start" },
  { label: "3E 00 在线心跳", hex: "3E 00", desc: "TesterPresent" },
];

const DEFAULT_SEQUENCE: { name: string; hex: string; delayAfterMs: number }[] = [
  { name: "进入扩展会话", hex: "10 03", delayAfterMs: 50 },
  { name: "读取 VIN (17B ISO-TP)", hex: "22 F1 90", delayAfterMs: 50 },
  { name: "读取软件版本", hex: "22 F1 95", delayAfterMs: 50 },
  { name: "读取全部 DTC", hex: "19 02 FF", delayAfterMs: 0 },
];

function parseHexBytes(text: string): number[] | null {
  const cleaned = text.trim().replace(/0x/gi, "");
  if (!cleaned) return [];
  const tokens = cleaned.split(/[\s,;]+/).filter(Boolean);
  const out: number[] = [];
  for (const tok of tokens) {
    if (!/^[0-9a-fA-F]{1,2}$/.test(tok)) return null;
    out.push(parseInt(tok, 16));
  }
  return out;
}

function fmtHex(bytes: number[]): string {
  return bytes.map((b) => b.toString(16).toUpperCase().padStart(2, "0")).join(" ");
}

export function UdsPanel() {
  const { setErrorMsg } = useWorkbench();

  const [cfg, setCfg] = useState<IsoTpConfig>(DEFAULT_ISOTP);
  const [txIdHex, setTxIdHex] = useState("7E0");
  const [rxIdHex, setRxIdHex] = useState("7E8");
  const [padHex, setPadHex] = useState("55");
  const [virtualEcu, setVirtualEcu] = useState(false);
  const [tpStatus, setTpStatus] = useState<TesterPresentStatusDto>({
    active: false,
    intervalMs: 2000,
    sentCount: 0,
  });
  const [tpIntervalMs, setTpIntervalMs] = useState(2000);

  const [reqHex, setReqHex] = useState("22 F1 90");
  const [busy, setBusy] = useState(false);
  const [logs, setLogs] = useState<{ id: number; title?: string; res: UdsExchangeResultDto }[]>([]);

  // SecurityAccess 0x27 Seed-Key helper
  const [secAlgo, setSecAlgo] = useState<SecurityAlgo>("xorMask");
  const [secMaskHex, setSecMaskHex] = useState("A55AC33C");
  const [lastSeed, setLastSeed] = useState<number[]>([]);

  // Sequence runner
  const [showSeq, setShowSeq] = useState(false);
  const [seqRows, setSeqRows] = useState(DEFAULT_SEQUENCE);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    canApi.udsGetVirtualEcu().then(setVirtualEcu).catch(() => {});
    canApi.udsGetTesterPresent().then(setTpStatus).catch(() => {});
  }, []);

  useEffect(() => {
    if (!isTauriRuntime() || !tpStatus.active) return;
    const t = window.setInterval(() => {
      canApi.udsGetTesterPresent().then(setTpStatus).catch(() => {});
    }, 500);
    return () => window.clearInterval(t);
  }, [tpStatus.active]);

  const buildEffectiveCfg = (): IsoTpConfig | null => {
    const txId = parseInt(txIdHex.trim().replace(/^0x/i, ""), 16);
    const rxId = parseInt(rxIdHex.trim().replace(/^0x/i, ""), 16);
    const padByte = parseInt(padHex.trim().replace(/^0x/i, ""), 16);
    if (Number.isNaN(txId) || Number.isNaN(rxId) || Number.isNaN(padByte)) {
      setErrorMsg("请输入有效的十六进制 Req ID / Resp ID / Padding");
      return null;
    }
    return {
      ...cfg,
      txId,
      rxId,
      padByte: padByte & 0xff,
      txDl: cfg.isFd ? Math.max(8, cfg.txDl) : 8,
    };
  };

  const handleToggleVirtualEcu = async () => {
    const eff = buildEffectiveCfg();
    if (!eff) return;
    try {
      const next = await canApi.udsSetVirtualEcu(eff, !virtualEcu);
      setVirtualEcu(next);
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handleToggleTesterPresent = async () => {
    const eff = buildEffectiveCfg();
    if (!eff) return;
    try {
      const st = await canApi.udsSetTesterPresent(eff, !tpStatus.active, tpIntervalMs);
      setTpStatus(st);
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const sendPayload = async (bytes: number[], title?: string) => {
    const eff = buildEffectiveCfg();
    if (!eff) return;
    if (virtualEcu) {
      await canApi.udsSetVirtualEcu(eff, true).catch(() => {});
    }
    setBusy(true);
    setErrorMsg(null);
    try {
      const res = await canApi.udsExchange(eff, bytes);
      setLogs((prev) => [{ id: Date.now() + Math.random(), title, res }, ...prev].slice(0, 100));
      if (res.isPositive && res.respData.length >= 3 && res.respData[0] === 0x67 && res.respData[1] % 2 === 1) {
        setLastSeed(res.respData.slice(2));
      }
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleSendSingle = async () => {
    const bytes = parseHexBytes(reqHex);
    if (!bytes || bytes.length === 0) {
      setErrorMsg("请输入有效的十六进制 UDS 服务载荷，如 22 F1 90");
      return;
    }
    await sendPayload(bytes);
  };

  const handleAutoUnlock27 = async () => {
    if (lastSeed.length === 0) {
      setErrorMsg("请先发送 27 01 获取 Seed");
      return;
    }
    const mask = parseInt(secMaskHex.trim().replace(/^0x/i, ""), 16) >>> 0;
    try {
      const key = await canApi.udsComputeKey(lastSeed, secAlgo, mask);
      const req = [0x27, 0x02, ...key];
      setReqHex(fmtHex(req));
      await sendPayload(req, "0x27 发送计算密钥 (SendKey)");
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handleRunSequence = async () => {
    const eff = buildEffectiveCfg();
    if (!eff) return;
    const steps: UdsStepDto[] = [];
    for (const r of seqRows) {
      const bytes = parseHexBytes(r.hex);
      if (!bytes || bytes.length === 0) {
        setErrorMsg(`序列步骤「${r.name}」的 Hex 格式无效`);
        return;
      }
      steps.push({ name: r.name, payload: bytes, delayAfterMs: r.delayAfterMs });
    }
    if (virtualEcu) {
      await canApi.udsSetVirtualEcu(eff, true).catch(() => {});
    }
    setBusy(true);
    setErrorMsg(null);
    try {
      const results = await canApi.udsRunSequence(eff, steps);
      setLogs((prev) => [
        ...results
          .reverse()
          .map((sr, i) => ({ id: Date.now() + i + Math.random(), title: `序列: ${sr.name}`, res: sr.result })),
        ...prev,
      ].slice(0, 120));
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex h-full flex-col bg-white text-xs text-slate-900 dark:bg-[#141923] dark:text-slate-100">
      {/* Row 1: ISO-TP Transport Config + Virtual ECU + TesterPresent */}
      <div className="flex flex-wrap items-center gap-2 border-b border-slate-300 bg-slate-100 px-3 py-1.5 dark:border-slate-700 dark:bg-[#1b2230]">
        <div className="flex items-center gap-1.5 font-semibold text-slate-900 dark:text-white">
          <Stethoscope className="h-3.5 w-3.5 text-sky-600 dark:text-sky-400" />
          UDS 诊断 (ISO 15765-2 / 14229)
        </div>

        <select
          value={cfg.channel}
          onChange={(e) => setCfg({ ...cfg, channel: Number(e.target.value) })}
          className="rounded border border-slate-300 bg-white px-1.5 py-0.5 text-xs dark:border-slate-600 dark:bg-[#141923]"
        >
          <option value={0}>CAN0</option>
          <option value={1}>CAN1</option>
        </select>

        <label className="flex items-center gap-1 font-mono-code">
          <span className="font-sans text-[0.75rem] text-slate-600 dark:text-slate-300">Req:0x</span>
          <input
            value={txIdHex}
            onChange={(e) => setTxIdHex(e.target.value)}
            className="w-16 rounded border border-slate-300 bg-white px-1.5 py-0.5 uppercase dark:border-slate-600 dark:bg-[#141923]"
          />
        </label>

        <label className="flex items-center gap-1 font-mono-code">
          <span className="font-sans text-[0.75rem] text-slate-600 dark:text-slate-300">Resp:0x</span>
          <input
            value={rxIdHex}
            onChange={(e) => setRxIdHex(e.target.value)}
            className="w-16 rounded border border-slate-300 bg-white px-1.5 py-0.5 uppercase dark:border-slate-600 dark:bg-[#141923]"
          />
        </label>

        <label className="flex cursor-pointer items-center gap-1 text-[0.75rem]">
          <input
            type="checkbox"
            checked={cfg.isExtended}
            onChange={(e) => setCfg({ ...cfg, isExtended: e.target.checked })}
          />
          EXT
        </label>

        <label className="flex cursor-pointer items-center gap-1 text-[0.75rem]">
          <input
            type="checkbox"
            checked={cfg.isFd}
            onChange={(e) =>
              setCfg({
                ...cfg,
                isFd: e.target.checked,
                isBrs: e.target.checked,
                txDl: e.target.checked ? 64 : 8,
              })
            }
            className="accent-violet-500"
          />
          FD
        </label>

        {cfg.isFd && (
          <select
            value={cfg.txDl}
            onChange={(e) => setCfg({ ...cfg, txDl: Number(e.target.value) })}
            className="rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code text-[0.75rem] dark:border-slate-600 dark:bg-[#141923]"
            title="ISO-TP CAN-FD 最大单帧长度 TX_DL"
          >
            {[8, 12, 16, 20, 24, 32, 48, 64].map((dl) => (
              <option key={dl} value={dl}>
                {dl}B
              </option>
            ))}
          </select>
        )}

        <label className="flex items-center gap-1 font-mono-code text-[0.75rem]">
          <span className="font-sans text-slate-600 dark:text-slate-300">Pad:0x</span>
          <input
            value={padHex}
            onChange={(e) => setPadHex(e.target.value)}
            className="w-9 rounded border border-slate-300 bg-white px-1 py-0.5 uppercase dark:border-slate-600 dark:bg-[#141923]"
          />
        </label>

        <div className="ml-auto flex items-center gap-1.5">
          <button
            type="button"
            onClick={handleToggleVirtualEcu}
            className={`inline-flex items-center gap-1 rounded px-2 py-0.5 text-[0.75rem] font-medium ${
              virtualEcu
                ? "bg-teal-600 text-white"
                : "border border-slate-300 bg-white text-slate-800 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100"
            }`}
            title="开启内置模拟 ECU（含 17B VIN 多帧、3 条 DTC、0x27 解锁），无需实车即可体验完整 ISO-TP"
          >
            <Bot className="h-3 w-3" />
            模拟 ECU: {virtualEcu ? "ON" : "OFF"}
          </button>

          <button
            type="button"
            onClick={handleToggleTesterPresent}
            className={`inline-flex items-center gap-1 rounded px-2 py-0.5 text-[0.75rem] font-medium ${
              tpStatus.active
                ? "bg-emerald-600 text-white"
                : "border border-slate-300 bg-white text-slate-800 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100"
            }`}
            title="周期发送 0x3E 0x80 抑制正响应心跳保活"
          >
            <Activity className="h-3 w-3" />
            3E 保活 {tpStatus.active ? `(${tpStatus.sentCount})` : ""}
          </button>
          <input
            type="number"
            min={200}
            max={10000}
            value={tpIntervalMs}
            disabled={tpStatus.active}
            onChange={(e) => setTpIntervalMs(Number(e.target.value) || 2000)}
            className="w-16 rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code text-[0.75rem] disabled:opacity-50 dark:border-slate-600 dark:bg-[#141923]"
            title="TesterPresent 周期 (ms)"
          />
        </div>
      </div>

      {/* Row 2: Quick Service Templates */}
      <div className="flex flex-wrap items-center gap-1 border-b border-slate-300 bg-slate-50 px-3 py-1.5 dark:border-slate-700 dark:bg-[#171d29]">
        <span className="mr-1 text-[0.75rem] font-semibold text-slate-600 dark:text-slate-300">
          常用服务:
        </span>
        {QUICK_SERVICES.map((svc) => (
          <button
            key={svc.hex}
            type="button"
            disabled={busy}
            onClick={() => {
              setReqHex(svc.hex);
              sendPayload(parseHexBytes(svc.hex)!, svc.label);
            }}
            title={`${svc.desc} (${svc.hex})`}
            className="rounded border border-slate-300 bg-white px-2 py-0.5 text-[0.75rem] text-slate-800 hover:border-sky-500 hover:bg-sky-500/15 dark:border-slate-600 dark:bg-[#1c2331] dark:text-slate-100"
          >
            {svc.label}
          </button>
        ))}
        <button
          type="button"
          onClick={() => setShowSeq((v) => !v)}
          className={`ml-auto inline-flex items-center gap-1 rounded px-2 py-0.5 text-[0.75rem] font-medium ${
            showSeq
              ? "bg-indigo-600 text-white"
              : "border border-slate-300 bg-white text-slate-800 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100"
          }`}
        >
          <ListChecks className="h-3 w-3" />
          诊断序列
        </button>
      </div>

      {/* Optional Sequence Runner Drawer */}
      {showSeq && (
        <div className="border-b border-slate-300 bg-indigo-500/10 px-3 py-2 dark:border-slate-700">
          <div className="mb-1.5 flex items-center justify-between">
            <span className="font-semibold text-indigo-800 dark:text-indigo-200">
              多步诊断序列脚本（遇负响应自动中止）
            </span>
            <button
              type="button"
              disabled={busy}
              onClick={handleRunSequence}
              className="inline-flex items-center gap-1 rounded bg-indigo-600 px-2.5 py-1 text-[0.75rem] font-semibold text-white hover:bg-indigo-500 disabled:opacity-40"
            >
              <Play className="h-3 w-3 fill-current" />
              执行全部 ({seqRows.length} 步)
            </button>
          </div>
          <div className="grid grid-cols-1 gap-1 md:grid-cols-2">
            {seqRows.map((row, idx) => (
              <div
                key={idx}
                className="flex items-center gap-1.5 rounded border border-slate-300 bg-white px-2 py-1 dark:border-slate-600 dark:bg-[#141923]"
              >
                <span className="font-mono-code text-[0.6875rem] text-slate-500">#{idx + 1}</span>
                <input
                  value={row.name}
                  onChange={(e) =>
                    setSeqRows((prev) =>
                      prev.map((x, i) => (i === idx ? { ...x, name: e.target.value } : x))
                    )
                  }
                  className="w-32 rounded border border-slate-300 bg-transparent px-1 py-0.5 text-[0.75rem] dark:border-slate-600"
                />
                <input
                  value={row.hex}
                  onChange={(e) =>
                    setSeqRows((prev) =>
                      prev.map((x, i) => (i === idx ? { ...x, hex: e.target.value } : x))
                    )
                  }
                  className="flex-1 rounded border border-slate-300 bg-transparent px-1.5 py-0.5 font-mono-code text-[0.75rem] uppercase dark:border-slate-600"
                />
                <input
                  type="number"
                  min={0}
                  value={row.delayAfterMs}
                  onChange={(e) =>
                    setSeqRows((prev) =>
                      prev.map((x, i) =>
                        i === idx ? { ...x, delayAfterMs: Number(e.target.value) || 0 } : x
                      )
                    )
                  }
                  className="w-12 rounded border border-slate-300 bg-transparent px-1 py-0.5 font-mono-code text-[0.75rem] dark:border-slate-600"
                  title="步骤后延时 ms"
                />
              </div>
            ))}
          </div>
        </div>
      )}

      {/* Row 3: Manual Request + 0x27 Seed-Key Helper */}
      <div className="flex flex-wrap items-center gap-2 border-b border-slate-300 bg-slate-100 px-3 py-1.5 dark:border-slate-700 dark:bg-[#1b2230]">
        <input
          value={reqHex}
          onChange={(e) => setReqHex(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") handleSendSingle();
          }}
          placeholder="输入 UDS 请求字节 (Hex)，例如: 22 F1 90"
          className="min-w-[220px] flex-1 rounded border border-slate-300 bg-white px-2.5 py-1 font-mono-code text-xs uppercase outline-none focus:border-sky-500 dark:border-slate-600 dark:bg-[#141923]"
        />
        <button
          type="button"
          disabled={busy}
          onClick={handleSendSingle}
          className="inline-flex items-center gap-1 rounded bg-sky-600 px-3 py-1 font-semibold text-white hover:bg-sky-500 disabled:opacity-40"
        >
          <Send className="h-3 w-3" />
          发送诊断请求
        </button>

        {/* Compact 0x27 Key Generator */}
        <div className="flex items-center gap-1 border-l border-slate-300 pl-2 dark:border-slate-600">
          <KeyRound className="h-3.5 w-3.5 text-amber-500" />
          <select
            value={secAlgo}
            onChange={(e) => setSecAlgo(e.target.value as SecurityAlgo)}
            className="rounded border border-slate-300 bg-white px-1 py-0.5 text-[0.75rem] dark:border-slate-600 dark:bg-[#141923]"
          >
            <option value="xorMask">XOR Mask</option>
            <option value="addMask">ADD Mask</option>
            <option value="bitNotXor">~Seed ^ Mask</option>
            <option value="swapXor">Swap ^ Mask</option>
          </select>
          <input
            value={secMaskHex}
            onChange={(e) => setSecMaskHex(e.target.value)}
            className="w-20 rounded border border-slate-300 bg-white px-1.5 py-0.5 font-mono-code text-[0.75rem] uppercase dark:border-slate-600 dark:bg-[#141923]"
            title="安全算法 32-bit Mask (默认 A55AC33C 匹配内置模拟 ECU)"
          />
          <button
            type="button"
            disabled={busy || lastSeed.length === 0}
            onClick={handleAutoUnlock27}
            className="inline-flex items-center gap-1 rounded bg-amber-600 px-2 py-0.5 text-[0.75rem] font-medium text-white hover:bg-amber-500 disabled:opacity-40"
            title={
              lastSeed.length > 0
                ? `基于 Seed [${fmtHex(lastSeed)}] 计算并发送 27 02 Key`
                : "先发送 27 01 获取 Seed 后可用"
            }
          >
            <ShieldCheck className="h-3 w-3" />
            算 Key 解锁
          </button>
        </div>

        <button
          type="button"
          onClick={() => setLogs([])}
          className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2 py-1 text-[0.75rem] hover:bg-rose-50 hover:text-rose-700 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100"
        >
          <Trash2 className="h-3 w-3" />
          清记录
        </button>
      </div>

      {/* Diagnostic Console Results */}
      <div className="min-h-0 flex-1 overflow-auto p-3">
        {logs.length === 0 ? (
          <div className="flex h-full flex-col items-center justify-center gap-2 text-center text-slate-600 dark:text-slate-300">
            <Stethoscope className="h-9 w-9 text-slate-400" />
            <div className="font-semibold">等待发送 UDS 诊断请求</div>
            <div className="max-w-md text-[0.75rem]">
              无实车时可点击右上角 <strong>模拟 ECU: OFF → ON</strong>，随后点击“22 F1 90 读 VIN”或“19 02 FF 读 DTC”即可体验真实 ISO-TP 多帧重组、NRC 释义与 0x27 安全解锁（原始帧同步显示在监控面板）。
            </div>
          </div>
        ) : (
          <div className="space-y-2">
            {logs.map(({ id, title, res }) => (
              <div
                key={id}
                className={`rounded-md border p-2.5 ${
                  res.error
                    ? "border-rose-500/60 bg-rose-500/10"
                    : res.isPositive
                      ? "border-emerald-500/50 bg-emerald-500/10"
                      : "border-amber-500/60 bg-amber-500/10"
                }`}
              >
                <div className="flex flex-wrap items-center gap-2">
                  <span
                    className={`rounded px-1.5 py-0.5 text-[0.6875rem] font-bold text-white ${
                      res.error
                        ? "bg-rose-600"
                        : res.isPositive
                          ? "bg-emerald-600"
                          : "bg-amber-600"
                    }`}
                  >
                    {res.error ? "ERROR" : res.isPositive ? "POSITIVE" : `NRC 0x${res.nrc?.toString(16).toUpperCase().padStart(2, "0")}`}
                  </span>
                  <span className="font-semibold text-slate-900 dark:text-white">
                    {title ?? res.reqSidName}
                  </span>
                  <span className="text-slate-700 dark:text-slate-200">— {res.summary}</span>
                  <span className="ml-auto font-mono-code text-[0.6875rem] text-slate-600 dark:text-slate-300">
                    TX:{res.txFrames}帧 · RX:{res.rxFrames}帧 · {res.elapsedMs.toFixed(1)} ms
                  </span>
                </div>

                <div className="mt-1.5 grid grid-cols-1 gap-1 font-mono-code text-[0.75rem]">
                  <div className="flex gap-2">
                    <span className="w-8 shrink-0 font-bold text-amber-700 dark:text-amber-300">
                      TX:
                    </span>
                    <span className="select-text break-all text-slate-900 dark:text-slate-100">
                      {fmtHex(res.reqData)}
                    </span>
                  </div>
                  {res.respData.length > 0 && (
                    <div className="flex gap-2">
                      <span className="w-8 shrink-0 font-bold text-sky-700 dark:text-sky-300">
                        RX:
                      </span>
                      <span className="select-text break-all text-slate-900 dark:text-slate-100">
                        {fmtHex(res.respData)}
                      </span>
                    </div>
                  )}
                </div>

                {res.dtcs.length > 0 && (
                  <div className="mt-2 rounded border border-slate-300 bg-white p-2 dark:border-slate-700 dark:bg-[#141923]">
                    <div className="mb-1 text-[0.6875rem] font-semibold text-slate-600 dark:text-slate-300">
                      解码故障码列表 ({res.dtcs.length} 条)
                    </div>
                    <div className="space-y-1 font-mono-code text-[0.75rem]">
                      {res.dtcs.map((d, idx) => (
                        <div key={idx} className="flex flex-wrap items-center gap-2">
                          <span className="font-bold text-rose-600 dark:text-rose-400">
                            {d.code}
                          </span>
                          <span className="text-slate-500">
                            (0x{d.rawHex}, Status=0x{d.statusByte.toString(16).toUpperCase().padStart(2, "0")})
                          </span>
                          <div className="flex flex-wrap gap-1">
                            {d.flags.map((fl) => (
                              <span
                                key={fl}
                                className="rounded bg-amber-500/20 px-1.5 py-0 font-sans text-[0.6875rem] text-amber-800 dark:text-amber-300"
                              >
                                {fl}
                              </span>
                            ))}
                          </div>
                        </div>
                      ))}
                    </div>
                  </div>
                )}
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
