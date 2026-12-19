import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  Copy,
  Download,
  Plus,
  Send,
  Shuffle,
  Square,
  Trash2,
  Upload,
  Zap,
} from "lucide-react";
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

function formatTaskIdHex(id: number, isExtended: boolean): string {
  return id.toString(16).toUpperCase().padStart(isExtended ? 8 : 3, "0");
}

function parseId(raw: string, ext: boolean): number | null {
  const cleaned = raw.trim().replace(/^0x/i, "");
  if (!cleaned) return null;
  const val = Number.parseInt(cleaned, 16);
  if (!Number.isFinite(val) || val < 0) return null;
  const max = ext ? 0x1fff_ffff : 0x7ff;
  return val <= max ? val : null;
}

function makeDefaultTask(overrides?: Partial<PeriodicTxTask>): PeriodicTxTask {
  return {
    taskId: `tx-${Date.now()}-${Math.random().toString(16).slice(2, 6)}`,
    name: "Msg_0x123",
    enabled: false,
    periodMs: 100,
    channel: 0,
    id: 0x123,
    isExtended: false,
    isRemote: false,
    isFd: true,
    isBrs: true,
    singleShot: false,
    data: [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88],
    dataRule: { kind: "static" },
    ...overrides,
  };
}

function getRuleOffset(rule?: DataRule): number {
  if (!rule) return 0;
  if (rule.kind === "incrementByte") return rule.byteIndex;
  if (rule.kind === "incrementU32Be") return rule.offset;
  return 0;
}

