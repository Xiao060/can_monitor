import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Database,
  GitCompareArrows,
  LineChart,
  Plus,
  RefreshCw,
  Search,
  Send,
  Sparkles,
  Trash2,
  Upload,
  Wand2,
  X,
} from "lucide-react";
import { canApi, isTauriRuntime } from "../api/canApi";
import { useWorkbench } from "../context/WorkbenchContext";
import type {
  ChannelSuggestionDto,
  DbcMessage,
  DbcSignal,
  EncodedDbcFrameDto,
} from "../types/can";

function formatMsgId(id: number, isExtended: boolean): string {
  return isExtended
    ? `0x${id.toString(16).toUpperCase().padStart(8, "0")}`
    : `0x${id.toString(16).toUpperCase().padStart(3, "0")}`;
}

function defaultSignalValue(sig: DbcSignal): number {
  if (sig.min <= 0 && sig.max >= 0) return 0;
  if (sig.max > sig.min) return sig.min;
  return sig.offset;
}

export function DbcPanel() {
  const {
    status,
    dbcs,
    refreshDbcs,
    loadDemoDbc,
    loadDbcText,
    pickAndLoadDbc,
    removeDbc,
    removeDbcSourceFile,
    setDbcChannel,
    setDbcActive,
    quickAddDbcPlot,
    focusPanel,
    periodicTasks,
    updatePeriodicTasks,
    setErrorMsg,
  } = useWorkbench();

  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [importChannel, setImportChannel] = useState<number | null>(null);
  const [selectedDbId, setSelectedDbId] = useState<string | null>(null);
  const [selectedMsgKey, setSelectedMsgKey] = useState<string | null>(null);
  const [msgSearch, setMsgSearch] = useState("");
  const [arxmlWarnings, setArxmlWarnings] = useState<string[]>([]);

  // ARXML channel <-> cluster suggestion modal state
  const [showMapModal, setShowMapModal] = useState(false);
  const [suggestions, setSuggestions] = useState<ChannelSuggestionDto[]>([]);
  const [draftMap, setDraftMap] = useState<Record<number, string>>({});
  const [mapLoading, setMapLoading] = useState(false);

  const arxmlDbs = useMemo(
    () => dbcs.filter((d) => d.sourceFormat === "arxml"),
    [dbcs]
  );
  const hasArxml = arxmlDbs.length > 0;

  const loadSuggestions = useCallback(async () => {
    if (!isTauriRuntime()) return;
    setMapLoading(true);
    try {
      const list = await canApi.getArxmlChannelSuggestions();
      setSuggestions(list);
      const next: Record<number, string> = {};
      for (const s of list) {
        if (s.assignedDbId) {
          next[s.channel] = s.assignedDbId;
        } else if (s.autoRecommended && s.bestDbId) {
          next[s.channel] = s.bestDbId;
        } else {
          next[s.channel] = "";
        }
      }
      setDraftMap(next);
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setMapLoading(false);
    }
  }, [setErrorMsg]);

  const handleOpenMapModal = () => {
    setShowMapModal(true);
    loadSuggestions();
  };

  const handleAutoMap = async () => {
    if (!isTauriRuntime()) return;
    setMapLoading(true);
    try {
      const res = await canApi.autoMapArxmlChannels();
      setSuggestions(res.suggestions);
      const next: Record<number, string> = {};
      for (const s of res.suggestions) {
        next[s.channel] = s.assignedDbId ?? "";
      }
      setDraftMap(next);
      await refreshDbcs();
      setTxToast(
        res.mappedChannels > 0
          ? `自动匹配完成：已绑定 ${res.mappedChannels} 个通道 (>90% 精确度)`
          : "未检测到精确度 >90% 的通道，可在下拉框手动指定"
      );
      window.setTimeout(() => setTxToast(null), 3500);
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setMapLoading(false);
    }
  };

  const handleApplyMap = async () => {
    if (!isTauriRuntime()) return;
    setMapLoading(true);
    try {
      const clean: Record<number, string> = {};
      for (const [k, v] of Object.entries(draftMap)) {
        if (v) clean[Number(k)] = v;
      }
      const res = await canApi.applyArxmlChannelMap(clean);
      setSuggestions(res.suggestions);
      await refreshDbcs();
      setShowMapModal(false);
      setTxToast(`已应用通道映射（${res.mappedChannels} 个通道）`);
      window.setTimeout(() => setTxToast(null), 3000);
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setMapLoading(false);
    }
  };

  // Interactive signal sender state
  const [sigValues, setSigValues] = useState<Record<string, number>>({});
  const [encodedPreview, setEncodedPreview] = useState<EncodedDbcFrameDto | null>(null);
  const [txChannel, setTxChannel] = useState(0);
  const [txFd, setTxFd] = useState(false);
  const [txBrs, setTxBrs] = useState(false);
  const [txPeriodMs, setTxPeriodMs] = useState(100);
  const [txToast, setTxToast] = useState<string | null>(null);

  // Auto-select first DBC when list changes
  useEffect(() => {
    if (dbcs.length === 0) {
      setSelectedDbId(null);
      setSelectedMsgKey(null);
      return;
    }
    if (!selectedDbId || !dbcs.some((d) => d.dbId === selectedDbId)) {
      setSelectedDbId(dbcs[0].dbId);
    }
  }, [dbcs, selectedDbId]);

  const currentDb = useMemo(
    () => dbcs.find((d) => d.dbId === selectedDbId) ?? null,
    [dbcs, selectedDbId]
  );

  const filteredMessages = useMemo(() => {
    if (!currentDb) return [];
    const q = msgSearch.trim().toLowerCase();
    if (!q) return currentDb.messages;
    return currentDb.messages.filter(
      (m) =>
        m.name.toLowerCase().includes(q) ||
        formatMsgId(m.id, m.isExtended).toLowerCase().includes(q) ||
        m.signals.some((s) => s.name.toLowerCase().includes(q))
    );
  }, [currentDb, msgSearch]);

  const currentMsg: DbcMessage | null = useMemo(() => {
    if (!currentDb) return null;
    if (selectedMsgKey) {
      const found = currentDb.messages.find(
        (m) => `${m.id}:${m.isExtended ? 1 : 0}` === selectedMsgKey
      );
      if (found) return found;
    }
    return filteredMessages[0] ?? currentDb.messages[0] ?? null;
  }, [currentDb, filteredMessages, selectedMsgKey]);

  // Reset signal draft values whenever selected message changes
  useEffect(() => {
    if (!currentMsg) {
      setSigValues({});
      setEncodedPreview(null);
      return;
    }
    const init: Record<string, number> = {};
    for (const s of currentMsg.signals) {
      init[s.name] = defaultSignalValue(s);
    }
    setSigValues(init);
    setTxFd(currentMsg.isFd || currentMsg.dlc > 8);
    setTxBrs(currentMsg.isFd || currentMsg.dlc > 8);
  }, [currentMsg?.id, currentMsg?.isExtended, selectedDbId]);

  // Live preview encoded bytes from Rust backend
  useEffect(() => {
    if (!currentDb || !currentMsg) return;
    let cancelled = false;
    canApi
      .encodeDbcMessage(currentDb.dbId, currentMsg.id, currentMsg.isExtended, sigValues)
      .then((res) => {
        if (!cancelled) setEncodedPreview(res);
      })
      .catch(() => {
        if (!cancelled) setEncodedPreview(null);
      });
    return () => {
      cancelled = true;
    };
  }, [currentDb, currentMsg, sigValues]);

  const handleOpenDbcClick = async () => {
    if (isTauriRuntime()) {
      const res = await pickAndLoadDbc(importChannel);
      if (res) {
        setArxmlWarnings(res.warnings ?? []);
        if (res.format === "arxml") {
          const mapNote =
            res.autoMappedChannels > 0
              ? `，已自动匹配 ${res.autoMappedChannels} 个通道`
              : "";
          setTxToast(
            `已导入 ARXML ${res.fileName}（${res.clusterCount} 个 Cluster${mapNote}）`
          );
        } else {
          setTxToast(`已导入 ${res.fileName} (${res.encoding})`);
        }
        window.setTimeout(() => setTxToast(null), 4000);
      }
      return;
    }
    fileInputRef.current?.click();
  };

  const handleFileImport = async (file: File) => {
    try {
      const text = await file.text();
      await loadDbcText(file.name, importChannel, text);
    } catch (e) {
      setErrorMsg(`读取 DBC 失败: ${String(e)}`);
    }
  };

  const handleSendOnce = async () => {
    if (!currentDb || !currentMsg) return;
    try {
      const enc =
        encodedPreview ??
        (await canApi.encodeDbcMessage(
          currentDb.dbId,
          currentMsg.id,
          currentMsg.isExtended,
          sigValues
        ));
      await canApi.sendFrame({
        channel: txChannel,
        id: enc.id,
        isExtended: enc.isExtended,
        isRemote: false,
        isFd: txFd || enc.isFd || enc.data.length > 8,
        isBrs: (txFd || enc.isFd) && txBrs,
        singleShot: false,
        data: enc.data,
        count: 1,
        intervalMs: 0,
      });
      setTxToast(`已发送 ${currentMsg.name} (${formatMsgId(enc.id, enc.isExtended)})`);
      window.setTimeout(() => setTxToast(null), 2000);
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handleAddPeriodic = async () => {
    if (!currentDb || !currentMsg) return;
    try {
      const enc =
        encodedPreview ??
        (await canApi.encodeDbcMessage(
          currentDb.dbId,
          currentMsg.id,
          currentMsg.isExtended,
          sigValues
        ));
      const newTask = {
        taskId: `dbc-${Date.now()}`,
        name: `DBC:${currentMsg.name}`,
        enabled: true,
        periodMs: Math.max(5, txPeriodMs),
        channel: txChannel,
        id: enc.id,
        isExtended: enc.isExtended,
        isRemote: false,
        isFd: txFd || enc.isFd || enc.data.length > 8,
        isBrs: (txFd || enc.isFd) && txBrs,
        singleShot: false,
        data: enc.data,
      };
      await updatePeriodicTasks([...periodicTasks, newTask]);
      setTxToast(`已加入周期发送 (${newTask.periodMs} ms)`);
      window.setTimeout(() => setTxToast(null), 2200);
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  return (
    <div className="flex h-full flex-col bg-white text-xs text-slate-900 dark:bg-[#141923] dark:text-slate-100">
      {/* Top Toolbar */}
      <div className="flex flex-wrap items-center gap-2 border-b border-slate-300 bg-slate-100 px-3 py-1.5 dark:border-slate-700 dark:bg-[#1b2230]">
        <div className="flex items-center gap-1.5 font-semibold text-slate-900 dark:text-white">
          <Database className="h-3.5 w-3.5 text-teal-600 dark:text-teal-400" />
          DBC / ARXML 数据库与信号发送
        </div>

        <select
          value={importChannel === null ? "all" : String(importChannel)}
          onChange={(e) =>
            setImportChannel(e.target.value === "all" ? null : Number(e.target.value))
          }
          className="rounded border border-slate-300 bg-white px-1.5 py-0.5 text-xs text-slate-900 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
          title="导入数据库绑定的默认通道"
        >
          <option value="all">绑定: 全部通道</option>
          {Array.from({ length: Math.max(4, status?.channelCount ?? 2) }, (_, ch) => (
            <option key={ch} value={String(ch)}>
              仅 CAN{ch}
            </option>
          ))}
        </select>

        <input
          ref={fileInputRef}
          type="file"
          accept=".dbc,.arxml,.txt"
          className="hidden"
          onChange={(e) => {
            const f = e.target.files?.[0];
            if (f) handleFileImport(f);
            e.target.value = "";
          }}
        />
        <button
          type="button"
          onClick={handleOpenDbcClick}
          className="inline-flex items-center gap-1 rounded bg-sky-600 px-2.5 py-1 text-[0.75rem] font-medium text-white hover:bg-sky-500"
          title="导入 .dbc 或 AUTOSAR .arxml / SDB 数据库（自动识别 UTF-8 / UTF-16 / GBK 编码）"
        >
          <Upload className="h-3 w-3" />
          导入 .dbc / .arxml
        </button>

        {hasArxml && (
          <button
            type="button"
            onClick={handleOpenMapModal}
            className="inline-flex items-center gap-1 rounded border border-violet-500/60 bg-violet-500/15 px-2.5 py-1 text-[0.75rem] font-medium text-violet-800 hover:bg-violet-500/25 dark:text-violet-300"
            title="根据当前离线日志或实时总线观测到的 CAN ID 自动推荐并映射 ARXML Cluster 到对应通道"
          >
            <GitCompareArrows className="h-3 w-3" />
            通道↔Cluster 自动匹配
          </button>
        )}

        <button
          type="button"
          onClick={() => loadDemoDbc(importChannel)}
          className="inline-flex items-center gap-1 rounded border border-teal-500/60 bg-teal-500/15 px-2.5 py-1 text-[0.75rem] font-medium text-teal-800 hover:bg-teal-500/25 dark:text-teal-300"
        >
          <Sparkles className="h-3 w-3" />
          加载内置示例 DBC
        </button>

        <span className="ml-auto text-[0.75rem] text-slate-600 dark:text-slate-300">
          支持 DBC + AUTOSAR ARXML/SDB、多总线自动匹配、Intel/Motorola 与 CAN-FD 64B
        </span>
      </div>

      {arxmlWarnings.length > 0 && (
        <div className="flex items-start gap-2 border-b border-amber-500/40 bg-amber-500/10 px-3 py-1.5 text-[0.75rem] text-amber-900 dark:text-amber-200">
          <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-600 dark:text-amber-400" />
          <div className="flex-1 space-y-0.5">
            {arxmlWarnings.map((w, idx) => (
              <div key={idx}>{w}</div>
            ))}
          </div>
          <button
            type="button"
            onClick={() => setArxmlWarnings([])}
            className="rounded p-0.5 hover:bg-amber-500/20"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      {/* Main Content */}
      {dbcs.length === 0 ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-3 p-6 text-center">
          <Database className="h-10 w-10 text-slate-400 dark:text-slate-500" />
          <div className="text-sm font-semibold text-slate-800 dark:text-slate-200">
            尚未加载 DBC / ARXML 数据库
          </div>
          <p className="max-w-md text-xs text-slate-600 dark:text-slate-300">
            导入 Vector `.dbc` 或 AUTOSAR `.arxml` (SDB) 文件，即可在实时监控与离线日志中解码物理值与枚举名称、自动匹配多总线通道、一键绘制曲线，并通过下方交互式面板按信号值组帧发送。
          </p>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={handleOpenDbcClick}
              className="inline-flex items-center gap-1.5 rounded bg-sky-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-sky-500"
            >
              <Upload className="h-3.5 w-3.5" />
              选择本地 .dbc / .arxml 文件
            </button>
            <button
              type="button"
              onClick={() => loadDemoDbc(null)}
              className="inline-flex items-center gap-1.5 rounded bg-teal-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-teal-500"
            >
              <Sparkles className="h-3.5 w-3.5" />
              加载内置示例 DBC（匹配 Mock 流量）
            </button>
          </div>
        </div>
      ) : (
        <div className="grid min-h-0 flex-1 grid-cols-[18.5rem_1fr] divide-x divide-slate-300 dark:divide-slate-700">
          {/* Left: Loaded DBs + Message List */}
          <div className="flex min-h-0 flex-col bg-slate-50 dark:bg-[#171d29]">
            {/* Loaded DB list */}
            <div className="border-b border-slate-300 p-2 dark:border-slate-700">
              <div className="mb-1 flex items-center justify-between text-[0.75rem] font-semibold text-slate-600 dark:text-slate-300">
                <span>已加载数据库 ({dbcs.length})</span>
                {hasArxml && (
                  <button
                    type="button"
                    onClick={() => {
                      const firstFile = arxmlDbs[0]?.sourceFile;
                      if (firstFile) removeDbcSourceFile(firstFile);
                    }}
                    className="text-[0.6875rem] font-normal text-rose-600 hover:underline dark:text-rose-400"
                    title="一次性卸载当前 ARXML 文件的所有 Cluster"
                  >
                    清空 ARXML
                  </button>
                )}
              </div>
              <div className="flex max-h-36 flex-col gap-1 overflow-auto">
                {dbcs.map((db) => {
                  const isArxml = db.sourceFormat === "arxml";
                  const isActive = db.active ?? true;
                  const maxCh = Math.max(isArxml ? 16 : 4, status?.channelCount ?? 2);
                  return (
                    <div
                      key={db.dbId}
                      onClick={() => setSelectedDbId(db.dbId)}
                      className={`flex cursor-pointer items-center gap-1.5 rounded border px-2 py-1 ${
                        db.dbId === selectedDbId
                          ? "border-teal-500 bg-teal-500/15"
                          : "border-slate-300 bg-white hover:bg-slate-100 dark:border-slate-700 dark:bg-[#1c2331] dark:hover:bg-slate-800"
                      } ${!isActive ? "opacity-65" : ""}`}
                    >
                      <input
                        type="checkbox"
                        checked={isActive}
                        onClick={(e) => e.stopPropagation()}
                        onChange={(e) => setDbcActive(db.dbId, e.target.checked)}
                        className="accent-teal-500"
                        title={isActive ? "已启用解码（点击停用）" : "未启用解码（点击启用）"}
                      />
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-1">
                          <span
                            className={`shrink-0 rounded px-1 py-0 text-[0.625rem] font-bold uppercase ${
                              isArxml
                                ? "bg-violet-500/20 text-violet-700 dark:text-violet-300"
                                : "bg-teal-500/20 text-teal-700 dark:text-teal-300"
                            }`}
                          >
                            {isArxml ? "ARXML" : "DBC"}
                          </span>
                          <span className="truncate font-semibold text-slate-900 dark:text-white" title={db.name}>
                            {db.clusterName ?? db.name}
                          </span>
                        </div>
                        <div className="text-[0.6875rem] text-slate-600 dark:text-slate-300">
                          {db.messages.length} 报文
                          {isArxml && db.sourceFile ? ` · ${db.sourceFile}` : ""}
                        </div>
                      </div>
                      <select
                        value={db.channel === null ? "all" : String(db.channel)}
                        onClick={(e) => e.stopPropagation()}
                        onChange={(e) =>
                          setDbcChannel(
                            db.dbId,
                            e.target.value === "all" ? null : Number(e.target.value)
                          )
                        }
                        className="rounded border border-slate-300 bg-white px-1 py-0.5 text-[0.6875rem] dark:border-slate-600 dark:bg-[#141923]"
                      >
                        <option value="all">ALL</option>
                        {Array.from({ length: maxCh }, (_, ch) => (
                          <option key={ch} value={String(ch)}>
                            CAN{ch}
                          </option>
                        ))}
                      </select>
                      <button
                        type="button"
                        onClick={(e) => {
                          e.stopPropagation();
                          removeDbc(db.dbId);
                        }}
                        className="rounded p-1 text-slate-500 hover:bg-rose-500/20 hover:text-rose-500"
                        title="卸载此数据库"
                      >
                        <Trash2 className="h-3 w-3" />
                      </button>
                    </div>
                  );
                })}
              </div>
            </div>

            {/* Message search */}
            <div className="border-b border-slate-300 p-2 dark:border-slate-700">
              <div className="relative flex items-center">
                <Search className="pointer-events-none absolute left-2 h-3 w-3 text-slate-400" />
                <input
                  type="text"
                  placeholder="搜索报文名 / ID / 信号名..."
                  value={msgSearch}
                  onChange={(e) => setMsgSearch(e.target.value)}
                  className="w-full rounded border border-slate-300 bg-white py-1 pr-2 pl-6 text-xs outline-none focus:border-teal-500 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
                />
              </div>
            </div>

            {/* Message list */}
            <div className="min-h-0 flex-1 overflow-auto p-1.5">
              {filteredMessages.map((msg) => {
                const key = `${msg.id}:${msg.isExtended ? 1 : 0}`;
                const active =
                  currentMsg &&
                  currentMsg.id === msg.id &&
                  currentMsg.isExtended === msg.isExtended;
                return (
                  <div
                    key={key}
                    onClick={() => setSelectedMsgKey(key)}
                    className={`mb-1 cursor-pointer rounded border px-2 py-1.5 ${
                      active
                        ? "border-sky-500 bg-sky-500/15"
                        : "border-transparent hover:bg-slate-200/70 dark:hover:bg-slate-800/80"
                    }`}
                  >
                    <div className="flex items-center gap-1.5">
                      <span className="font-mono-code font-bold text-sky-700 dark:text-sky-300">
                        {formatMsgId(msg.id, msg.isExtended)}
                      </span>
                      <span className="truncate font-semibold text-slate-900 dark:text-white">
                        {msg.name}
                      </span>
                      <span className="ml-auto flex items-center gap-1 text-[0.6875rem]">
                        {msg.isFd && (
                          <span className="rounded bg-violet-500/25 px-1 text-violet-800 dark:text-violet-200">
                            FD
                          </span>
                        )}
                        {msg.isExtended && (
                          <span className="rounded bg-slate-500/20 px-1 text-slate-700 dark:text-slate-300">
                            EXT
                          </span>
                        )}
                        <span className="font-mono-code text-slate-600 dark:text-slate-300">
                          {msg.dlc}B
                        </span>
                      </span>
                    </div>
                    <div className="mt-0.5 flex items-center justify-between text-[0.6875rem] text-slate-600 dark:text-slate-400">
                      <span>TX: {msg.transmitter}</span>
                      <span>{msg.signals.length} 个信号</span>
                    </div>
                  </div>
                );
              })}
            </div>
          </div>

          {/* Right: Signal Table & Interactive Signal Sender */}
          <div className="flex min-h-0 flex-col">
            {currentMsg && currentDb ? (
              <>
                <div className="flex flex-wrap items-center gap-2 border-b border-slate-300 bg-slate-100/80 px-3 py-2 dark:border-slate-700 dark:bg-[#1c2331]">
                  <span className="font-mono-code text-sm font-bold text-sky-700 dark:text-sky-300">
                    {formatMsgId(currentMsg.id, currentMsg.isExtended)}
                  </span>
                  <span className="text-sm font-bold text-slate-900 dark:text-white">
                    {currentMsg.name}
                  </span>
                  <span className="rounded bg-slate-200 px-1.5 py-0.5 font-mono-code text-[0.6875rem] text-slate-700 dark:bg-slate-700 dark:text-slate-200">
                    DLC {currentMsg.dlc}B · {currentMsg.isFd ? "CAN-FD" : "CAN 2.0"} ·{" "}
                    {currentMsg.isExtended ? "29-bit EXT" : "11-bit STD"}
                  </span>
                  {currentMsg.comment && (
                    <span className="truncate text-[0.75rem] text-slate-600 dark:text-slate-300">
                      — {currentMsg.comment}
                    </span>
                  )}
                </div>

                {/* Signal Editor List */}
                <div className="min-h-0 flex-1 overflow-auto p-3">
                  <div className="space-y-2">
                    {currentMsg.signals.map((sig) => {
                      const val = sigValues[sig.name] ?? 0;
                      const enumEntries = Object.entries(sig.valueTable);
                      const hasRange =
                        sig.max > sig.min && Number.isFinite(sig.min) && Number.isFinite(sig.max);
                      const step = sig.factor > 0 ? sig.factor : 1;
                      return (
                        <div
                          key={sig.name}
                          className="rounded border border-slate-300 bg-slate-50 px-3 py-2 dark:border-slate-700 dark:bg-[#1b2230]"
                        >
                          <div className="flex flex-wrap items-center gap-2">
                            <span className="font-semibold text-teal-800 dark:text-teal-300">
                              {sig.name}
                            </span>
                            {sig.isMuxSwitch && (
                              <span className="rounded bg-amber-500/25 px-1 text-[0.6875rem] font-bold text-amber-800 dark:text-amber-300">
                                MUX M
                              </span>
                            )}
                            {sig.muxValue !== null && (
                              <span className="rounded bg-indigo-500/25 px-1 text-[0.6875rem] font-bold text-indigo-800 dark:text-indigo-300">
                                m{sig.muxValue}
                              </span>
                            )}
                            <span className="font-mono-code text-[0.6875rem] text-slate-600 dark:text-slate-400">
                              Bit {sig.startBit}|{sig.length}{" "}
                              {sig.isBigEndian ? "Motorola(@0)" : "Intel(@1)"}{" "}
                              {sig.isSigned ? "Signed" : "Unsigned"} · ×{sig.factor} + {sig.offset}
                            </span>
                            <button
                              type="button"
                              onClick={async () => {
                                await quickAddDbcPlot({
                                  msgId: currentMsg.id,
                                  isExtended: currentMsg.isExtended,
                                  msgName: currentMsg.name,
                                  signalName: sig.name,
                                  unit: sig.unit,
                                  channel: currentDb.channel,
                                });
                                focusPanel("plot");
                              }}
                              className="ml-auto inline-flex items-center gap-1 rounded bg-sky-600/20 px-2 py-0.5 text-[0.6875rem] font-medium text-sky-800 hover:bg-sky-600 hover:text-white dark:text-sky-300"
                            >
                              <LineChart className="h-3 w-3" />
                              订阅曲线
                            </button>
                          </div>

                          <div className="mt-1.5 flex flex-wrap items-center gap-2">
                            {enumEntries.length > 0 && (
                              <select
                                value={String(Math.round(val))}
                                onChange={(e) =>
                                  setSigValues((prev) => ({
                                    ...prev,
                                    [sig.name]: Number(e.target.value),
                                  }))
                                }
                                className="rounded border border-slate-300 bg-white px-2 py-1 text-xs dark:border-slate-600 dark:bg-[#141923]"
                              >
                                {enumEntries.map(([k, label]) => (
                                  <option key={k} value={k}>
                                    {k} — {label}
                                  </option>
                                ))}
                              </select>
                            )}

                            <input
                              type="number"
                              step={step}
                              value={Number.isFinite(val) ? val : 0}
                              onChange={(e) =>
                                setSigValues((prev) => ({
                                  ...prev,
                                  [sig.name]: Number(e.target.value),
                                }))
                              }
                              className="w-28 rounded border border-slate-300 bg-white px-2 py-1 font-mono-code text-xs text-slate-900 dark:border-slate-600 dark:bg-[#141923] dark:text-white"
                            />
                            {sig.unit && (
                              <span className="font-mono-code text-[0.75rem] font-semibold text-slate-700 dark:text-slate-300">
                                {sig.unit}
                              </span>
                            )}

                            {hasRange && (
                              <div className="flex min-w-[160px] flex-1 items-center gap-2">
                                <span className="font-mono-code text-[0.6875rem] text-slate-500 dark:text-slate-400">
                                  {sig.min}
                                </span>
                                <input
                                  type="range"
                                  min={sig.min}
                                  max={sig.max}
                                  step={step}
                                  value={Math.min(sig.max, Math.max(sig.min, val))}
                                  onChange={(e) =>
                                    setSigValues((prev) => ({
                                      ...prev,
                                      [sig.name]: Number(e.target.value),
                                    }))
                                  }
                                  className="flex-1 accent-teal-500"
                                />
                                <span className="font-mono-code text-[0.6875rem] text-slate-500 dark:text-slate-400">
                                  {sig.max}
                                </span>
                              </div>
                            )}
                          </div>
                        </div>
                      );
                    })}
                  </div>
                </div>

                {/* Live Hex Preview + Send Controls */}
                <div className="border-t border-slate-300 bg-slate-100 px-3 py-2 dark:border-slate-700 dark:bg-[#1b2230]">
                  <div className="mb-2 flex items-center gap-2 font-mono-code text-[0.75rem]">
                    <span className="font-sans font-semibold text-slate-700 dark:text-slate-200">
                      编码预览 ({encodedPreview?.data.length ?? currentMsg.dlc}B):
                    </span>
                    <span className="flex-1 select-text truncate rounded border border-slate-300 bg-white px-2 py-0.5 text-slate-950 dark:border-slate-600 dark:bg-[#141923] dark:text-emerald-300">
                      {encodedPreview
                        ? encodedPreview.data
                            .map((b) => b.toString(16).toUpperCase().padStart(2, "0"))
                            .join(" ")
                        : "--"}
                    </span>
                  </div>

                  <div className="flex flex-wrap items-center gap-2">
                    <select
                      value={txChannel}
                      onChange={(e) => setTxChannel(Number(e.target.value))}
                      className="rounded border border-slate-300 bg-white px-2 py-1 text-xs dark:border-slate-600 dark:bg-[#141923]"
                    >
                      {Array.from({ length: Math.max(2, status?.channelCount ?? 2) }, (_, ch) => (
                        <option key={ch} value={ch}>
                          CAN{ch}
                        </option>
                      ))}
                    </select>

                    <label className="flex cursor-pointer items-center gap-1 text-xs">
                      <input
                        type="checkbox"
                        checked={txFd}
                        onChange={(e) => {
                          setTxFd(e.target.checked);
                          if (!e.target.checked) setTxBrs(false);
                        }}
                        className="accent-violet-500"
                      />
                      CAN-FD
                    </label>

                    <label className="flex cursor-pointer items-center gap-1 text-xs">
                      <input
                        type="checkbox"
                        checked={txBrs}
                        disabled={!txFd}
                        onChange={(e) => setTxBrs(e.target.checked)}
                        className="accent-amber-500"
                      />
                      BRS
                    </label>

                    <button
                      type="button"
                      disabled={!status?.running}
                      onClick={handleSendOnce}
                      className="inline-flex items-center gap-1 rounded bg-emerald-600 px-3 py-1 text-xs font-medium text-white hover:bg-emerald-500 disabled:opacity-40"
                    >
                      <Send className="h-3 w-3" />
                      立即发送 1 帧
                    </button>

                    <div className="flex items-center gap-1 border-l border-slate-300 pl-2 dark:border-slate-600">
                      <input
                        type="number"
                        min={5}
                        max={60000}
                        value={txPeriodMs}
                        onChange={(e) => setTxPeriodMs(Math.max(5, Number(e.target.value)))}
                        className="w-16 rounded border border-slate-300 bg-white px-1.5 py-1 font-mono-code text-xs dark:border-slate-600 dark:bg-[#141923]"
                      />
                      <span className="text-[0.75rem] text-slate-600 dark:text-slate-300">ms</span>
                      <button
                        type="button"
                        onClick={handleAddPeriodic}
                        className="inline-flex items-center gap-1 rounded bg-sky-600 px-2.5 py-1 text-xs font-medium text-white hover:bg-sky-500"
                      >
                        <Plus className="h-3 w-3" />
                        加入周期发送
                      </button>
                    </div>

                    {txToast && (
                      <span className="ml-auto font-medium text-emerald-700 dark:text-emerald-300">
                        {txToast}
                      </span>
                    )}
                  </div>
                </div>
              </>
            ) : (
              <div className="flex flex-1 items-center justify-center text-slate-500">
                请在左侧选择一条报文
              </div>
            )}
          </div>
        </div>
      )}

      {/* ARXML Channel <-> Cluster Suggestion Modal */}
      {showMapModal && (
        <div
          onClick={() => setShowMapModal(false)}
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4"
        >
          <div
            onClick={(e) => e.stopPropagation()}
            className="flex max-h-[82vh] w-full max-w-3xl flex-col rounded-lg border border-slate-300 bg-white p-4 text-xs shadow-xl dark:border-slate-600 dark:bg-[#1b2230]"
          >
            <div className="mb-2 flex items-center justify-between">
              <div className="flex items-center gap-2 font-bold text-slate-900 dark:text-white">
                <GitCompareArrows className="h-4 w-4 text-violet-500" />
                ARXML 通道 ↔ CAN Cluster 自动匹配推荐
              </div>
              <button
                type="button"
                onClick={() => setShowMapModal(false)}
                className="rounded p-1 hover:bg-slate-200 dark:hover:bg-slate-700"
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <p className="mb-3 text-[0.75rem] text-slate-600 dark:text-slate-300">
              基于当前离线日志（或实时监控缓存）中各通道观测到的 CAN ID，与 ARXML 各 Cluster 计算 F1 Score、覆盖率 (Coverage) 与精确度 (Precision)。精确度 &gt; 90% 的通道会自动推荐绑定。
            </p>

            <div className="min-h-0 flex-1 overflow-auto rounded border border-slate-300 dark:border-slate-700">
              {suggestions.length === 0 ? (
                <div className="p-6 text-center text-slate-500 dark:text-slate-400">
                  {mapLoading
                    ? "正在分析通道 CAN ID..."
                    : "当前尚未观测到任何 CAN 报文（请先在「实时监控」中导入 .blf/.asc 日志或启动总线采集，再点击刷新）"}
                </div>
              ) : (
                <table className="w-full border-collapse text-left font-mono-code text-[0.75rem]">
                  <thead>
                    <tr className="border-b border-slate-300 bg-slate-100 font-sans text-[0.72rem] text-slate-700 dark:border-slate-700 dark:bg-[#141923] dark:text-slate-300">
                      <th className="px-2.5 py-1.5">通道</th>
                      <th className="px-2.5 py-1.5">观测 ID 数</th>
                      <th className="px-2.5 py-1.5">绑定 Cluster</th>
                      <th className="px-2.5 py-1.5 text-right">Score</th>
                      <th className="px-2.5 py-1.5 text-right">Coverage</th>
                      <th className="px-2.5 py-1.5 text-right">Precision</th>
                    </tr>
                  </thead>
                  <tbody>
                    {suggestions.map((s) => {
                      const chosenId = draftMap[s.channel] ?? "";
                      const chosenOpt = s.candidates.find((c) => c.dbId === chosenId);
                      const score = chosenOpt?.score ?? 0;
                      const cov = chosenOpt?.coverage ?? 0;
                      const prec = chosenOpt?.precision ?? 0;
                      return (
                        <tr
                          key={s.channel}
                          className="border-b border-slate-200 last:border-b-0 dark:border-slate-700/70"
                        >
                          <td className="px-2.5 py-1.5 font-bold text-sky-700 dark:text-sky-300">
                            CAN{s.channel}
                          </td>
                          <td className="px-2.5 py-1.5 text-slate-700 dark:text-slate-200">
                            {s.observedIds}
                          </td>
                          <td className="px-2.5 py-1.5">
                            <select
                              value={chosenId}
                              onChange={(e) =>
                                setDraftMap((prev) => ({
                                  ...prev,
                                  [s.channel]: e.target.value,
                                }))
                              }
                              className="w-full max-w-[260px] rounded border border-slate-300 bg-white px-2 py-0.5 font-sans text-xs text-slate-900 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
                            >
                              <option value="">（不映射）</option>
                              {s.candidates.map((c) => (
                                <option key={c.dbId} value={c.dbId}>
                                  {c.clusterName} ({c.messageCount} 帧 · P {(c.precision * 100).toFixed(0)}%)
                                </option>
                              ))}
                            </select>
                          </td>
                          <td className="px-2.5 py-1.5 text-right">
                            {(score * 100).toFixed(1)}%
                          </td>
                          <td className="px-2.5 py-1.5 text-right">
                            {(cov * 100).toFixed(1)}%
                          </td>
                          <td
                            className={`px-2.5 py-1.5 text-right font-semibold ${
                              prec > 0.9
                                ? "text-emerald-600 dark:text-emerald-400"
                                : prec > 0.5
                                  ? "text-amber-600 dark:text-amber-300"
                                  : "text-slate-500"
                            }`}
                          >
                            {(prec * 100).toFixed(1)}%
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              )}
            </div>

            <div className="mt-3 flex flex-wrap items-center gap-2">
              <button
                type="button"
                disabled={mapLoading}
                onClick={loadSuggestions}
                className="inline-flex items-center gap-1 rounded border border-slate-300 px-2.5 py-1 text-slate-800 hover:bg-slate-100 dark:border-slate-600 dark:text-slate-200 dark:hover:bg-slate-700"
              >
                <RefreshCw className="h-3 w-3" />
                刷新观测通道
              </button>
              <button
                type="button"
                disabled={mapLoading || suggestions.length === 0}
                onClick={handleAutoMap}
                className="inline-flex items-center gap-1 rounded border border-emerald-500/60 bg-emerald-500/15 px-2.5 py-1 font-medium text-emerald-800 hover:bg-emerald-500/25 disabled:opacity-45 dark:text-emerald-300"
              >
                <Wand2 className="h-3 w-3" />
                自动匹配 (&gt;90%)
              </button>
              <div className="ml-auto flex items-center gap-2">
                <button
                  type="button"
                  onClick={() => setShowMapModal(false)}
                  className="rounded border border-slate-300 px-3 py-1 text-slate-700 hover:bg-slate-100 dark:border-slate-600 dark:text-slate-200 dark:hover:bg-slate-700"
                >
                  取消
                </button>
                <button
                  type="button"
                  disabled={mapLoading || suggestions.length === 0}
                  onClick={handleApplyMap}
                  className="rounded bg-violet-600 px-3 py-1 font-medium text-white hover:bg-violet-500 disabled:opacity-45"
                >
                  应用所选映射
                </button>
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
