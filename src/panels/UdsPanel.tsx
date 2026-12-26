import { useEffect, useMemo, useState } from "react";
import {
  Activity,
  Bot,
  Download,
  KeyRound,
  ListChecks,
  Play,
  Plus,
  Search,
  Send,
  ShieldCheck,
  SlidersHorizontal,
  Stethoscope,
  Trash2,
  X,
} from "lucide-react";
import { canApi, isTauriRuntime } from "../api/canApi";
import { UdsFlasherView } from "../components/UdsFlasherView";
import { useWorkbench } from "../context/WorkbenchContext";
import {
  DTC_STATUS_BITS,
  UDS_GROUPS,
  UDS_SERVICES,
  defaultFieldValues,
  fmtHex,
  parseHexBytes,
  type UdsFieldDef,
  type UdsServiceDef,
} from "../data/udsServices";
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

const DEFAULT_SEQUENCE: { name: string; hex: string; delayAfterMs: number }[] = [
  { name: "进入扩展会话", hex: "10 03", delayAfterMs: 50 },
  { name: "读取 VIN (17B ISO-TP)", hex: "22 F1 90", delayAfterMs: 50 },
  { name: "读取软件版本", hex: "22 F1 95", delayAfterMs: 50 },
  { name: "读取全部 DTC", hex: "19 02 FF", delayAfterMs: 0 },
];

interface PerServiceFormState {
  subHex: string;
  suppressPos: boolean;
  values: Record<string, string>;
}

function buildInitialFormMap(): Record<number, PerServiceFormState> {
  const map: Record<number, PerServiceFormState> = {};
  for (const svc of UDS_SERVICES) {
    map[svc.sid] = {
      subHex: svc.subFunctions?.[0]?.value ?? "01",
      suppressPos: false,
      values: defaultFieldValues(svc),
    };
  }
  return map;
}

