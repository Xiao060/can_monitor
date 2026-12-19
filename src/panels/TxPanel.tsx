import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { Download, Plus, Repeat, Send, Shuffle, Trash2, Upload, Zap } from "lucide-react";
import { canApi, isTauriRuntime } from "../api/canApi";
import { useWorkbench } from "../context/WorkbenchContext";
import {
  CANFD_VALID_LENS,
  type DataRule,
  type PeriodicTxTask,
  type TriggerRule,
} from "../types/can";

function parseHexBytes(input: string, expectedLen: number): number[] {
  const cleaned = input.replace(/[^0-9a-fA-F]/g, "");
  const out: number[] = [];
  for (let i = 0; i < cleaned.length && out.length < expectedLen; i += 2) {
    const byteStr = cleaned.slice(i, i + 2).padEnd(2, "0");
    out.push(Number.parseInt(byteStr, 16) & 0xff);
  }
  while (out.length < expectedLen) {
    out.push(0);
  }
  return out;
}

function parseHexPrefix(input: string): number[] {
  const cleaned = input.replace(/[^0-9a-fA-F]/g, "");
  const out: number[] = [];
  for (let i = 0; i + 1 < cleaned.length; i += 2) {
    out.push(Number.parseInt(cleaned.slice(i, i + 2), 16) & 0xff);
  }
  return out;
}

function bytesToHex(bytes: number[]): string {
  return bytes.map((b) => b.toString(16).toUpperCase().padStart(2, "0")).join(" ");
}

function formatRuleLabel(rule?: DataRule): string {
  if (!rule || rule.kind === "static") return "固定";
  if (rule.kind === "incrementByte") return `Byte[${rule.byteIndex}] 递增`;
  if (rule.kind === "incrementU32Be") return `U32[${rule.offset}..${rule.offset + 3}] 递增`;
  return "随机载荷";
}