function makeDataRule(kind: DataRule["kind"], offset: number): DataRule {
  const safe = Math.max(0, Math.min(63, offset));
  if (kind === "incrementByte") return { kind: "incrementByte", byteIndex: safe };
  if (kind === "incrementU32Be") return { kind: "incrementU32Be", offset: safe };
  if (kind === "random") return { kind: "random" };
  return { kind: "static" };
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

  const [tab, setTab] = useState<"txList" | "trigger">("txList");
  const [selectedTaskId, setSelectedTaskId] = useState<string | null>(null);
  const [sendingTaskId, setSendingTaskId] = useState<string | null>(null);
  const [burstCount, setBurstCount] = useState<number>(10);
  const [burstIntervalMs, setBurstIntervalMs] = useState<number>(0);

  // Per-row local text drafts so typing hex/ID never jumps cursor mid-keystroke
  const [idDrafts, setIdDrafts] = useState<Record<string, string>>({});
  const [hexDrafts, setHexDrafts] = useState<Record<string, string>>({});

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
  const tasksRef = useRef<PeriodicTxTask[]>(periodicTasks);
  tasksRef.current = periodicTasks;
  const seededDefaultRef = useRef(false);
  const running = status?.running ?? false;

  // Seed one ready-to-send row on initial mount if list is empty
  useEffect(() => {
    if (!seededDefaultRef.current && periodicTasks.length === 0) {
      seededDefaultRef.current = true;
      const initial = makeDefaultTask();
      setSelectedTaskId(initial.taskId);
      updatePeriodicTasks([initial]);
    }
  }, [periodicTasks.length, updatePeriodicTasks]);

  // Keep selectedTaskId valid
  useEffect(() => {
    if (periodicTasks.length === 0) {
      setSelectedTaskId(null);
    } else if (!selectedTaskId || !periodicTasks.some((t) => t.taskId === selectedTaskId)) {
      setSelectedTaskId(periodicTasks[0].taskId);
    }
  }, [periodicTasks, selectedTaskId]);

  const selectedTask = useMemo(
    () => periodicTasks.find((t) => t.taskId === selectedTaskId) ?? periodicTasks[0] ?? null,
    [periodicTasks, selectedTaskId]
  );

  // Append prefilled frame from TracePanel right-click ("发送到报文发送中心")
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
      setTab("txList");
      const rawLen = Math.min(64, p.data.length);
      const validLen = CANFD_VALID_LENS.find((v) => v >= rawLen) ?? 64;
      const fd = p.isFd || validLen > 8;
      const padded = p.data.slice(0, validLen);
      while (padded.length < validLen) padded.push(0);

      const newTask = makeDefaultTask({
        name: `Msg_0x${p.id.toString(16).toUpperCase()}`,
        enabled: false,
        channel: Math.max(0, Math.min(3, p.channel)),
        id: p.id,
        isExtended: p.isExtended,
        isRemote: p.isRemote,
        isFd: fd,
        isBrs: fd && p.isBrs,
        data: p.isRemote ? [] : padded,
      });
      setSelectedTaskId(newTask.taskId);
      updatePeriodicTasks([...tasksRef.current, newTask]);
    },
    [updatePeriodicTasks]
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

  const patchTask = useCallback(
    async (taskId: string, patch: Partial<PeriodicTxTask>) => {
      const next = tasksRef.current.map((t) =>
        t.taskId === taskId ? { ...t, ...patch } : t
      );
      await updatePeriodicTasks(next);
    },
    [updatePeriodicTasks]
  );

  /** Resolves a row including any uncommitted inline ID / Hex draft text and syncs it. */
  const resolveAndCommitTask = async (task: PeriodicTxTask): Promise<PeriodicTxTask | null> => {
    let resolved = { ...task };
    let changed = false;

    const idDraft = idDrafts[task.taskId];
    if (idDraft !== undefined) {
      const parsedAny = parseId(idDraft, true);
      if (parsedAny === null) {
        setErrorMsg("请输入合法的十六进制帧 ID（例如 123 或 18FEF100）");
        return null;
      }
      const nextExt = task.isExtended || parsedAny > 0x7ff;
      resolved.id = parsedAny;
      resolved.isExtended = nextExt;
      resolved.name = `Msg_0x${parsedAny.toString(16).toUpperCase()}`;
      changed = true;
      setIdDrafts((prev) => {
        const copy = { ...prev };
        delete copy[task.taskId];
        return copy;
      });
    }

    const hexDraft = hexDrafts[task.taskId];
    if (hexDraft !== undefined && !resolved.isRemote) {
      const targetLen = resolved.data.length > 0 ? resolved.data.length : 8;
      resolved.data = parseHexBytes(hexDraft, targetLen);
      changed = true;
      setHexDrafts((prev) => {
        const copy = { ...prev };
        delete copy[task.taskId];
        return copy;
      });
    }

    if (changed) {
      await patchTask(task.taskId, resolved);
    }
    return resolved;
  };

  const commitIdDraft = async (task: PeriodicTxTask) => {
    const raw = idDrafts[task.taskId];
    if (raw === undefined) return;
    const parsedAny = parseId(raw, true);
    setIdDrafts((prev) => {
      const copy = { ...prev };
      delete copy[task.taskId];
      return copy;
    });
    if (parsedAny === null) {
      setErrorMsg("帧 ID 必须是合法的十六进制数 (0x0 ~ 0x1FFFFFFF)");
      return;
    }
    const nextExt = task.isExtended || parsedAny > 0x7ff;
    await patchTask(task.taskId, {
      id: parsedAny,
      isExtended: nextExt,
      name: `Msg_0x${parsedAny.toString(16).toUpperCase()}`,
    });
  };

  const commitHexDraft = async (task: PeriodicTxTask) => {
    const raw = hexDrafts[task.taskId];
    if (raw === undefined) return;
    setHexDrafts((prev) => {
      const copy = { ...prev };
      delete copy[task.taskId];
      return copy;
    });
    const targetLen = task.data.length;
    await patchTask(task.taskId, {
      data: task.isRemote ? [] : parseHexBytes(raw, targetLen),
    });
  };

  const handleSendRow = async (task: PeriodicTxTask, sendCount = 1, sendIntervalMs = 0) => {
    const resolved = await resolveAndCommitTask(task);
    if (!resolved) return;
    setSendingTaskId(resolved.taskId);
    setErrorMsg(null);
    try {
      const isFd = resolved.isFd || resolved.data.length > 8;
      await canApi.sendFrame({
        channel: resolved.channel,
        id: resolved.id,
        isExtended: resolved.isExtended,
        isRemote: resolved.isRemote,
        isFd,
        isBrs: isFd && resolved.isBrs,
        singleShot: resolved.singleShot,
        data: resolved.isRemote ? [] : resolved.data,
        count: Math.max(1, sendCount),
        intervalMs: Math.max(0, sendIntervalMs),
        dataRule: resolved.dataRule ?? { kind: "static" },
      });
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setSendingTaskId(null);
    }
  };

  const handleAddRow = async () => {
    const base = selectedTask;
    const nextId = base ? (base.id + 1) & (base.isExtended ? 0x1fff_ffff : 0x7ff) : 0x123;
    const newTask = makeDefaultTask(
      base
        ? {
            channel: base.channel,
            id: nextId,
            name: `Msg_0x${nextId.toString(16).toUpperCase()}`,
            isExtended: base.isExtended,
            isFd: base.isFd,
            isBrs: base.isBrs,
            periodMs: base.periodMs,
            data: base.data.length > 0 ? [...base.data] : [0, 0, 0, 0, 0, 0, 0, 0],
            dataRule: { kind: "static" },
          }
        : undefined
    );
    setSelectedTaskId(newTask.taskId);
    await updatePeriodicTasks([...periodicTasks, newTask]);
  };

  const handleDuplicateRow = async (task: PeriodicTxTask) => {
    const dup = makeDefaultTask({
      ...task,
      taskId: `tx-${Date.now()}-${Math.random().toString(16).slice(2, 6)}`,
      enabled: false,
      data: [...task.data],
    });
    const idx = periodicTasks.findIndex((t) => t.taskId === task.taskId);
    const next = [...periodicTasks];
    next.splice(idx + 1, 0, dup);
    setSelectedTaskId(dup.taskId);
    await updatePeriodicTasks(next);
  };

  const handleStopAllPeriodic = async () => {
    await updatePeriodicTasks(periodicTasks.map((t) => ({ ...t, enabled: false })));
  };

  const fillSelectedPattern = async (mode: "55" | "inc" | "rand" | "zero") => {
    if (!selectedTask || selectedTask.isRemote) return;
    const n = selectedTask.data.length > 0 ? selectedTask.data.length : 8;
    const arr = Array.from({ length: n }, (_, i) => {
      if (mode === "55") return 0x55;
      if (mode === "inc") return i & 0xff;
      if (mode === "rand") return Math.floor(Math.random() * 256);
      return 0;
    });
    setHexDrafts((prev) => {
      const copy = { ...prev };
      delete copy[selectedTask.taskId];
      return copy;
    });
    await patchTask(selectedTask.taskId, { data: arr });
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
    const validLen = CANFD_VALID_LENS.find((n) => n >= replyData.length) ?? 64;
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
    const payload = JSON.stringify({ version: 1, periodicTasks, triggerRules }, null, 2);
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

  const activePeriodicCount = periodicTasks.filter((t) => t.enabled).length;
  const channelCount = Math.max(2, status?.channelCount ?? 2);

  return (
    <div className="flex h-full flex-col bg-slate-100 text-xs text-slate-900 dark:bg-[#141923] dark:text-slate-100">
      {/* Sub-tabs & Actions */}
      <div className="flex flex-wrap items-center justify-between gap-1.5 border-b border-slate-300 bg-white px-2.5 py-1 dark:border-slate-700 dark:bg-[#1b2230]">
        <div className="flex items-center gap-1">
          <button
            type="button"
            onClick={() => setTab("txList")}
            className={`inline-flex items-center gap-1 rounded px-2.5 py-1 text-xs font-medium ${
              tab === "txList"
                ? "bg-sky-600 text-white"
                : "text-slate-700 hover:bg-slate-200 dark:text-slate-200 dark:hover:bg-slate-700"
            }`}
          >
            <Send className="h-3 w-3" />
            报文发送列表 ({activePeriodicCount}/{periodicTasks.length})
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

          {tab === "txList" && (
            <>
              <div className="mx-1 h-4 w-px bg-slate-300 dark:bg-slate-700" />
              <button
                type="button"
                onClick={handleAddRow}
                className="inline-flex items-center gap-1 rounded bg-emerald-600 px-2 py-0.5 text-[0.75rem] font-medium text-white hover:bg-emerald-500"
                title="新增一条可独立编辑与发送的报文"
              >
                <Plus className="h-3 w-3" />
                新增报文
              </button>
              {activePeriodicCount > 0 && (
                <button
                  type="button"
                  onClick={handleStopAllPeriodic}
                  className="inline-flex items-center gap-1 rounded border border-amber-500/60 bg-amber-500/15 px-2 py-0.5 text-[0.75rem] font-medium text-amber-800 hover:bg-amber-500/25 dark:text-amber-300"
                  title="一键取消所有报文的周期发送"
                >
                  <Square className="h-2.5 w-2.5 fill-current" />
                  全部停周期 ({activePeriodicCount})
                </button>
              )}
            </>
          )}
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
            title="从 JSON 导入报文列表与触发规则"
          >
            <Upload className="h-3 w-3" />
            导入方案
          </button>
          <button
            type="button"
            onClick={handleExportJson}
            className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2 py-0.5 text-[0.75rem] text-slate-800 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100 dark:hover:bg-slate-700"
            title="导出当前报文列表与触发规则为 JSON"
          >
            <Download className="h-3 w-3" />
            导出 JSON
          </button>
        </div>
      </div>

      {tab === "txList" && (
        <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
          <div className="min-h-0 flex-1 overflow-auto p-1.5">
            {periodicTasks.length === 0 ? (
              <div className="flex h-full flex-col items-center justify-center gap-2 text-slate-600 dark:text-slate-300">
                <span>发送列表为空，点击上方「新增报文」添加一条可单次或周期发送的 CAN/CAN-FD 报文。</span>
                <button
                  type="button"
                  onClick={handleAddRow}
                  className="inline-flex items-center gap-1 rounded bg-emerald-600 px-3 py-1 font-medium text-white hover:bg-emerald-500"
                >
                  <Plus className="h-3.5 w-3.5" />
                  新增报文
                </button>
              </div>
            ) : (
              <table className="w-full min-w-[920px] border-collapse font-mono-code text-[0.75rem]">
                <thead className="sticky top-0 z-10 bg-slate-200/90 font-sans text-[0.72rem] text-slate-700 dark:bg-[#20293a] dark:text-slate-200">
                  <tr className="border-b border-slate-300 text-left dark:border-slate-700">
                    <th className="w-16 px-1.5 py-1">发送</th>
                    <th className="w-28 px-1.5 py-1">周期发送 (ms)</th>
                    <th className="w-20 px-1.5 py-1">通道</th>
                    <th className="w-28 px-1.5 py-1">帧 ID (Hex)</th>
                    <th className="w-52 px-1.5 py-1">帧型 / 长度</th>
                    <th className="w-40 px-1.5 py-1">数据规则</th>
                    <th className="px-1.5 py-1">数据载荷 (Hex)</th>
                    <th className="w-16 px-1.5 py-1 text-right">操作</th>
                  </tr>
                </thead>
                <tbody>
                  {periodicTasks.map((t) => {
                    const isSelected = selectedTask?.taskId === t.taskId;
                    const protoMode = t.isFd ? (t.isBrs ? "fd_brs" : "fd") : "can";
                    const ruleKind = t.dataRule?.kind ?? "static";
                    const ruleOff = getRuleOffset(t.dataRule);
                    const idText = idDrafts[t.taskId] ?? formatTaskIdHex(t.id, t.isExtended);
                    const hexText = hexDrafts[t.taskId] ?? bytesToHex(t.data);

                    return (
                      <tr
                        key={t.taskId}
                        onClick={() => setSelectedTaskId(t.taskId)}
                        className={`border-b border-slate-200/90 dark:border-slate-700/70 ${
                          isSelected
                            ? "bg-sky-500/12 dark:bg-sky-500/15"
                            : "bg-white/60 hover:bg-slate-200/50 dark:bg-[#171d29] dark:hover:bg-slate-800/70"
                        }`}
                      >
                        {/* 1. Single Send Button */}
                        <td className="px-1.5 py-1">
                          <button
                            type="button"
                            disabled={!running || sendingTaskId === t.taskId}
                            onClick={(e) => {
                              e.stopPropagation();
                              handleSendRow(t, 1, 0);
                            }}
                            className="inline-flex items-center gap-1 rounded bg-sky-600 px-2 py-0.5 font-sans text-[0.72rem] font-medium text-white hover:bg-sky-500 disabled:opacity-45"
                            title="立即发送 1 帧"
                          >
                            <Send className="h-2.5 w-2.5" />
                            发
                          </button>
                        </td>

                        {/* 2. Periodic Enable Checkbox + Period ms */}
                        <td className="px-1.5 py-1">
                          <div className="flex items-center gap-1.5">
                            <input
                              type="checkbox"
                              checked={t.enabled}
                              onChange={(e) =>
                                patchTask(t.taskId, { enabled: e.target.checked })
                              }
                              className="h-3.5 w-3.5 cursor-pointer accent-emerald-500"
                              title="勾选启用 Rust 高精度周期发送"
                            />
                            <input
                              type="number"
                              min={1}
                              max={60000}
                              value={t.periodMs}
                              onChange={(e) =>
                                patchTask(t.taskId, {
                                  periodMs: Math.max(1, Number.parseInt(e.target.value, 10) || 100),
                                })
                              }
                              className={`w-16 rounded border px-1.5 py-0.5 text-xs outline-none focus:border-sky-500 ${
                                t.enabled
                                  ? "border-emerald-500/70 bg-emerald-500/10 font-semibold text-emerald-900 dark:text-emerald-200"
                                  : "border-slate-300 bg-white text-slate-900 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
                              }`}
                              title="发送周期 (ms)"
                            />
                          </div>
                        </td>

                        {/* 3. Channel */}
                        <td className="px-1.5 py-1">
                          <select
                            value={t.channel}
                            onChange={(e) =>
                              patchTask(t.taskId, { channel: Number(e.target.value) })
                            }
                            className="rounded border border-slate-300 bg-white px-1.5 py-0.5 font-semibold text-slate-900 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
                          >
                            {Array.from({ length: channelCount }, (_, ch) => (
                              <option key={ch} value={ch}>
                                CAN{ch}
                              </option>
                            ))}
                          </select>
                        </td>

                        {/* 4. Frame ID (Hex) */}
                        <td className="px-1.5 py-1">
                          <div className="flex items-center rounded border border-slate-300 bg-white px-1.5 py-0.5 focus-within:border-sky-500 dark:border-slate-600 dark:bg-[#141923]">
                            <span className="mr-0.5 text-[0.7rem] text-slate-400">0x</span>
                            <input
                              type="text"
                              value={idText}
                              onChange={(e) =>
                                setIdDrafts((prev) => ({ ...prev, [t.taskId]: e.target.value }))
                              }
                              onBlur={() => commitIdDraft(t)}
                              onKeyDown={(e) => {
                                if (e.key === "Enter") {
                                  e.currentTarget.blur();
                                }
                              }}
                              className="w-20 bg-transparent font-semibold uppercase text-slate-950 outline-none dark:text-white"
                            />
                          </div>
                        </td>

                        {/* 5. Frame Kind / Flags / Length */}
                        <td className="px-1.5 py-1">
                          <div className="flex items-center gap-1">
                            <select
                              value={protoMode}
                              onChange={(e) => {
                                const v = e.target.value;
                                if (v === "can") {
                                  const trimmed = t.data.slice(0, 8);
                                  patchTask(t.taskId, {
                                    isFd: false,
                                    isBrs: false,
                                    data: trimmed,
                                  });
                                } else if (v === "fd") {
                                  patchTask(t.taskId, { isFd: true, isBrs: false });
                                } else {
                                  patchTask(t.taskId, { isFd: true, isBrs: true });
                                }
                              }}
                              className="rounded border border-slate-300 bg-white px-1 py-0.5 font-sans text-[0.7rem] dark:border-slate-600 dark:bg-[#141923]"
                            >
                              <option value="can">CAN</option>
                              <option value="fd">FD</option>
                              <option value="fd_brs">FD+BRS</option>
                            </select>

                            <button
                              type="button"
                              onClick={() => {
                                const nextExt = !t.isExtended;
                                const nextId = nextExt ? t.id : t.id & 0x7ff;
                                patchTask(t.taskId, { isExtended: nextExt, id: nextId });
                              }}
                              className={`rounded px-1.5 py-0.5 font-sans text-[0.6875rem] font-semibold ${
                                t.isExtended
                                  ? "bg-sky-500/25 text-sky-800 dark:text-sky-200"
                                  : "bg-slate-200 text-slate-700 dark:bg-slate-700 dark:text-slate-300"
                              }`}
                              title="切换标准帧 (11-bit) / 扩展帧 (29-bit)"
                            >
                              {t.isExtended ? "EXT" : "STD"}
                            </button>

                            <button
                              type="button"
                              onClick={() =>
                                patchTask(t.taskId, {
                                  isRemote: !t.isRemote,
                                  isFd: !t.isRemote ? false : t.isFd,
                                  isBrs: !t.isRemote ? false : t.isBrs,
                                })
                              }
                              className={`rounded px-1 py-0.5 font-sans text-[0.6875rem] font-semibold ${
                                t.isRemote
                                  ? "bg-rose-500/25 text-rose-800 dark:text-rose-200"
                                  : "bg-slate-200/70 text-slate-500 dark:bg-slate-800 dark:text-slate-400"
                              }`}
                              title="切换数据帧 / 远程帧 (RTR)"
                            >
                              RTR
                            </button>

                            <select
                              value={t.data.length}
                              disabled={t.isRemote}
                              onChange={(e) => {
                                const newLen = Number(e.target.value);
                                const nextData = parseHexBytes(hexText, newLen);
                                setHexDrafts((prev) => {
                                  const copy = { ...prev };
                                  delete copy[t.taskId];
                                  return copy;
                                });
                                patchTask(t.taskId, {
                                  data: nextData,
                                  isFd: newLen > 8 ? true : t.isFd,
                                });
                              }}
                              className="rounded border border-slate-300 bg-white px-1 py-0.5 text-[0.72rem] disabled:opacity-45 dark:border-slate-600 dark:bg-[#141923]"
                            >
                              {CANFD_VALID_LENS.map((n) => (
                                <option key={n} value={n}>
                                  {n}B
                                </option>
                              ))}
                            </select>
                          </div>
                        </td>

                        {/* 6. Data Mutation Rule */}
                        <td className="px-1.5 py-1">
                          <div className="flex items-center gap-1">
                            <select
                              value={ruleKind}
                              onChange={(e) =>
                                patchTask(t.taskId, {
                                  dataRule: makeDataRule(
                                    e.target.value as DataRule["kind"],
                                    ruleOff
                                  ),
                                })
                              }
                              className="rounded border border-slate-300 bg-white px-1 py-0.5 font-sans text-[0.72rem] dark:border-slate-600 dark:bg-[#141923]"
                            >
                              <option value="static">固定</option>
                              <option value="incrementByte">单字节递增</option>
                              <option value="incrementU32Be">U32递增</option>
                              <option value="random">随机</option>
                            </select>
                            {(ruleKind === "incrementByte" || ruleKind === "incrementU32Be") && (
                              <input
                                type="number"
                                min={0}
                                max={63}
                                value={ruleOff}
                                onChange={(e) =>
                                  patchTask(t.taskId, {
                                    dataRule: makeDataRule(
                                      ruleKind,
                                      Number.parseInt(e.target.value, 10) || 0
                                    ),
                                  })
                                }
                                className="w-11 rounded border border-slate-300 bg-white px-1 py-0.5 text-center text-[0.72rem] dark:border-slate-600 dark:bg-[#141923]"
                                title="递增起始字节偏移 (0..63)"
                              />
                            )}
                          </div>
                        </td>

                        {/* 7. Payload Hex Editor */}
                        <td className="px-1.5 py-1">
                          <input
                            type="text"
                            disabled={t.isRemote}
                            value={hexText}
                            onChange={(e) =>
                              setHexDrafts((prev) => ({ ...prev, [t.taskId]: e.target.value }))
                            }
                            onBlur={() => commitHexDraft(t)}
                            onKeyDown={(e) => {
                              if (e.key === "Enter") {
                                e.currentTarget.blur();
                              }
                            }}
                            placeholder={t.isRemote ? "远程帧无载荷" : "输入 Hex 字节 (如 11 22 33 44)"}
                            className="w-full min-w-[180px] rounded border border-slate-300 bg-white px-2 py-0.5 uppercase text-slate-900 outline-none focus:border-sky-500 disabled:opacity-45 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
                          />
                        </td>

                        {/* 8. Row Actions */}
                        <td className="px-1.5 py-1 text-right">
                          <div className="inline-flex items-center gap-0.5">
                            <button
                              type="button"
                              onClick={(e) => {
                                e.stopPropagation();
                                handleDuplicateRow(t);
                              }}
                              className="rounded p-1 text-slate-600 hover:bg-sky-500/15 hover:text-sky-600 dark:text-slate-300 dark:hover:text-sky-300"
                              title="复制一行以便微调"
                            >
                              <Copy className="h-3.5 w-3.5" />
                            </button>
                            <button
                              type="button"
                              onClick={(e) => {
                                e.stopPropagation();
                                updatePeriodicTasks(
                                  periodicTasks.filter((x) => x.taskId !== t.taskId)
                                );
                              }}
                              className="rounded p-1 text-slate-600 hover:bg-rose-500/15 hover:text-rose-600 dark:text-slate-300 dark:hover:text-rose-300"
                              title="删除此报文"
                            >
                              <Trash2 className="h-3.5 w-3.5" />
                            </button>
                          </div>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            )}
          </div>

          {/* Bottom Compact Action Strip for Selected Row: Quick Fill + Single-Shot + Burst Test */}
          {selectedTask && (
            <div className="flex flex-wrap items-center gap-2 border-t border-slate-300 bg-white px-2.5 py-1 text-[0.75rem] dark:border-slate-700 dark:bg-[#1b2230]">
              <span className="font-mono-code font-semibold text-sky-700 dark:text-sky-300">
                当前选中: CAN{selectedTask.channel} 0x
                {formatTaskIdHex(selectedTask.id, selectedTask.isExtended)} [{selectedTask.data.length}B]
              </span>

              <div className="flex items-center gap-1">
                <span className="text-slate-500 dark:text-slate-400">快速填充:</span>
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
                    disabled={selectedTask.isRemote}
                    onClick={() => fillSelectedPattern(m)}
                    className="rounded border border-slate-300 bg-white px-1.5 py-0.5 text-[0.7rem] text-slate-800 hover:bg-slate-200 disabled:opacity-45 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100 dark:hover:bg-slate-700"
                  >
                    {label}
                  </button>
                ))}
                <button
                  type="button"
                  disabled={selectedTask.isRemote}
                  onClick={() => fillSelectedPattern("rand")}
                  className="inline-flex items-center gap-0.5 rounded border border-slate-300 bg-white px-1.5 py-0.5 text-[0.7rem] text-slate-800 hover:bg-slate-200 disabled:opacity-45 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100 dark:hover:bg-slate-700"
                >
                  <Shuffle className="h-2.5 w-2.5" />
                  随机
                </button>
              </div>

              <label
                className="flex cursor-pointer items-center gap-1 text-[0.72rem] text-slate-700 dark:text-slate-300"
                title="硬件单次发送（不自动重传）"
              >
                <input
                  type="checkbox"
                  checked={selectedTask.singleShot}
                  onChange={(e) =>
                    patchTask(selectedTask.taskId, { singleShot: e.target.checked })
                  }
                  className="accent-sky-500"
                />
                单次(禁重传)
              </label>

              <div className="ml-auto flex items-center gap-1.5">
                <span className="text-slate-500 dark:text-slate-400">突发:</span>
                <input
                  type="number"
                  min={1}
                  max={100000}
                  value={burstCount}
                  onChange={(e) =>
                    setBurstCount(Math.max(1, Number.parseInt(e.target.value, 10) || 1))
                  }
                  className="w-16 rounded border border-slate-300 bg-white px-1.5 py-0.5 font-mono-code text-xs dark:border-slate-600 dark:bg-[#141923]"
                  title="连续发送帧数"
                />
                <span className="text-slate-500 dark:text-slate-400">帧 · 间隔</span>
                <input
                  type="number"
                  min={0}
                  max={60000}
                  value={burstIntervalMs}
                  onChange={(e) =>
                    setBurstIntervalMs(Math.max(0, Number.parseInt(e.target.value, 10) || 0))
                  }
                  className="w-16 rounded border border-slate-300 bg-white px-1.5 py-0.5 font-mono-code text-xs dark:border-slate-600 dark:bg-[#141923]"
                  title="帧间隔 (ms, 0=全速线速突发)"
                />
                <span className="text-slate-500 dark:text-slate-400">ms</span>
                <button
                  type="button"
                  disabled={!running || sendingTaskId === selectedTask.taskId}
                  onClick={() => handleSendRow(selectedTask, burstCount, burstIntervalMs)}
                  className="inline-flex items-center gap-1 rounded bg-indigo-600 px-2.5 py-0.5 font-medium text-white hover:bg-indigo-500 disabled:opacity-45"
                >
                  <Send className="h-3 w-3" />
                  突发发送
                </button>
              </div>
            </div>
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
              {Array.from({ length: channelCount }, (_, ch) => (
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
              {Array.from({ length: channelCount }, (_, ch) => (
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