export function UdsPanel() {
  const { status, setErrorMsg } = useWorkbench();

  // ISO-TP transport & addressing
  const [cfg, setCfg] = useState<IsoTpConfig>(DEFAULT_ISOTP);
  const [txIdHex, setTxIdHex] = useState("7E0");
  const [funcIdHex, setFuncIdHex] = useState("7DF");
  const [useFunctional, setUseFunctional] = useState(false);
  const [rxIdHex, setRxIdHex] = useState("7E8");
  const [padHex, setPadHex] = useState("55");
  const [showTiming, setShowTiming] = useState(false);
  const [udsMode, setUdsMode] = useState<"diag" | "flasher">("diag");

  const [virtualEcu, setVirtualEcu] = useState(false);
  const [tpStatus, setTpStatus] = useState<TesterPresentStatusDto>({
    active: false,
    intervalMs: 2000,
    sentCount: 0,
  });
  const [tpIntervalMs, setTpIntervalMs] = useState(2000);

  // Service Tree & structured builder state
  const [searchQuery, setSearchQuery] = useState("");
  const [selectedSid, setSelectedSid] = useState<number>(0x22);
  const [formMap, setFormMap] = useState<Record<number, PerServiceFormState>>(buildInitialFormMap);
  const [rawHexOverride, setRawHexOverride] = useState<string | null>(null);
  const [autoIncBsc, setAutoIncBsc] = useState(true);

  const [busy, setBusy] = useState(false);
  const [logs, setLogs] = useState<
    { id: number; title?: string; functional: boolean; res: UdsExchangeResultDto }[]
  >([]);

  // SecurityAccess 0x27 Seed-Key helper (supports arbitrary level pair)
  const [secAlgo, setSecAlgo] = useState<SecurityAlgo>("xorMask");
  const [secMaskHex, setSecMaskHex] = useState("A55AC33C");
  const [lastSeed, setLastSeed] = useState<{ level: number; bytes: number[] } | null>(null);

  // Diagnostic Sequence runner
  const [showSeq, setShowSeq] = useState(false);
  const [seqRows, setSeqRows] = useState(DEFAULT_SEQUENCE);

  const activeSvc: UdsServiceDef = useMemo(
    () => UDS_SERVICES.find((s) => s.sid === selectedSid) ?? UDS_SERVICES[0],
    [selectedSid],
  );
  const activeForm = formMap[activeSvc.sid];

  const builtPdu = useMemo(
    () => activeSvc.buildPdu(activeForm.values, activeForm.subHex, activeForm.suppressPos),
    [activeSvc, activeForm],
  );

  const effectiveReqHex = rawHexOverride ?? (builtPdu.bytes.length > 0 ? fmtHex(builtPdu.bytes) : "");

  const filteredServicesByGroup = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return UDS_GROUPS.map((g) => ({
      group: g,
      services: UDS_SERVICES.filter(
        (s) =>
          s.group === g.id &&
          (!q ||
            s.sidHex.toLowerCase().includes(q) ||
            `0x${s.sidHex.toLowerCase()}`.includes(q) ||
            s.zhName.toLowerCase().includes(q) ||
            s.enName.toLowerCase().includes(q) ||
            s.desc.toLowerCase().includes(q)),
      ),
    })).filter((g) => g.services.length > 0);
  }, [searchQuery]);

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

  const updateForm = (patch: Partial<PerServiceFormState>) => {
    setRawHexOverride(null);
    setFormMap((prev) => ({
      ...prev,
      [activeSvc.sid]: { ...prev[activeSvc.sid], ...patch },
    }));
  };

  const updateField = (key: string, val: string) => {
    setRawHexOverride(null);
    setFormMap((prev) => ({
      ...prev,
      [activeSvc.sid]: {
        ...prev[activeSvc.sid],
        values: { ...prev[activeSvc.sid].values, [key]: val },
      },
    }));
  };

  const buildEffectiveCfg = (forcePhysical = false): IsoTpConfig | null => {
    const physTxId = parseInt(txIdHex.trim().replace(/^0x/i, ""), 16);
    const funcTxId = parseInt(funcIdHex.trim().replace(/^0x/i, ""), 16);
    const rxId = parseInt(rxIdHex.trim().replace(/^0x/i, ""), 16);
    const padByte = parseInt(padHex.trim().replace(/^0x/i, ""), 16);
    if (
      Number.isNaN(physTxId) ||
      Number.isNaN(funcTxId) ||
      Number.isNaN(rxId) ||
      Number.isNaN(padByte)
    ) {
      setErrorMsg("请输入有效的十六进制 Req ID / Func ID / Resp ID / Padding");
      return null;
    }
    return {
      ...cfg,
      txId: !forcePhysical && useFunctional ? funcTxId : physTxId,
      rxId,
      padByte: padByte & 0xff,
      txDl: cfg.isFd ? Math.max(8, cfg.txDl) : 8,
    };
  };

  const handleToggleVirtualEcu = async () => {
    const eff = buildEffectiveCfg(true);
    if (!eff) return;
    try {
      const next = await canApi.udsSetVirtualEcu(eff, !virtualEcu);
      setVirtualEcu(next);
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handleToggleTesterPresent = async () => {
    const eff = buildEffectiveCfg(false);
    if (!eff) return;
    try {
      const st = await canApi.udsSetTesterPresent(eff, !tpStatus.active, tpIntervalMs);
      setTpStatus(st);
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const sendPayload = async (bytes: number[], title?: string) => {
    const eff = buildEffectiveCfg(false);
    if (!eff) return;
    if (virtualEcu) {
      // Configure virtual ECU with physical req_id (it also accepts functional 0x7DF automatically)
      const phys = buildEffectiveCfg(true);
      if (phys) await canApi.udsSetVirtualEcu(phys, true).catch(() => {});
    }
    setBusy(true);
    setErrorMsg(null);
    try {
      const res = await canApi.udsExchange(eff, bytes);
      setLogs((prev) =>
        [{ id: Date.now() + Math.random(), title, functional: useFunctional, res }, ...prev].slice(
          0,
          120,
        ),
      );
      // Capture 0x27 Seed response (any odd level)
      if (
        res.isPositive &&
        res.respData.length >= 3 &&
        res.respData[0] === 0x67 &&
        res.respData[1] % 2 === 1
      ) {
        setLastSeed({ level: res.respData[1], bytes: res.respData.slice(2) });
      }
      // Auto-increment 0x36 TransferData blockSequenceCounter after positive response
      if (autoIncBsc && res.isPositive && bytes[0] === 0x36 && bytes.length >= 2) {
        const nextBsc = ((bytes[1] + 1) & 0xff).toString(16).toUpperCase().padStart(2, "0");
        setFormMap((prev) => ({
          ...prev,
          [0x36]: {
            ...prev[0x36],
            values: { ...prev[0x36].values, bsc: nextBsc },
          },
        }));
      }
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleSendCurrent = async () => {
    if (rawHexOverride === null && builtPdu.error) {
      setErrorMsg(builtPdu.error);
      return;
    }
    const bytes = parseHexBytes(effectiveReqHex);
    if (!bytes || bytes.length === 0) {
      setErrorMsg("请输入有效的十六进制 UDS 请求载荷，如 22 F1 90");
      return;
    }
    const label =
      rawHexOverride === null ? `0x${activeSvc.sidHex} ${activeSvc.zhName}` : undefined;
    await sendPayload(bytes, label);
  };

  const handleAddCurrentToSequence = () => {
    const bytes = parseHexBytes(effectiveReqHex);
    if (!bytes || bytes.length === 0) {
      setErrorMsg("当前请求载荷为空或格式无效，无法加入序列");
      return;
    }
    setSeqRows((prev) => [
      ...prev,
      {
        name: `0x${activeSvc.sidHex} ${activeSvc.zhName}`,
        hex: fmtHex(bytes),
        delayAfterMs: 50,
      },
    ]);
    setShowSeq(true);
  };

  const handleAutoUnlock27 = async () => {
    if (!lastSeed || lastSeed.bytes.length === 0) {
      setErrorMsg("请先发送 0x27 奇数子功能（如 27 01）获取 Seed");
      return;
    }
    const mask = parseInt(secMaskHex.trim().replace(/^0x/i, ""), 16) >>> 0;
    try {
      const key = await canApi.udsComputeKey(lastSeed.bytes, secAlgo, mask);
      const sendKeySub = (lastSeed.level + 1) & 0x7f;
      const req = [0x27, sendKeySub, ...key];
      setSelectedSid(0x27);
      setFormMap((prev) => ({
        ...prev,
        [0x27]: {
          ...prev[0x27],
          subHex: sendKeySub.toString(16).toUpperCase().padStart(2, "0"),
          values: { ...prev[0x27].values, keyOrData: fmtHex(key) },
        },
      }));
      setRawHexOverride(null);
      await sendPayload(
        req,
        `0x27 Level 0x${sendKeySub.toString(16).toUpperCase().padStart(2, "0")} 自动算 Key 解锁`,
      );
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handleRunSequence = async () => {
    const eff = buildEffectiveCfg(false);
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
      const phys = buildEffectiveCfg(true);
      if (phys) await canApi.udsSetVirtualEcu(phys, true).catch(() => {});
    }
    setBusy(true);
    setErrorMsg(null);
    try {
      const results = await canApi.udsRunSequence(eff, steps);
      setLogs((prev) =>
        [
          ...results.reverse().map((sr, i) => ({
            id: Date.now() + i + Math.random(),
            title: `序列: ${sr.name}`,
            functional: useFunctional,
            res: sr.result,
          })),
          ...prev,
        ].slice(0, 140),
      );
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setBusy(false);
    }
  };

  const currentSubVal = (() => {
    const p = parseHexBytes(activeForm.subHex);
    return p && p.length === 1 ? p[0] & 0x7f : -1;
  })();

  const visibleFields = activeSvc.fields.filter(
    (f) => !f.showWhenSub || f.showWhenSub.includes(currentSubVal),
  );

  const renderField = (field: UdsFieldDef) => {
    const val = activeForm.values[field.key] ?? field.defaultValue;

    if (field.kind === "select") {
      return (
        <select
          value={val}
          onChange={(e) => updateField(field.key, e.target.value)}
          className="w-full rounded border border-slate-300 bg-white px-2 py-1 font-mono-code text-xs dark:border-slate-600 dark:bg-[#141923]"
        >
          {field.options?.map((opt) => (
            <option key={opt.value} value={opt.value}>
              {opt.label}
            </option>
          ))}
        </select>
      );
    }

    if (field.kind === "statusMask") {
      const parsed = parseHexBytes(val);
      const curMask = parsed && parsed.length === 1 ? parsed[0] : 0xff;
      const toggleBit = (bit: number) => {
        const next = curMask ^ bit;
        updateField(field.key, next.toString(16).toUpperCase().padStart(2, "0"));
      };
      return (
        <div className="space-y-1">
          <div className="flex items-center gap-1.5">
            <input
              value={val}
              onChange={(e) => updateField(field.key, e.target.value)}
              className="w-16 rounded border border-slate-300 bg-white px-2 py-0.5 font-mono-code text-xs uppercase dark:border-slate-600 dark:bg-[#141923]"
            />
            <button
              type="button"
              onClick={() => updateField(field.key, "FF")}
              className="rounded border border-slate-300 px-1.5 py-0.5 text-[0.7rem] hover:bg-slate-200 dark:border-slate-600 dark:hover:bg-slate-700"
            >
              全选 FF
            </button>
            <button
              type="button"
              onClick={() => updateField(field.key, "09")}
              className="rounded border border-slate-300 px-1.5 py-0.5 text-[0.7rem] hover:bg-slate-200 dark:border-slate-600 dark:hover:bg-slate-700"
              title="TestFailed (0x01) + ConfirmedDTC (0x08)"
            >
              当前+确认 09
            </button>
          </div>
          <div className="flex flex-wrap gap-1">
            {DTC_STATUS_BITS.map((b) => {
              const on = (curMask & b.mask) !== 0;
              return (
                <button
                  key={b.mask}
                  type="button"
                  onClick={() => toggleBit(b.mask)}
                  title={b.label}
                  className={`rounded border px-1.5 py-0.5 font-mono-code text-[0.6875rem] ${
                    on
                      ? "border-sky-500 bg-sky-500/20 font-semibold text-sky-800 dark:text-sky-200"
                      : "border-slate-300 bg-white text-slate-500 dark:border-slate-700 dark:bg-[#141923] dark:text-slate-400"
                  }`}
                >
                  {b.short}
                </button>
              );
            })}
          </div>
        </div>
      );
    }

    if (field.kind === "alfid") {
      const parsed = parseHexBytes(val);
      const byte = parsed && parsed.length === 1 ? parsed[0] : 0x44;
      const addrLen = Math.min(4, Math.max(1, byte & 0x0f));
      const sizeLen = Math.min(4, Math.max(1, (byte >> 4) & 0x0f));
      const setParts = (nextAddr: number, nextSize: number) => {
        const b = ((nextSize & 0x0f) << 4) | (nextAddr & 0x0f);
        updateField(field.key, b.toString(16).toUpperCase().padStart(2, "0"));
      };
      return (
        <div className="flex flex-wrap items-center gap-2">
          <input
            value={val}
            onChange={(e) => updateField(field.key, e.target.value)}
            className="w-14 rounded border border-slate-300 bg-white px-2 py-0.5 font-mono-code text-xs uppercase dark:border-slate-600 dark:bg-[#141923]"
          />
          <label className="flex items-center gap-1 text-[0.75rem] text-slate-600 dark:text-slate-300">
            地址字节:
            <select
              value={addrLen}
              onChange={(e) => setParts(Number(e.target.value), sizeLen)}
              className="rounded border border-slate-300 bg-white px-1 py-0.5 dark:border-slate-600 dark:bg-[#141923]"
            >
              {[1, 2, 3, 4].map((n) => (
                <option key={n} value={n}>
                  {n}B
                </option>
              ))}
            </select>
          </label>
          <label className="flex items-center gap-1 text-[0.75rem] text-slate-600 dark:text-slate-300">
            长度字节:
            <select
              value={sizeLen}
              onChange={(e) => setParts(addrLen, Number(e.target.value))}
              className="rounded border border-slate-300 bg-white px-1 py-0.5 dark:border-slate-600 dark:bg-[#141923]"
            >
              {[1, 2, 3, 4].map((n) => (
                <option key={n} value={n}>
                  {n}B
                </option>
              ))}
            </select>
          </label>
        </div>
      );
    }

    if (field.kind === "hexOrAscii") {
      const modeKey = `${field.key}__mode`;
      const mode = activeForm.values[modeKey] ?? "hex";
      return (
        <div className="flex items-center gap-1.5">
          <div className="inline-flex shrink-0 overflow-hidden rounded border border-slate-300 dark:border-slate-600">
            {(["hex", "ascii"] as const).map((m) => (
              <button
                key={m}
                type="button"
                onClick={() => updateField(modeKey, m)}
                className={`px-2 py-0.5 text-[0.7rem] font-medium uppercase ${
                  mode === m
                    ? "bg-sky-600 text-white"
                    : "bg-white text-slate-700 hover:bg-slate-100 dark:bg-[#141923] dark:text-slate-300"
                }`}
              >
                {m}
              </button>
            ))}
          </div>
          <input
            value={val}
            onChange={(e) => updateField(field.key, e.target.value)}
            placeholder={mode === "ascii" ? "直接输入 ASCII 文本，如 CANMON2026" : field.placeholder}
            className={`min-w-0 flex-1 rounded border border-slate-300 bg-white px-2 py-1 font-mono-code text-xs dark:border-slate-600 dark:bg-[#141923] ${
              mode === "hex" ? "uppercase" : ""
            }`}
          />
        </div>
      );
    }

    if (field.kind === "uint8") {
      const parsed = parseHexBytes(val);
      const cur = parsed && parsed.length === 1 ? parsed[0] : 1;
      const stepBsc = () => {
        const nxt = ((cur + 1) & 0xff).toString(16).toUpperCase().padStart(2, "0");
        updateField(field.key, nxt);
      };
      return (
        <div className="flex flex-wrap items-center gap-2">
          <input
            value={val}
            onChange={(e) => updateField(field.key, e.target.value)}
            className="w-16 rounded border border-slate-300 bg-white px-2 py-0.5 font-mono-code text-xs uppercase dark:border-slate-600 dark:bg-[#141923]"
          />
          <button
            type="button"
            onClick={stepBsc}
            className="rounded border border-slate-300 bg-white px-2 py-0.5 text-[0.72rem] hover:bg-slate-100 dark:border-slate-600 dark:bg-[#253044]"
          >
            +1 块号
          </button>
          <label className="flex cursor-pointer items-center gap-1 text-[0.72rem] text-slate-600 dark:text-slate-300">
            <input
              type="checkbox"
              checked={autoIncBsc}
              onChange={(e) => setAutoIncBsc(e.target.checked)}
            />
            发送成功后自动递增
          </label>
        </div>
      );
    }

    return (
      <div className="space-y-1">
        <div className="flex items-center gap-1.5">
          <input
            value={val}
            onChange={(e) => updateField(field.key, e.target.value)}
            placeholder={field.placeholder}
            className={`min-w-0 flex-1 rounded border border-slate-300 bg-white px-2 py-1 font-mono-code text-xs dark:border-slate-600 dark:bg-[#141923] ${
              field.kind === "hex" ? "uppercase" : ""
            }`}
          />
          {field.presets && (
            <select
              value=""
              onChange={(e) => {
                if (e.target.value) updateField(field.key, e.target.value);
              }}
              className="max-w-[180px] rounded border border-slate-300 bg-slate-50 px-1.5 py-1 text-[0.72rem] dark:border-slate-600 dark:bg-[#1c2331]"
              title="选择常用预设填入"
            >
              <option value="">常用预设...</option>
              {field.presets.map((p) => (
                <option key={p.value} value={p.value}>
                  {p.label}
                </option>
              ))}
            </select>
          )}
        </div>
      </div>
    );
  };

  return (
    <div className="flex h-full flex-col bg-white text-xs text-slate-900 dark:bg-[#141923] dark:text-slate-100">
      {/* Top Row: ISO-TP Transport Config + Functional Addressing + Virtual ECU + TesterPresent */}
      <div className="flex flex-wrap items-center gap-2 border-b border-slate-300 bg-slate-100 px-3 py-1.5 dark:border-slate-700 dark:bg-[#1b2230]">
        <div className="flex items-center gap-1.5 font-semibold text-slate-900 dark:text-white">
          <Stethoscope className="h-3.5 w-3.5 text-sky-600 dark:text-sky-400" />
          UDS
        </div>

        <div className="inline-flex overflow-hidden rounded border border-slate-300 dark:border-slate-600">
          <button
            type="button"
            onClick={() => setUdsMode("diag")}
            className={`inline-flex items-center gap-1 px-2 py-0.5 text-[0.75rem] font-medium ${
              udsMode === "diag"
                ? "bg-sky-600 text-white"
                : "bg-white text-slate-700 hover:bg-slate-100 dark:bg-[#141923] dark:text-slate-300"
            }`}
          >
            常规诊断 (27 服务)
          </button>
          <button
            type="button"
            onClick={() => setUdsMode("flasher")}
            className={`inline-flex items-center gap-1 px-2 py-0.5 text-[0.75rem] font-medium ${
              udsMode === "flasher"
                ? "bg-emerald-600 text-white"
                : "bg-white text-slate-700 hover:bg-slate-100 dark:bg-[#141923] dark:text-slate-300"
            }`}
          >
            <Download className="h-3 w-3" />
            ECU 刷写器 (34/36/37)
          </button>
        </div>

        <select
          value={cfg.channel}
          onChange={(e) => setCfg({ ...cfg, channel: Number(e.target.value) })}
          className="rounded border border-slate-300 bg-white px-1.5 py-0.5 text-xs dark:border-slate-600 dark:bg-[#141923]"
        >
          {Array.from({ length: Math.max(2, status?.channelCount ?? 2) }, (_, ch) => (
            <option key={ch} value={ch}>
              CAN{ch}
            </option>
          ))}
        </select>

        <label className="flex items-center gap-1 font-mono-code">
          <span className="font-sans text-[0.75rem] text-slate-600 dark:text-slate-300">物理:0x</span>
          <input
            value={txIdHex}
            onChange={(e) => setTxIdHex(e.target.value)}
            className={`w-16 rounded border px-1.5 py-0.5 uppercase ${
              !useFunctional
                ? "border-sky-500 bg-white dark:bg-[#141923]"
                : "border-slate-300 bg-slate-50 opacity-65 dark:border-slate-600 dark:bg-[#141923]"
            }`}
          />
        </label>

        <label
          className="flex cursor-pointer items-center gap-1 font-mono-code"
          title="勾选后使用功能寻址 ID（如 0x7DF）发送请求"
        >
          <input
            type="checkbox"
            checked={useFunctional}
            onChange={(e) => setUseFunctional(e.target.checked)}
            className="accent-amber-500"
          />
          <span className="font-sans text-[0.75rem] text-slate-600 dark:text-slate-300">功能:0x</span>
          <input
            value={funcIdHex}
            onChange={(e) => setFuncIdHex(e.target.value)}
            className={`w-16 rounded border px-1.5 py-0.5 uppercase ${
              useFunctional
                ? "border-amber-500 bg-white dark:bg-[#141923]"
                : "border-slate-300 bg-slate-50 opacity-65 dark:border-slate-600 dark:bg-[#141923]"
            }`}
          />
        </label>

        <label className="flex items-center gap-1 font-mono-code">
          <span className="font-sans text-[0.75rem] text-slate-600 dark:text-slate-300">响应:0x</span>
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

        <button
          type="button"
          onClick={() => setShowTiming((v) => !v)}
          className={`inline-flex items-center gap-1 rounded px-2 py-0.5 text-[0.75rem] ${
            showTiming
              ? "bg-sky-600 text-white"
              : "border border-slate-300 bg-white text-slate-700 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-200"
          }`}
          title="配置 ISO-TP 流控 BS / STmin 与 P2 / P2* / N_Cr 超时参数"
        >
          <SlidersHorizontal className="h-3 w-3" />
          时序
        </button>

        <div className="ml-auto flex flex-wrap items-center gap-1.5">
          <button
            type="button"
            onClick={handleToggleVirtualEcu}
            className={`inline-flex items-center gap-1 rounded px-2 py-0.5 text-[0.75rem] font-medium ${
              virtualEcu
                ? "bg-teal-600 text-white"
                : "border border-slate-300 bg-white text-slate-800 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100"
            }`}
            title="开启内置模拟 ECU（完整响应全部 27 项 ISO 14229 服务），无需实车即可体验"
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

          <button
            type="button"
            onClick={() => setShowSeq((v) => !v)}
            className={`inline-flex items-center gap-1 rounded px-2 py-0.5 text-[0.75rem] font-medium ${
              showSeq
                ? "bg-indigo-600 text-white"
                : "border border-slate-300 bg-white text-slate-800 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100"
            }`}
          >
            <ListChecks className="h-3 w-3" />
            诊断序列 ({seqRows.length})
          </button>
        </div>
      </div>

      {/* Collapsible ISO-TP Timing Parameters Row */}
      {showTiming && (
        <div className="flex flex-wrap items-center gap-3 border-b border-slate-300 bg-sky-500/10 px-3 py-1.5 text-[0.75rem] dark:border-slate-700">
          <label className="flex items-center gap-1">
            <span>填充帧:</span>
            <input
              type="checkbox"
              checked={cfg.padEnabled}
              onChange={(e) => setCfg({ ...cfg, padEnabled: e.target.checked })}
            />
          </label>
          <label className="flex items-center gap-1 font-mono-code">
            <span className="font-sans">FC BS:</span>
            <input
              type="number"
              min={0}
              max={255}
              value={cfg.blockSize}
              onChange={(e) => setCfg({ ...cfg, blockSize: Number(e.target.value) || 0 })}
              className="w-14 rounded border border-slate-300 bg-white px-1 py-0.5 dark:border-slate-600 dark:bg-[#141923]"
            />
          </label>
          <label className="flex items-center gap-1 font-mono-code">
            <span className="font-sans">FC STmin:</span>
            <input
              type="number"
              min={0}
              max={255}
              value={cfg.stMin}
              onChange={(e) => setCfg({ ...cfg, stMin: Number(e.target.value) || 0 })}
              className="w-14 rounded border border-slate-300 bg-white px-1 py-0.5 dark:border-slate-600 dark:bg-[#141923]"
            />
          </label>
          <label className="flex items-center gap-1 font-mono-code">
            <span className="font-sans">P2 (ms):</span>
            <input
              type="number"
              min={50}
              max={10000}
              value={cfg.p2Ms}
              onChange={(e) => setCfg({ ...cfg, p2Ms: Number(e.target.value) || 500 })}
              className="w-16 rounded border border-slate-300 bg-white px-1 py-0.5 dark:border-slate-600 dark:bg-[#141923]"
            />
          </label>
          <label className="flex items-center gap-1 font-mono-code">
            <span className="font-sans">P2* (ms):</span>
            <input
              type="number"
              min={500}
              max={30000}
              value={cfg.p2StarMs}
              onChange={(e) => setCfg({ ...cfg, p2StarMs: Number(e.target.value) || 5000 })}
              className="w-16 rounded border border-slate-300 bg-white px-1 py-0.5 dark:border-slate-600 dark:bg-[#141923]"
            />
          </label>
          <label className="flex items-center gap-1 font-mono-code">
            <span className="font-sans">N_Cr (ms):</span>
            <input
              type="number"
              min={100}
              max={10000}
              value={cfg.nCrMs}
              onChange={(e) => setCfg({ ...cfg, nCrMs: Number(e.target.value) || 1000 })}
              className="w-16 rounded border border-slate-300 bg-white px-1 py-0.5 dark:border-slate-600 dark:bg-[#141923]"
            />
          </label>
        </div>
      )}

      {/* Main Area: Switch between ECU Flasher (34/36/37) and Regular 27-Service Diagnostics */}
      {udsMode === "flasher" ? (
        <UdsFlasherView
          isoCfg={{
            ...cfg,
            txId: Number.isNaN(parseInt(txIdHex.trim().replace(/^0x/i, ""), 16))
              ? 0x7e0
              : parseInt(txIdHex.trim().replace(/^0x/i, ""), 16),
            rxId: Number.isNaN(parseInt(rxIdHex.trim().replace(/^0x/i, ""), 16))
              ? 0x7e8
              : parseInt(rxIdHex.trim().replace(/^0x/i, ""), 16),
            padByte: Number.isNaN(parseInt(padHex.trim().replace(/^0x/i, ""), 16))
              ? 0x55
              : parseInt(padHex.trim().replace(/^0x/i, ""), 16) & 0xff,
            txDl: cfg.isFd ? Math.max(8, cfg.txDl) : 8,
          }}
          funcTxId={
            Number.isNaN(parseInt(funcIdHex.trim().replace(/^0x/i, ""), 16))
              ? 0x7df
              : parseInt(funcIdHex.trim().replace(/^0x/i, ""), 16)
          }
          virtualEcu={virtualEcu}
          onEnableVirtualEcu={async () => {
            const phys = buildEffectiveCfg(true);
            if (!phys) return;
            const next = await canApi.udsSetVirtualEcu(phys, true);
            setVirtualEcu(next);
          }}
          onError={setErrorMsg}
        />
      ) : (
      <div className="flex min-h-0 flex-1 overflow-hidden">
        {/* Left Sidebar: All 27 ISO 14229-1 Services grouped by 6 Functional Units */}
        <aside className="flex w-64 shrink-0 flex-col border-r border-slate-300 bg-slate-50 dark:border-slate-700 dark:bg-[#171d29]">
          <div className="border-b border-slate-200 p-2 dark:border-slate-700">
            <div className="relative flex items-center">
              <Search className="pointer-events-none absolute left-2 h-3.5 w-3.5 text-slate-400" />
              <input
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                placeholder="筛选 27 项服务 (如 2E/DTC/刷写)"
                className="w-full rounded border border-slate-300 bg-white py-1 pl-7 pr-6 text-[0.75rem] outline-none focus:border-sky-500 dark:border-slate-600 dark:bg-[#141923]"
              />
              {searchQuery && (
                <button
                  type="button"
                  onClick={() => setSearchQuery("")}
                  className="absolute right-1.5 text-slate-400 hover:text-slate-700 dark:hover:text-slate-200"
                >
                  <X className="h-3 w-3" />
                </button>
              )}
            </div>
          </div>

          <div className="min-h-0 flex-1 overflow-y-auto p-1.5">
            {filteredServicesByGroup.map(({ group, services }) => (
              <div key={group.id} className="mb-2">
                <div className="px-1.5 py-1 text-[0.6875rem] font-bold uppercase tracking-wide text-slate-500 dark:text-slate-400">
                  {group.label} ({services.length})
                </div>
                <div className="space-y-0.5">
                  {services.map((svc) => {
                    const active = svc.sid === activeSvc.sid;
                    return (
                      <button
                        key={svc.sid}
                        type="button"
                        onClick={() => {
                          setSelectedSid(svc.sid);
                          setRawHexOverride(null);
                        }}
                        title={`${svc.enName} — ${svc.desc}`}
                        className={`flex w-full items-center gap-1.5 rounded px-2 py-1 text-left transition ${
                          active
                            ? "bg-sky-600 font-semibold text-white shadow-xs"
                            : "text-slate-800 hover:bg-slate-200/80 dark:text-slate-200 dark:hover:bg-[#232c3d]"
                        }`}
                      >
                        <span
                          className={`shrink-0 rounded px-1 py-0 font-mono-code text-[0.6875rem] font-bold ${
                            active
                              ? "bg-white/20 text-white"
                              : "bg-slate-200 text-sky-700 dark:bg-[#141923] dark:text-sky-300"
                          }`}
                        >
                          0x{svc.sidHex}
                        </span>
                        <span className="truncate text-[0.75rem]">{svc.zhName}</span>
                      </button>
                    );
                  })}
                </div>
              </div>
            ))}
          </div>
        </aside>

        {/* Right Main Area: Structured Parameter Builder + Sequence Drawer + Console Log */}
        <div className="flex min-w-0 flex-1 flex-col overflow-hidden">
          {/* Structured Parameter Form for Selected Service */}
          <div className="shrink-0 border-b border-slate-300 bg-slate-50/70 p-3 dark:border-slate-700 dark:bg-[#171d29]">
            <div className="mb-2 flex flex-wrap items-center gap-2">
              <span className="rounded bg-sky-600 px-1.5 py-0.5 font-mono-code text-[0.75rem] font-bold text-white">
                0x{activeSvc.sidHex}
              </span>
              <span className="font-bold text-slate-900 dark:text-white">
                {activeSvc.zhName}
              </span>
              <span className="font-mono-code text-[0.72rem] text-slate-500 dark:text-slate-400">
                {activeSvc.enName}
              </span>
              {activeSvc.recommendFunctional && (
                <button
                  type="button"
                  onClick={() => setUseFunctional((v) => !v)}
                  className={`rounded border px-1.5 py-0 text-[0.6875rem] ${
                    useFunctional
                      ? "border-amber-500 bg-amber-500/20 text-amber-800 dark:text-amber-200"
                      : "border-slate-300 text-slate-600 hover:border-amber-500 dark:border-slate-600 dark:text-slate-300"
                  }`}
                  title="点击切换是否以功能寻址 (0x7DF) 广播发送"
                >
                  {useFunctional ? "当前: 功能寻址" : "支持功能寻址"}
                </button>
              )}
              <span className="ml-auto text-[0.72rem] text-slate-600 dark:text-slate-300">
                {activeSvc.desc}
              </span>
            </div>

            {/* Sub-function + Suppress Positive Response Row */}
            {(activeSvc.subFunctions || activeSvc.supportsSuppress) && (
              <div className="mb-2 flex flex-wrap items-center gap-2">
                {activeSvc.subFunctions && (
                  <div className="flex min-w-[260px] flex-1 items-center gap-1.5">
                    <span className="shrink-0 text-[0.75rem] font-medium text-slate-700 dark:text-slate-200">
                      {activeSvc.subFunctionLabel ?? "子功能"}:
                    </span>
                    <select
                      value={
                        activeSvc.subFunctions.some((s) => s.value === activeForm.subHex)
                          ? activeForm.subHex
                          : "__custom__"
                      }
                      onChange={(e) => {
                        if (e.target.value !== "__custom__") {
                          updateForm({ subHex: e.target.value });
                        }
                      }}
                      className="min-w-0 flex-1 rounded border border-slate-300 bg-white px-2 py-1 font-mono-code text-xs dark:border-slate-600 dark:bg-[#141923]"
                    >
                      {activeSvc.subFunctions.map((sf) => (
                        <option key={sf.value} value={sf.value}>
                          {sf.label}
                        </option>
                      ))}
                      {!activeSvc.subFunctions.some((s) => s.value === activeForm.subHex) && (
                        <option value="__custom__">自定义子功能 (0x{activeForm.subHex})</option>
                      )}
                    </select>
                    <input
                      value={activeForm.subHex}
                      onChange={(e) => updateForm({ subHex: e.target.value.toUpperCase() })}
                      className="w-12 rounded border border-slate-300 bg-white px-1.5 py-1 text-center font-mono-code text-xs uppercase dark:border-slate-600 dark:bg-[#141923]"
                      title="可直接输入任意自定义子功能字节 (Hex)"
                    />
                  </div>
                )}

                {activeSvc.supportsSuppress && (
                  <label className="flex cursor-pointer items-center gap-1.5 rounded border border-slate-300 bg-white px-2 py-1 text-[0.75rem] dark:border-slate-600 dark:bg-[#141923]">
                    <input
                      type="checkbox"
                      checked={activeForm.suppressPos}
                      onChange={(e) => updateForm({ suppressPos: e.target.checked })}
                      className="accent-sky-600"
                    />
                    抑制正响应 (bit7=0x80)
                  </label>
                )}
              </div>
            )}

            {/* Dynamic Service-Specific Fields */}
            {visibleFields.length > 0 && (
              <div className="mb-2 grid grid-cols-1 gap-2 md:grid-cols-2">
                {visibleFields.map((field) => (
                  <div
                    key={field.key}
                    className={
                      visibleFields.length === 1 ||
                      field.kind === "statusMask" ||
                      field.kind === "hexOrAscii"
                        ? "md:col-span-2"
                        : ""
                    }
                  >
                    <div className="mb-0.5 flex items-center justify-between text-[0.72rem] text-slate-600 dark:text-slate-300">
                      <span className="font-medium">{field.label}</span>
                      {field.hint && (
                        <span className="text-[0.6875rem] text-slate-500 dark:text-slate-400">
                          {field.hint}
                        </span>
                      )}
                    </div>
                    {renderField(field)}
                  </div>
                ))}
              </div>
            )}

            {/* Specialized 0x27 Seed-Key Auto Calculator */}
            {activeSvc.sid === 0x27 && (
              <div className="mb-2 flex flex-wrap items-center gap-2 rounded border border-amber-500/40 bg-amber-500/10 px-2.5 py-1.5">
                <KeyRound className="h-3.5 w-3.5 shrink-0 text-amber-600 dark:text-amber-400" />
                <span className="font-medium text-amber-900 dark:text-amber-200">
                  自动算 Key:
                </span>
                <select
                  value={secAlgo}
                  onChange={(e) => setSecAlgo(e.target.value as SecurityAlgo)}
                  className="rounded border border-slate-300 bg-white px-1.5 py-0.5 text-[0.75rem] dark:border-slate-600 dark:bg-[#141923]"
                >
                  <option value="xorMask">XOR Mask</option>
                  <option value="addMask">ADD Mask</option>
                  <option value="bitNotXor">~Seed ^ Mask</option>
                  <option value="swapXor">Swap ^ Mask</option>
                </select>
                <label className="flex items-center gap-1 font-mono-code text-[0.75rem]">
                  <span className="font-sans text-slate-600 dark:text-slate-300">Mask:0x</span>
                  <input
                    value={secMaskHex}
                    onChange={(e) => setSecMaskHex(e.target.value)}
                    className="w-20 rounded border border-slate-300 bg-white px-1.5 py-0.5 uppercase dark:border-slate-600 dark:bg-[#141923]"
                  />
                </label>
                <span className="font-mono-code text-[0.72rem] text-slate-600 dark:text-slate-300">
                  {lastSeed
                    ? `最近 Seed (Lv 0x${lastSeed.level.toString(16).toUpperCase().padStart(2, "0")}): ${fmtHex(lastSeed.bytes)}`
                    : "先发 27 01/03 获取 Seed"}
                </span>
                <button
                  type="button"
                  disabled={busy || !lastSeed}
                  onClick={handleAutoUnlock27}
                  className="ml-auto inline-flex items-center gap-1 rounded bg-amber-600 px-2.5 py-0.5 text-[0.75rem] font-semibold text-white hover:bg-amber-500 disabled:opacity-40"
                >
                  <ShieldCheck className="h-3 w-3" />
                  一键算 Key 解锁
                </button>
              </div>
            )}

            {/* Synchronized Raw Hex PDU Bar + Send / Add-to-Sequence */}
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="text-[0.72rem] font-semibold text-slate-600 dark:text-slate-300">
                请求 PDU:
              </span>
              <input
                value={effectiveReqHex}
                onChange={(e) => setRawHexOverride(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") handleSendCurrent();
                }}
                placeholder="十六进制 UDS 载荷，支持直接手改任意自定义服务"
                className="min-w-[200px] flex-1 rounded border border-slate-300 bg-white px-2.5 py-1 font-mono-code text-xs uppercase outline-none focus:border-sky-500 dark:border-slate-600 dark:bg-[#141923]"
              />
              {rawHexOverride !== null && (
                <button
                  type="button"
                  onClick={() => setRawHexOverride(null)}
                  className="rounded border border-slate-300 px-1.5 py-1 text-[0.7rem] text-slate-600 hover:bg-slate-200 dark:border-slate-600 dark:text-slate-300"
                  title="恢复与上方表单自动联动"
                >
                  同步表单
                </button>
              )}
              <button
                type="button"
                disabled={busy}
                onClick={handleSendCurrent}
                className="inline-flex items-center gap-1 rounded bg-sky-600 px-3 py-1 font-semibold text-white hover:bg-sky-500 disabled:opacity-40"
              >
                <Send className="h-3 w-3" />
                发送请求
              </button>
              <button
                type="button"
                onClick={handleAddCurrentToSequence}
                className="inline-flex items-center gap-1 rounded border border-indigo-500/50 bg-indigo-500/10 px-2 py-1 text-[0.75rem] font-medium text-indigo-700 hover:bg-indigo-500/20 dark:text-indigo-300"
                title="将当前构造的请求加入多步诊断序列"
              >
                <Plus className="h-3 w-3" />
                加入序列
              </button>
              <button
                type="button"
                onClick={() => setLogs([])}
                className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2 py-1 text-[0.75rem] hover:bg-rose-50 hover:text-rose-700 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100"
              >
                <Trash2 className="h-3 w-3" />
                清记录
              </button>
            </div>
            {rawHexOverride === null && builtPdu.error && (
              <div className="mt-1 text-[0.72rem] text-rose-600 dark:text-rose-400">
                参数提示：{builtPdu.error}
              </div>
            )}
          </div>

          {/* Optional Sequence Runner Drawer */}
          {showSeq && (
            <div className="shrink-0 border-b border-slate-300 bg-indigo-500/10 px-3 py-2 dark:border-slate-700">
              <div className="mb-1.5 flex items-center justify-between">
                <span className="font-semibold text-indigo-800 dark:text-indigo-200">
                  多步诊断序列脚本（遇负响应自动中止）
                </span>
                <div className="flex items-center gap-1.5">
                  <button
                    type="button"
                    onClick={() =>
                      setSeqRows((prev) => [
                        ...prev,
                        { name: `步骤 #${prev.length + 1}`, hex: "3E 00", delayAfterMs: 50 },
                      ])
                    }
                    className="inline-flex items-center gap-1 rounded border border-indigo-400/60 bg-white px-2 py-0.5 text-[0.72rem] text-indigo-700 hover:bg-indigo-50 dark:bg-[#141923] dark:text-indigo-300"
                  >
                    <Plus className="h-3 w-3" />
                    添加空步
                  </button>
                  <button
                    type="button"
                    disabled={busy || seqRows.length === 0}
                    onClick={handleRunSequence}
                    className="inline-flex items-center gap-1 rounded bg-indigo-600 px-2.5 py-1 text-[0.75rem] font-semibold text-white hover:bg-indigo-500 disabled:opacity-40"
                  >
                    <Play className="h-3 w-3 fill-current" />
                    执行全部 ({seqRows.length} 步)
                  </button>
                </div>
              </div>
              <div className="grid max-h-36 grid-cols-1 gap-1 overflow-y-auto md:grid-cols-2">
                {seqRows.map((row, idx) => (
                  <div
                    key={idx}
                    className="flex items-center gap-1 rounded border border-slate-300 bg-white px-2 py-1 dark:border-slate-600 dark:bg-[#141923]"
                  >
                    <span className="font-mono-code text-[0.6875rem] text-slate-500">
                      #{idx + 1}
                    </span>
                    <input
                      value={row.name}
                      onChange={(e) =>
                        setSeqRows((prev) =>
                          prev.map((x, i) => (i === idx ? { ...x, name: e.target.value } : x)),
                        )
                      }
                      className="w-28 rounded border border-slate-300 bg-transparent px-1 py-0.5 text-[0.72rem] dark:border-slate-600"
                    />
                    <input
                      value={row.hex}
                      onChange={(e) =>
                        setSeqRows((prev) =>
                          prev.map((x, i) => (i === idx ? { ...x, hex: e.target.value } : x)),
                        )
                      }
                      className="min-w-0 flex-1 rounded border border-slate-300 bg-transparent px-1.5 py-0.5 font-mono-code text-[0.72rem] uppercase dark:border-slate-600"
                    />
                    <input
                      type="number"
                      min={0}
                      value={row.delayAfterMs}
                      onChange={(e) =>
                        setSeqRows((prev) =>
                          prev.map((x, i) =>
                            i === idx ? { ...x, delayAfterMs: Number(e.target.value) || 0 } : x,
                          ),
                        )
                      }
                      className="w-12 rounded border border-slate-300 bg-transparent px-1 py-0.5 font-mono-code text-[0.72rem] dark:border-slate-600"
                      title="步骤后延时 ms"
                    />
                    <button
                      type="button"
                      onClick={() => setSeqRows((prev) => prev.filter((_, i) => i !== idx))}
                      className="p-0.5 text-slate-400 hover:text-rose-600"
                      title="删除此步骤"
                    >
                      <X className="h-3 w-3" />
                    </button>
                  </div>
                ))}
              </div>
            </div>
          )}

          {/* Diagnostic Console Results */}
          <div className="min-h-0 flex-1 overflow-auto p-3">
            {logs.length === 0 ? (
              <div className="flex h-full flex-col items-center justify-center gap-2 text-center text-slate-600 dark:text-slate-300">
                <Stethoscope className="h-9 w-9 text-slate-400" />
                <div className="font-semibold">已就绪 · ISO 14229-1 全部 27 项 UDS 服务</div>
                <div className="max-w-lg text-[0.75rem]">
                  从左侧服务树任选服务（涵盖诊断管理 <code>0x10-0x87</code>、数据/内存读写 <code>0x22-0x3D</code>、全 28 项 <code>0x19</code> DTC 查询、IO 控制 <code>0x2F</code>、例行控制 <code>0x31</code> 及刷写/文件传输 <code>0x34-0x38</code>）。无实车时点击右上角 <strong>模拟 ECU: OFF → ON</strong> 即可逐项测试！
                </div>
              </div>
            ) : (
              <div className="space-y-2">
                {logs.map(({ id, title, functional, res }) => (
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
                        {res.error
                          ? "ERROR"
                          : res.isPositive
                            ? "POSITIVE"
                            : `NRC 0x${res.nrc?.toString(16).toUpperCase().padStart(2, "0")}`}
                      </span>
                      <span className="rounded border border-slate-400/40 px-1 py-0 font-mono-code text-[0.65rem] text-slate-600 dark:text-slate-300">
                        {functional ? "FUNC" : "PHY"}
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
                                (0x{d.rawHex}, Byte=0x
                                {d.statusByte.toString(16).toUpperCase().padStart(2, "0")})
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
      </div>
      )}
    </div>
  );
}