export function TxPanel() {
  const {
    status,
    periodicTasks,
    updatePeriodicTasks,
    triggerRules,
    updateTriggerRules,
    refreshTriggerRules,
    setErrorMsg,
  } = useWorkbench();

  const [tab, setTab] = useState<"quick" | "periodic" | "trigger">("quick");
  const [channel, setChannel] = useState<number>(0);
  const [idHex, setIdHex] = useState<string>("123");
  const [isExtended, setIsExtended] = useState(false);
  const [isRemote, setIsRemote] = useState(false);
  const [isFd, setIsFd] = useState(true);
  const [isBrs, setIsBrs] = useState(true);
  const [singleShot, setSingleShot] = useState(false);
  const [len, setLen] = useState<number>(8);
  const [hexData, setHexData] = useState<string>("11 22 33 44 55 66 77 88");
  const [count, setCount] = useState<number>(1);
  const [intervalMs, setIntervalMs] = useState<number>(0);
  const [periodMs, setPeriodMs] = useState<number>(100);
  const [ruleKind, setRuleKind] = useState<DataRule["kind"]>("static");
  const [ruleOffset, setRuleOffset] = useState<number>(0);
  const [sending, setSending] = useState(false);

  // Trigger creation form
  const [trigRxCh, setTrigRxCh] = useState<number>(1);
  const [trigRxId, setTrigRxId] = useState<string>("123");
  const [trigRxMask, setTrigRxMask] = useState<string>("7FF");
  const [trigRxPrefix, setTrigRxPrefix] = useState<string>("");
  const [trigReplyCh, setTrigReplyCh] = useState<number>(1);
  const [trigReplyId, setTrigReplyId] = useState<string>("456");
  const [trigReplyData, setTrigReplyData] = useState<string>("CA FE BA BE 00 01 02 03");
  const [trigDelayMs, setTrigDelayMs] = useState<number>(0);

  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const running = status?.running ?? false;

  // Apply prefilled frame from TracePanel right-click ("发送到报文发送中心")
  const applyPrefill = useCallback(
    (p: {
      channel: number;
      id: number;
      isExtended: boolean;
      isRemote: boolean;
      isFd: boolean;
      isBrs: boolean;
      data: number[];
    }) => {
      setTab("quick");
      setChannel(Math.max(0, Math.min(3, p.channel)));
      setIsExtended(p.isExtended);
      setIdHex(
        p.isExtended
          ? p.id.toString(16).toUpperCase().padStart(8, "0")
          : p.id.toString(16).toUpperCase().padStart(3, "0")
      );
      setIsRemote(p.isRemote);
      const rawLen = Math.min(64, p.data.length);
      const validLen =
        CANFD_VALID_LENS.find((v) => v >= rawLen) ?? 64;
      setLen(validLen);
      const fd = p.isFd || validLen > 8;
      setIsFd(fd);
      setIsBrs(fd && p.isBrs);
      const padded = p.data.slice(0, validLen);
      while (padded.length < validLen) padded.push(0);
      setHexData(bytesToHex(padded));
    },
    []
  );

  useEffect(() => {
    try {
      const pending = sessionStorage.getItem("can-monitor-pending-tx");
      if (pending) {
        sessionStorage.removeItem("can-monitor-pending-tx");
        applyPrefill(JSON.parse(pending));
      }
    } catch {
      // Ignore malformed storage
    }

    const onLocal = (ev: Event) => {
      const detail = (ev as CustomEvent).detail;
      if (detail) applyPrefill(detail);
    };
    window.addEventListener("can-monitor:prefill-tx", onLocal);

    let unlisten: (() => void) | null = null;
    if (isTauriRuntime()) {
      listen<Parameters<typeof applyPrefill>[0]>("can-monitor:prefill-tx", (ev) => {
        if (ev.payload) applyPrefill(ev.payload);
      }).then((fn) => {
        unlisten = fn;
      });
    }
    return () => {
      window.removeEventListener("can-monitor:prefill-tx", onLocal);
      unlisten?.();
    };
  }, [applyPrefill]);

  // Poll trigger hit counts smoothly when trigger tab is visible
  useEffect(() => {
    if (tab !== "trigger" || !running) return;
    const t = window.setInterval(() => refreshTriggerRules(), 500);
    return () => window.clearInterval(t);
  }, [tab, running, refreshTriggerRules]);

  const buildDataRule = (): DataRule => {
    if (ruleKind === "incrementByte") return { kind: "incrementByte", byteIndex: ruleOffset };
    if (ruleKind === "incrementU32Be") return { kind: "incrementU32Be", offset: ruleOffset };
    if (ruleKind === "random") return { kind: "random" };
    return { kind: "static" };
  };

  const parseId = (raw: string, ext: boolean): number | null => {
    const cleaned = raw.trim().replace(/^0x/i, "");
    const val = Number.parseInt(cleaned, 16);
    if (!Number.isFinite(val) || val < 0) return null;
    const max = ext ? 0x1fff_ffff : 0x7ff;
    return val <= max ? val : null;
  };

  const applyLen = (newLen: number) => {
    setLen(newLen);
    if (newLen > 8) setIsFd(true);
    setHexData(bytesToHex(parseHexBytes(hexData, newLen)));
  };

  const fillPattern = (mode: "55" | "inc" | "rand" | "zero") => {
    const arr = Array.from({ length: len }, (_, i) => {
      if (mode === "55") return 0x55;
      if (mode === "inc") return i & 0xff;
      if (mode === "rand") return Math.floor(Math.random() * 256);
      return 0;
    });
    setHexData(bytesToHex(arr));
  };

  const handleSend = async () => {
    const id = parseId(idHex, isExtended);
    if (id === null) {
      setErrorMsg(isExtended ? "扩展帧 ID 范围 0x0 ~ 0x1FFFFFFF" : "标准帧 ID 范围 0x0 ~ 0x7FF");
      return;
    }
    setSending(true);
    setErrorMsg(null);
    try {
      const data = isRemote ? [] : parseHexBytes(hexData, len);
      await canApi.sendFrame({
        channel,
        id,
        isExtended,
        isRemote,
        isFd: isFd || len > 8,
        isBrs: (isFd || len > 8) && isBrs,
        singleShot,
        data,
        count: Math.max(1, count),
        intervalMs: Math.max(0, intervalMs),
        dataRule: buildDataRule(),
      });
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setSending(false);
    }
  };

  const addToPeriodic = async () => {
    const id = parseId(idHex, isExtended);
    if (id === null) {
      setErrorMsg("请先输入合法的十六进制帧 ID");
      return;
    }
    const data = isRemote ? [] : parseHexBytes(hexData, len);
    const task: PeriodicTxTask = {
      taskId: `${Date.now()}-${Math.random().toString(16).slice(2, 6)}`,
      name: `Msg_0x${id.toString(16).toUpperCase()}`,
      enabled: true,
      periodMs: Math.max(1, periodMs),
      channel,
      id,
      isExtended,
      isRemote,
      isFd: isFd || len > 8,
      isBrs: (isFd || len > 8) && isBrs,
      singleShot,
      data,
      dataRule: buildDataRule(),
    };
    await updatePeriodicTasks([...periodicTasks, task]);
    setTab("periodic");
  };

  const addTriggerRule = async () => {
    const rxId = parseId(trigRxId, true);
    const rxMask = parseId(trigRxMask, true);
    const replyId = parseId(trigReplyId, true);
    if (rxId === null || rxMask === null || replyId === null) {
      setErrorMsg("触发/应答 ID 或掩码格式不正确");
      return;
    }
    const replyData = parseHexPrefix(trigReplyData);
    const validLen =
      CANFD_VALID_LENS.find((n) => n >= replyData.length) ?? 64;
    while (replyData.length < validLen) replyData.push(0);

    const rule: TriggerRule = {
      ruleId: `tr-${Date.now()}-${Math.random().toString(16).slice(2, 5)}`,
      name: `0x${rxId.toString(16).toUpperCase()} -> 0x${replyId.toString(16).toUpperCase()}`,
      enabled: true,
      rxChannel: trigRxCh,
      rxId,
      rxIdMask: rxMask,
      rxDataPrefix: parseHexPrefix(trigRxPrefix),
      replyChannel: trigReplyCh,
      replyId,
      replyIsExtended: replyId > 0x7ff,
      replyIsFd: true,
      replyIsBrs: true,
      replyData,
      delayMs: Math.max(0, trigDelayMs),
      hitCount: 0,
    };
    await updateTriggerRules([...triggerRules, rule]);
  };

  const handleExportJson = async () => {
    const payload = JSON.stringify(
      { version: 1, periodicTasks, triggerRules },
      null,
      2
    );
    if (isTauriRuntime()) {
      try {
        await canApi.saveJsonDialog("can_monitor_tx_profile.json", payload);
      } catch (e) {
        setErrorMsg(`导出方案失败: ${String(e)}`);
      }
      return;
    }
    const blob = new Blob([payload], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = "can_monitor_tx_profile.json";
    a.click();
    URL.revokeObjectURL(url);
  };

  const applyImportedJson = async (text: string) => {
    const parsed = JSON.parse(text);
    if (Array.isArray(parsed.periodicTasks)) {
      await updatePeriodicTasks(parsed.periodicTasks);
    }
    if (Array.isArray(parsed.triggerRules)) {
      await updateTriggerRules(parsed.triggerRules);
    }
  };

  const handleOpenImportJson = async () => {
    if (isTauriRuntime()) {
      try {
        const text = await canApi.openJsonDialog();
        if (text) await applyImportedJson(text);
      } catch (err) {
        setErrorMsg(`导入方案失败: ${String(err)}`);
      }
      return;
    }
    fileInputRef.current?.click();
  };

  const handleImportJson = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    try {
      await applyImportedJson(await file.text());
    } catch (err) {
      setErrorMsg(`导入方案失败: ${String(err)}`);
    } finally {
      e.target.value = "";
    }
  };

  return (
    <div className="flex h-full flex-col bg-slate-100 text-xs text-slate-900 dark:bg-[#141923] dark:text-slate-100">
      {/* Sub-tabs & JSON Profile I/O */}
      <div className="flex items-center justify-between border-b border-slate-300 bg-white px-2.5 py-1 dark:border-slate-700 dark:bg-[#1b2230]">
        <div className="flex gap-1">
          <button
            type="button"
            onClick={() => setTab("quick")}
            className={`inline-flex items-center gap-1 rounded px-2.5 py-1 text-xs font-medium ${
              tab === "quick"
                ? "bg-sky-600 text-white"
                : "text-slate-700 hover:bg-slate-200 dark:text-slate-200 dark:hover:bg-slate-700"
            }`}
          >
            <Send className="h-3 w-3" />
            快捷发送 / 突发
          </button>
          <button
            type="button"
            onClick={() => setTab("periodic")}
            className={`inline-flex items-center gap-1 rounded px-2.5 py-1 text-xs font-medium ${
              tab === "periodic"
                ? "bg-sky-600 text-white"
                : "text-slate-700 hover:bg-slate-200 dark:text-slate-200 dark:hover:bg-slate-700"
            }`}
          >
            <Repeat className="h-3 w-3" />
            定时周期 ({periodicTasks.filter((t) => t.enabled).length}/{periodicTasks.length})
          </button>
          <button
            type="button"
            onClick={() => setTab("trigger")}
            className={`inline-flex items-center gap-1 rounded px-2.5 py-1 text-xs font-medium ${
              tab === "trigger"
                ? "bg-sky-600 text-white"
                : "text-slate-700 hover:bg-slate-200 dark:text-slate-200 dark:hover:bg-slate-700"
            }`}
          >
            <Zap className="h-3 w-3" />
            触发应答 ({triggerRules.filter((r) => r.enabled).length}/{triggerRules.length})
          </button>
        </div>

        <div className="flex items-center gap-1.5">
          {!running && (
            <span className="mr-1 font-medium text-amber-700 dark:text-amber-300">通道未启动</span>
          )}
          <input
            ref={fileInputRef}
            type="file"
            accept=".json"
            onChange={handleImportJson}
            className="hidden"
          />
          <button
            type="button"
            onClick={handleOpenImportJson}
            className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2 py-0.5 text-[0.75rem] text-slate-800 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100 dark:hover:bg-slate-700"
            title="从 JSON 导入定时列表与触发规则"
          >
            <Upload className="h-3 w-3" />
            导入方案
          </button>
          <button
            type="button"
            onClick={handleExportJson}
            className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2 py-0.5 text-[0.75rem] text-slate-800 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100 dark:hover:bg-slate-700"
            title="导出当前定时列表与触发规则为 JSON"
          >
            <Download className="h-3 w-3" />
            导出 JSON
          </button>
        </div>
      </div>

      {tab === "quick" && (
        <div className="flex flex-1 flex-col gap-2 overflow-y-auto p-2.5">
          {/* Row 1: Channel, ID, Flags, Length */}
          <div className="flex flex-wrap items-center gap-2">
            <select
              value={channel}
              onChange={(e) => setChannel(Number(e.target.value))}
              className="rounded border border-slate-300 bg-white px-2 py-1 font-semibold text-slate-900 dark:border-slate-600 dark:bg-[#1c2331] dark:text-slate-100"
            >
              {Array.from({ length: Math.max(2, status?.channelCount ?? 2) }, (_, ch) => (
                <option key={ch} value={ch}>
                  CAN{ch}
                </option>
              ))}
            </select>

            <div className="flex items-center rounded border border-slate-300 bg-white px-2 py-1 font-mono-code text-slate-900 dark:border-slate-600 dark:bg-[#1c2331] dark:text-slate-100">
              <span className="mr-1 text-slate-500 dark:text-slate-300">0x</span>
              <input
                type="text"
                value={idHex}
                onChange={(e) => setIdHex(e.target.value)}
                className="w-24 bg-transparent uppercase text-slate-900 outline-none dark:text-slate-100"
                placeholder="123"
              />
            </div>

            <select
              value={len}
              onChange={(e) => applyLen(Number(e.target.value))}
              className="rounded border border-slate-300 bg-white px-2 py-1 font-mono-code text-slate-900 dark:border-slate-600 dark:bg-[#1c2331] dark:text-slate-100"
            >
              {CANFD_VALID_LENS.map((n) => (
                <option key={n} value={n}>
                  {n} B
                </option>
              ))}
            </select>

            <label className="flex cursor-pointer items-center gap-1">
              <input
                type="checkbox"
                checked={isFd}
                disabled={len > 8}
                onChange={(e) => {
                  setIsFd(e.target.checked);
                  if (!e.target.checked) setIsBrs(false);
                }}
                className="accent-violet-500"
              />
              CAN-FD
            </label>

            <label className="flex cursor-pointer items-center gap-1">
              <input
                type="checkbox"
                checked={isBrs}
                disabled={!isFd}
                onChange={(e) => setIsBrs(e.target.checked)}
                className="accent-amber-500"
              />
              BRS
            </label>

            <label className="flex cursor-pointer items-center gap-1">
              <input
                type="checkbox"
                checked={isExtended}
                onChange={(e) => setIsExtended(e.target.checked)}
                className="accent-sky-500"
              />
              扩展帧
            </label>

            <label className="flex cursor-pointer items-center gap-1">
              <input
                type="checkbox"
                checked={isRemote}
                onChange={(e) => setIsRemote(e.target.checked)}
                className="accent-rose-500"
              />
              远程帧
            </label>

            <label className="flex cursor-pointer items-center gap-1">
              <input
                type="checkbox"
                checked={singleShot}
                onChange={(e) => setSingleShot(e.target.checked)}
                className="accent-sky-500"
              />
              单次发送
            </label>

            {/* Dynamic Data Rule */}
            <div className="ml-auto flex items-center gap-1">
              <span className="text-[0.75rem] text-slate-700 dark:text-slate-300">数据规则:</span>
              <select
                value={ruleKind}
                onChange={(e) => setRuleKind(e.target.value as DataRule["kind"])}
                className="rounded border border-slate-300 bg-white px-1.5 py-0.5 text-xs text-slate-900 dark:border-slate-600 dark:bg-[#1c2331] dark:text-slate-100"
              >
                <option value="static">固定载荷</option>
                <option value="incrementByte">单字节递增</option>
                <option value="incrementU32Be">U32 大端递增</option>
                <option value="random">每帧随机</option>
              </select>
              {(ruleKind === "incrementByte" || ruleKind === "incrementU32Be") && (
                <input
                  type="number"
                  min={0}
                  max={63}
                  value={ruleOffset}
                  onChange={(e) =>
                    setRuleOffset(Math.max(0, Math.min(63, Number.parseInt(e.target.value, 10) || 0)))
                  }
                  className="w-12 rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code text-xs text-slate-900 dark:border-slate-600 dark:bg-[#1c2331] dark:text-slate-100"
                  title="起始字节偏移"
                />
              )}
            </div>
          </div>

          {/* Row 2: Payload Editor */}
          <div className="flex items-center gap-2">
            <input
              type="text"
              disabled={isRemote}
              value={hexData}
              onChange={(e) => setHexData(e.target.value)}
              placeholder="输入十六进制载荷，空格分隔 (如 11 22 33 44)"
              className="flex-1 rounded border border-slate-300 bg-white px-2.5 py-1.5 font-mono-code text-xs uppercase text-slate-900 placeholder:text-slate-400 outline-none focus:border-sky-500 disabled:opacity-50 dark:border-slate-600 dark:bg-[#1c2331] dark:text-slate-100"
            />
            <div className="flex gap-1">
              {(
                [
                  ["55", "0x55"],
                  ["inc", "递增"],
                  ["zero", "清零"],
                ] as const
              ).map(([m, label]) => (
                <button
                  key={m}
                  type="button"
                  disabled={isRemote}
                  onClick={() => fillPattern(m)}
                  className="rounded border border-slate-300 bg-white px-2 py-1 text-[0.75rem] text-slate-800 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100 dark:hover:bg-slate-700"
                >
                  {label}
                </button>
              ))}
              <button
                type="button"
                disabled={isRemote}
                onClick={() => fillPattern("rand")}
                className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2 py-1 text-[0.75rem] text-slate-800 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100 dark:hover:bg-slate-700"
              >
                <Shuffle className="h-3 w-3" />
                随机
              </button>
            </div>
          </div>

          {/* Row 3: Send & Add to Periodic */}
          <div className="flex flex-wrap items-center gap-2">
            <label className="flex items-center gap-1 text-[0.75rem] text-slate-700 dark:text-slate-300">
              发送次数
              <input
                type="number"
                min={1}
                max={100000}
                value={count}
                onChange={(e) => setCount(Math.max(1, Number.parseInt(e.target.value, 10) || 1))}
                className="w-20 rounded border border-slate-300 bg-white px-1.5 py-1 font-mono-code text-xs text-slate-900 dark:border-slate-600 dark:bg-[#1c2331] dark:text-slate-100"
              />
            </label>

            <label className="flex items-center gap-1 text-[0.75rem] text-slate-700 dark:text-slate-300">
              间隔 (ms, 0=线速)
              <input
                type="number"
                min={0}
                max={60000}
                value={intervalMs}
                onChange={(e) =>
                  setIntervalMs(Math.max(0, Number.parseInt(e.target.value, 10) || 0))
                }
                className="w-20 rounded border border-slate-300 bg-white px-1.5 py-1 font-mono-code text-xs text-slate-900 dark:border-slate-600 dark:bg-[#1c2331] dark:text-slate-100"
              />
            </label>

            <button
              type="button"
              disabled={!running || sending}
              onClick={handleSend}
              className="inline-flex items-center gap-1.5 rounded bg-sky-600 px-4 py-1.5 font-semibold text-white hover:bg-sky-500 disabled:opacity-50"
            >
              <Send className="h-3.5 w-3.5" />
              立即发送
            </button>

            <div className="ml-auto flex items-center gap-1.5">
              <label className="flex items-center gap-1 text-[0.75rem] text-slate-700 dark:text-slate-300">
                周期 (ms)
                <input
                  type="number"
                  min={1}
                  max={60000}
                  value={periodMs}
                  onChange={(e) =>
                    setPeriodMs(Math.max(1, Number.parseInt(e.target.value, 10) || 100))
                  }
                  className="w-16 rounded border border-slate-300 bg-white px-1.5 py-1 font-mono-code text-xs text-slate-900 dark:border-slate-600 dark:bg-[#1c2331] dark:text-slate-100"
                />
              </label>
              <button
                type="button"
                onClick={addToPeriodic}
                className="inline-flex items-center gap-1 rounded border border-sky-500/60 bg-sky-500/10 px-2.5 py-1.5 font-medium text-sky-700 hover:bg-sky-500/20 dark:text-sky-300"
              >
                <Plus className="h-3.5 w-3.5" />
                加入定时列表
              </button>
            </div>
          </div>
        </div>
      )}

      {tab === "periodic" && (
        <div className="flex-1 overflow-auto p-2">
          {periodicTasks.length === 0 ? (
            <div className="flex h-full items-center justify-center text-slate-600 dark:text-slate-300">
              暂无定时任务；在“快捷发送”中配置帧与数据规则后点击“加入定时列表”即可由 Rust 高精度线程周期发送。
            </div>
          ) : (
            <table className="w-full border-collapse font-mono-code text-[0.75rem]">
              <thead>
                <tr className="border-b border-slate-300 text-left text-slate-700 dark:border-slate-700 dark:text-slate-200">
                  <th className="p-1.5">启用</th>
                  <th className="p-1.5">通道</th>
                  <th className="p-1.5">帧 ID</th>
                  <th className="p-1.5">类型</th>
                  <th className="p-1.5">周期 (ms)</th>
                  <th className="p-1.5">规则</th>
                  <th className="p-1.5">数据 (Hex)</th>
                  <th className="p-1.5 text-right">操作</th>
                </tr>
              </thead>
              <tbody>
                {periodicTasks.map((t) => (
                  <tr
                    key={t.taskId}
                    className="border-b border-slate-200 hover:bg-slate-200/60 dark:border-slate-700/70 dark:hover:bg-slate-800/70"
                  >
                    <td className="p-1.5">
                      <input
                        type="checkbox"
                        checked={t.enabled}
                        onChange={(e) =>
                          updatePeriodicTasks(
                            periodicTasks.map((x) =>
                              x.taskId === t.taskId ? { ...x, enabled: e.target.checked } : x
                            )
                          )
                        }
                        className="accent-emerald-500"
                      />
                    </td>
                    <td className="p-1.5">CAN{t.channel}</td>
                    <td className="p-1.5 font-semibold text-slate-950 dark:text-white">
                      0x{t.id.toString(16).toUpperCase().padStart(t.isExtended ? 8 : 3, "0")}
                    </td>
                    <td className="p-1.5">
                      {t.isFd ? (t.isBrs ? "FD+BRS" : "FD") : "CAN"} {t.isExtended ? "EXT" : "STD"}
                    </td>
                    <td className="p-1.5">
                      <input
                        type="number"
                        min={1}
                        max={60000}
                        value={t.periodMs}
                        onChange={(e) =>
                          updatePeriodicTasks(
                            periodicTasks.map((x) =>
                              x.taskId === t.taskId
                                ? { ...x, periodMs: Math.max(1, Number.parseInt(e.target.value, 10) || 100) }
                                : x
                            )
                          )
                        }
                        className="w-16 rounded border border-slate-300 bg-white px-1 py-0.5 text-slate-900 dark:border-slate-600 dark:bg-[#1c2331] dark:text-slate-100"
                      />
                    </td>
                    <td className="p-1.5 text-sky-700 dark:text-sky-300">
                      {formatRuleLabel(t.dataRule)}
                    </td>
                    <td className="max-w-xs truncate p-1.5 text-slate-800 dark:text-slate-200">
                      [{t.data.length}B] {bytesToHex(t.data)}
                    </td>
                    <td className="p-1.5 text-right">
                      <button
                        type="button"
                        onClick={() =>
                          updatePeriodicTasks(periodicTasks.filter((x) => x.taskId !== t.taskId))
                        }
                        className="rounded p-1 text-slate-600 hover:bg-rose-500/15 hover:text-rose-600 dark:text-slate-300 dark:hover:text-rose-300"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      )}

      {tab === "trigger" && (
        <div className="flex flex-1 flex-col gap-2 overflow-auto p-2.5">
          {/* New Trigger Rule Bar */}
          <div className="flex flex-wrap items-center gap-1.5 rounded border border-slate-300 bg-white p-2 text-[0.75rem] dark:border-slate-700 dark:bg-[#1c2331]">
            <span className="font-semibold text-sky-700 dark:text-sky-300">收到</span>
            <select
              value={trigRxCh}
              onChange={(e) => setTrigRxCh(Number(e.target.value))}
              className="rounded border border-slate-300 px-1 py-0.5 dark:border-slate-600"
            >
              {Array.from({ length: Math.max(2, status?.channelCount ?? 2) }, (_, ch) => (
                <option key={ch} value={ch}>
                  CAN{ch}
                </option>
              ))}
            </select>
            <span>ID 0x</span>
            <input
              value={trigRxId}
              onChange={(e) => setTrigRxId(e.target.value)}
              className="w-16 rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code uppercase dark:border-slate-600 dark:bg-[#141923]"
            />
            <span>掩码 0x</span>
            <input
              value={trigRxMask}
              onChange={(e) => setTrigRxMask(e.target.value)}
              className="w-16 rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code uppercase dark:border-slate-600 dark:bg-[#141923]"
            />
            <input
              value={trigRxPrefix}
              onChange={(e) => setTrigRxPrefix(e.target.value)}
              placeholder="前缀字节(选填)"
              className="w-24 rounded border border-slate-300 bg-white px-1.5 py-0.5 font-mono-code uppercase dark:border-slate-600 dark:bg-[#141923]"
            />
            <span className="font-semibold text-emerald-700 dark:text-emerald-300">→ 回复</span>
            <select
              value={trigReplyCh}
              onChange={(e) => setTrigReplyCh(Number(e.target.value))}
              className="rounded border border-slate-300 px-1 py-0.5 dark:border-slate-600"
            >
              {Array.from({ length: Math.max(2, status?.channelCount ?? 2) }, (_, ch) => (
                <option key={ch} value={ch}>
                  CAN{ch}
                </option>
              ))}
            </select>
            <span>ID 0x</span>
            <input
              value={trigReplyId}
              onChange={(e) => setTrigReplyId(e.target.value)}
              className="w-16 rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code uppercase dark:border-slate-600 dark:bg-[#141923]"
            />
            <input
              value={trigReplyData}
              onChange={(e) => setTrigReplyData(e.target.value)}
              placeholder="回复数据 Hex"
              className="min-w-36 flex-1 rounded border border-slate-300 bg-white px-1.5 py-0.5 font-mono-code uppercase dark:border-slate-600 dark:bg-[#141923]"
            />
            <span>延时</span>
            <input
              type="number"
              min={0}
              max={5000}
              value={trigDelayMs}
              onChange={(e) =>
                setTrigDelayMs(Math.max(0, Number.parseInt(e.target.value, 10) || 0))
              }
              className="w-14 rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code dark:border-slate-600 dark:bg-[#141923]"
            />
            <span>ms</span>
            <button
              type="button"
              onClick={addTriggerRule}
              className="inline-flex items-center gap-1 rounded bg-emerald-600 px-2.5 py-1 font-medium text-white hover:bg-emerald-500"
            >
              <Plus className="h-3 w-3" />
              添加规则
            </button>
          </div>

          {triggerRules.length === 0 ? (
            <div className="flex flex-1 items-center justify-center text-slate-600 dark:text-slate-300">
              暂无触发应答规则（例如：短接 CAN0↔CAN1 时可配置 CAN1 收到 0x123 自动回复 0x456）
            </div>
          ) : (
            <table className="w-full border-collapse font-mono-code text-[0.75rem]">
              <thead>
                <tr className="border-b border-slate-300 text-left text-slate-700 dark:border-slate-700 dark:text-slate-200">
                  <th className="p-1.5">启用</th>
                  <th className="p-1.5">触发条件 (RX)</th>
                  <th className="p-1.5">自动回复 (TX)</th>
                  <th className="p-1.5">延时</th>
                  <th className="p-1.5 text-right">命中次数</th>
                  <th className="p-1.5 text-right">操作</th>
                </tr>
              </thead>
              <tbody>
                {triggerRules.map((r) => (
                  <tr
                    key={r.ruleId}
                    className="border-b border-slate-200 dark:border-slate-700/70"
                  >
                    <td className="p-1.5">
                      <input
                        type="checkbox"
                        checked={r.enabled}
                        onChange={(e) =>
                          updateTriggerRules(
                            triggerRules.map((x) =>
                              x.ruleId === r.ruleId ? { ...x, enabled: e.target.checked } : x
                            )
                          )
                        }
                        className="accent-emerald-500"
                      />
                    </td>
                    <td className="p-1.5">
                      CAN{r.rxChannel} ID:0x{r.rxId.toString(16).toUpperCase()} &amp; 0x
                      {r.rxIdMask.toString(16).toUpperCase()}
                      {r.rxDataPrefix.length > 0 && ` [${bytesToHex(r.rxDataPrefix)}..]`}
                    </td>
                    <td className="p-1.5 text-emerald-700 dark:text-emerald-300">
                      CAN{r.replyChannel} 0x{r.replyId.toString(16).toUpperCase()} [
                      {r.replyData.length}B] {bytesToHex(r.replyData)}
                    </td>
                    <td className="p-1.5">{r.delayMs} ms</td>
                    <td className="p-1.5 text-right font-semibold text-amber-700 dark:text-amber-300">
                      {r.hitCount}
                    </td>
                    <td className="p-1.5 text-right">
                      <button
                        type="button"
                        onClick={() =>
                          updateTriggerRules(triggerRules.filter((x) => x.ruleId !== r.ruleId))
                        }
                        className="rounded p-1 text-slate-600 hover:bg-rose-500/15 hover:text-rose-600 dark:text-slate-300 dark:hover:text-rose-300"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      )}
    </div>
  );
}
