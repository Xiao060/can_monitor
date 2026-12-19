import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  ArrowDownToLine,
  ChevronDown,
  ChevronRight,
  ChevronUp,
  Database,
  Download,
  Filter,
  Highlighter,
  Layers,
  LineChart,
  List,
  Pause,
  Play,
  Search,
  Trash2,
} from "lucide-react";
import { canApi, isTauriRuntime } from "../api/canApi";
import { useWorkbench } from "../context/WorkbenchContext";
import type {
  DecodedMessageDto,
  FrameDirection,
  FrameKindFilter,
  LogFormat,
  MergeRowDto,
  TraceFilter,
  TraceRowDto,
} from "../types/can";

const BASE_ROW_HEIGHT = 26;
const OVERSCAN = 15;
const CHANGE_FLASH_MS = 700;

function formatTimestamp(tsUs: number): string {
  const sec = Math.floor(tsUs / 1_000_000);
  const ms = Math.floor((tsUs % 1_000_000) / 1_000);
  const us = tsUs % 1_000;
  return `${String(sec).padStart(4, "0")}.${String(ms).padStart(3, "0")}.${String(us).padStart(3, "0")}`;
}

function formatDelta(deltaUs: number): string {
  return `${(deltaUs / 1000).toFixed(3)} ms`;
}

function formatHexGrouped(data: number[]): string {
  if (data.length === 0) return "";
  let out = "";
  for (let i = 0; i < data.length; i++) {
    if (i > 0) out += i % 8 === 0 ? "   " : " ";
    out += data[i].toString(16).toUpperCase().padStart(2, "0");
  }
  return out;
}

function formatAscii(data: number[]): string {
  return data
    .map((b) => (b >= 0x20 && b <= 0x7e ? String.fromCharCode(b) : "."))
    .join("");
}

function formatId(id: number, isExtended: boolean): string {
  return isExtended
    ? `0x${id.toString(16).toUpperCase().padStart(8, "0")}`
    : `0x${id.toString(16).toUpperCase().padStart(3, "0")}`;
}

export function TracePanel() {
  const {
    status,
    autoScroll,
    setAutoScroll,
    paused,
    setPaused,
    clearTrace,
    dbcs,
    loadDemoDbc,
    quickAddDbcPlot,
    focusPanel,
    fontScale,
    setErrorMsg,
  } = useWorkbench();

  const rowHeight = Math.round(BASE_ROW_HEIGHT * fontScale);

  const [viewMode, setViewMode] = useState<"trace" | "merge">("trace");
  const [showDbc, setShowDbc] = useState(true);
  const [expandedMergeKeys, setExpandedMergeKeys] = useState<Set<string>>(() => new Set());
  const [chFilter, setChFilter] = useState<number | null>(null);
  const [dirFilter, setDirFilter] = useState<FrameDirection | null>(null);
  const [kindFilter, setKindFilter] = useState<FrameKindFilter>("All");
  const [idQuery, setIdQuery] = useState("");
  const [idExclude, setIdExclude] = useState(false);
  const [dataPattern, setDataPattern] = useState("");
  const [highlightQuery, setHighlightQuery] = useState("");
  const [tsMode, setTsMode] = useState<"rel" | "delta">("rel");

  // Trace mode state
  const [selectedSeq, setSelectedSeq] = useState<number | null>(null);
  const [totalRows, setTotalRows] = useState(0);
  const [totalUnfiltered, setTotalUnfiltered] = useState(0);
  const [windowStart, setWindowStart] = useState(0);
  const [rows, setRows] = useState<TraceRowDto[]>([]);

  // Merge mode state
  const [mergeRows, setMergeRows] = useState<MergeRowDto[]>([]);
  const [selectedMergeKey, setSelectedMergeKey] = useState<string | null>(null);
  const [renderNow, setRenderNow] = useState(() => Date.now());
  const prevEpochsRef = useRef<Map<string, number[]>>(new Map());
  const flashTimesRef = useRef<Map<string, number[]>>(new Map());

  // Export popover state
  const [exportOpen, setExportOpen] = useState(false);
  const [exportFilteredOnly, setExportFilteredOnly] = useState(true);
  const [exportIncludeDbc, setExportIncludeDbc] = useState(true);
  const [exporting, setExporting] = useState(false);
  const [exportNotice, setExportNotice] = useState<string | null>(null);
  const exportMenuRef = useRef<HTMLDivElement | null>(null);

  const scrollRef = useRef<HTMLDivElement | null>(null);
  const inflightRef = useRef(false);

  const filter = useMemo<TraceFilter>(
    () => ({
      channel: chFilter,
      direction: dirFilter,
      frameKind: kindFilter,
      idQuery: idQuery.trim() ? idQuery.trim() : null,
      idExclude,
      dataPattern: dataPattern.trim() ? dataPattern.trim() : null,
    }),
    [chFilter, dirFilter, kindFilter, idQuery, idExclude, dataPattern]
  );

  const virtualizer = useVirtualizer({
    count: viewMode === "trace" ? totalRows : 0,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => rowHeight,
    overscan: OVERSCAN,
  });

  useEffect(() => {
    virtualizer.measure();
  }, [rowHeight, virtualizer]);

  useEffect(() => {
    if (!exportOpen) return;
    const onDocDown = (e: MouseEvent) => {
      if (exportMenuRef.current && !exportMenuRef.current.contains(e.target as Node)) {
        setExportOpen(false);
      }
    };
    document.addEventListener("mousedown", onDocDown);
    return () => document.removeEventListener("mousedown", onDocDown);
  }, [exportOpen]);

  const hasActiveFilter =
    chFilter !== null ||
    dirFilter !== null ||
    kindFilter !== "All" ||
    idQuery.trim().length > 0 ||
    dataPattern.trim().length > 0;
  const storedTotal = Math.max(totalUnfiltered, status?.totalStored ?? 0);

  const handleExportTrace = async (fmt: LogFormat) => {
    if (!isTauriRuntime() || exporting) return;
    setExporting(true);
    setExportOpen(false);
    try {
      const res = await canApi.exportTraceDialog(
        fmt,
        exportFilteredOnly && hasActiveFilter ? filter : null,
        exportIncludeDbc && dbcs.length > 0,
      );
      if (res) {
        setExportNotice(`已导出 ${res.framesWritten.toLocaleString()} 帧 (.${res.format})`);
        window.setTimeout(() => setExportNotice(null), 4000);
      }
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setExporting(false);
    }
  };

  const toggleMergeExpand = (key: string) => {
    setExpandedMergeKeys((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  };

  const handlePlotSignal = async (
    msgId: number,
    isExtended: boolean,
    channel: number,
    decoded: DecodedMessageDto,
    sigName: string,
    unit: string
  ) => {
    await quickAddDbcPlot({
      msgId,
      isExtended,
      msgName: decoded.messageName,
      signalName: sigName,
      unit,
      channel,
    });
    focusPanel("plot");
  };

  const virtualItems = virtualizer.getVirtualItems();
  const visibleStart = virtualItems.length > 0 ? virtualItems[0].index : 0;
  const visibleCount = Math.max(virtualItems.length + 20, 60);

  const fetchViewport = useCallback(
    async (forceTail: boolean) => {
      if (!isTauriRuntime() || inflightRef.current) return;
      inflightRef.current = true;
      try {
        if (viewMode === "merge") {
          const snap = await canApi.getMergeRows(filter);
          const now = Date.now();
          for (const r of snap.rows) {
            const prevEp = prevEpochsRef.current.get(r.key);
            const flashArr =
              flashTimesRef.current.get(r.key) ?? new Array<number>(64).fill(0);
            if (prevEp) {
              for (let i = 0; i < r.byteEpochs.length; i++) {
                if (r.byteEpochs[i] > 0 && r.byteEpochs[i] !== (prevEp[i] ?? 0)) {
                  flashArr[i] = now;
                }
              }
            }
            prevEpochsRef.current.set(r.key, [...r.byteEpochs]);
            flashTimesRef.current.set(r.key, flashArr);
          }
          setMergeRows(snap.rows);
          setRenderNow(now);
        } else {
          const count = Math.min(visibleCount, 250);
          let reqStart = visibleStart;
          if (forceTail) {
            const estimatedTotal = status?.totalStored ?? totalRows;
            reqStart = Math.max(0, estimatedTotal - count);
          }
          let win = await canApi.getTraceWindow(reqStart, count, filter);
          if (forceTail && win.total > 0 && win.start + win.rows.length < win.total) {
            const tailStart = Math.max(0, win.total - count);
            win = await canApi.getTraceWindow(tailStart, count, filter);
          }
          setTotalRows(win.total);
          setTotalUnfiltered(win.totalUnfiltered);
          setWindowStart(win.start);
          setRows(win.rows);
        }
      } catch {
        // Ignore transient IPC error
      } finally {
        inflightRef.current = false;
      }
    },
    [filter, status?.totalStored, totalRows, viewMode, visibleCount, visibleStart]
  );

  useEffect(() => {
    if (!isTauriRuntime()) return;
    fetchViewport(viewMode === "trace" && autoScroll && !paused);
    if (paused) return;
    const ms = status?.running ? 40 : 350;
    const timer = window.setInterval(() => {
      fetchViewport(viewMode === "trace" && autoScroll);
    }, ms);
    return () => window.clearInterval(timer);
  }, [autoScroll, fetchViewport, paused, status?.running, viewMode]);

  useEffect(() => {
    fetchViewport(false);
  }, [visibleStart, filter, viewMode, fetchViewport]);

  useEffect(() => {
    if (viewMode === "trace" && autoScroll && !paused && totalRows > 0) {
      const el = scrollRef.current;
      if (el) el.scrollTop = el.scrollHeight;
    }
  }, [autoScroll, paused, totalRows, viewMode]);

  const handleUserWheel = () => {
    if (viewMode !== "trace") return;
    const el = scrollRef.current;
    if (!el) return;
    const nearBottom = el.scrollHeight - el.scrollTop - el.clientHeight < rowHeight * 3;
    if (!nearBottom && autoScroll) {
      setAutoScroll(false);
    }
  };

  const normalizedHighlight = highlightQuery.trim().replace(/^0x/i, "").toUpperCase();
  const isHighlighted = (id: number, isExtended: boolean, data: number[]) => {
    if (!normalizedHighlight) return false;
    const idStr = formatId(id, isExtended).toUpperCase();
    if (idStr.includes(normalizedHighlight)) return true;
    return formatHexGrouped(data).includes(normalizedHighlight);
  };

  const jumpHighlight = (dir: -1 | 1) => {
    if (!normalizedHighlight) return;
    if (viewMode === "trace") {
      const matched = rows.filter((r) => isHighlighted(r.id, r.isExtended, r.data));
      if (matched.length === 0) return;
      const curIdx = matched.findIndex((r) => r.seq === selectedSeq);
      const nextIdx =
        curIdx < 0
          ? dir > 0
            ? 0
            : matched.length - 1
          : (curIdx + dir + matched.length) % matched.length;
      setAutoScroll(false);
      setSelectedSeq(matched[nextIdx].seq);
      const rowPos = rows.indexOf(matched[nextIdx]);
      if (rowPos >= 0) {
        virtualizer.scrollToIndex(windowStart + rowPos, { align: "center" });
      }
    } else {
      const matched = mergeRows.filter((r) => isHighlighted(r.id, r.isExtended, r.data));
      if (matched.length === 0) return;
      const curIdx = matched.findIndex((r) => r.key === selectedMergeKey);
      const nextIdx =
        curIdx < 0
          ? dir > 0
            ? 0
            : matched.length - 1
          : (curIdx + dir + matched.length) % matched.length;
      setSelectedMergeKey(matched[nextIdx].key);
    }
  };

  const selectedTraceRow = useMemo(
    () => rows.find((r) => r.seq === selectedSeq) ?? null,
    [rows, selectedSeq]
  );
  const selectedMergeRow = useMemo(
    () => mergeRows.find((r) => r.key === selectedMergeKey) ?? null,
    [mergeRows, selectedMergeKey]
  );

  return (
    <div className="flex h-full flex-col bg-white text-xs text-slate-900 dark:bg-[#141923] dark:text-slate-100">
      {/* Row 1: Mode Switch + Primary Filters + Actions */}
      <div className="flex flex-wrap items-center gap-1.5 border-b border-slate-300 bg-slate-100 px-2.5 py-1.5 dark:border-slate-700 dark:bg-[#1b2230]">
        {/* Trace / Merge Toggle */}
        <div className="flex overflow-hidden rounded border border-slate-300 dark:border-slate-600">
          <button
            type="button"
            onClick={() => setViewMode("trace")}
            className={`inline-flex items-center gap-1 px-2 py-0.5 text-[0.75rem] font-medium ${
              viewMode === "trace"
                ? "bg-sky-600 text-white"
                : "bg-white text-slate-800 hover:bg-slate-200 dark:bg-[#253044] dark:text-slate-100 dark:hover:bg-slate-700"
            }`}
          >
            <List className="h-3 w-3" />
            滚动
          </button>
          <button
            type="button"
            onClick={() => setViewMode("merge")}
            className={`inline-flex items-center gap-1 px-2 py-0.5 text-[0.75rem] font-medium ${
              viewMode === "merge"
                ? "bg-sky-600 text-white"
                : "bg-white text-slate-800 hover:bg-slate-200 dark:bg-[#253044] dark:text-slate-100 dark:hover:bg-slate-700"
            }`}
          >
            <Layers className="h-3 w-3" />
            合并
          </button>
        </div>

        <Filter className="ml-1 h-3.5 w-3.5 text-slate-600 dark:text-slate-300" />
        <select
          value={chFilter === null ? "all" : String(chFilter)}
          onChange={(e) => setChFilter(e.target.value === "all" ? null : Number(e.target.value))}
          className="rounded border border-slate-300 bg-white px-1.5 py-0.5 text-xs text-slate-900 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
        >
          <option value="all">全部通道</option>
          {Array.from({ length: Math.max(2, status?.channelCount ?? 2) }, (_, ch) => (
            <option key={ch} value={String(ch)}>
              CAN{ch}
            </option>
          ))}
        </select>

        <select
          value={dirFilter ?? "all"}
          onChange={(e) =>
            setDirFilter(e.target.value === "all" ? null : (e.target.value as FrameDirection))
          }
          className="rounded border border-slate-300 bg-white px-1.5 py-0.5 text-xs text-slate-900 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
        >
          <option value="all">TX + RX</option>
          <option value="Rx">仅 RX</option>
          <option value="Tx">仅 TX</option>
        </select>

        <select
          value={kindFilter}
          onChange={(e) => setKindFilter(e.target.value as FrameKindFilter)}
          className="rounded border border-slate-300 bg-white px-1.5 py-0.5 text-xs text-slate-900 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
        >
          <option value="All">全部帧型</option>
          <option value="Can20">经典 CAN</option>
          <option value="CanFd">CAN-FD</option>
          <option value="BrsOnly">仅 BRS</option>
          <option value="ExtendedOnly">仅扩展帧</option>
          <option value="RemoteOnly">仅远程帧</option>
        </select>

        <div className="relative flex items-center">
          <Search className="pointer-events-none absolute left-2 h-3 w-3 text-slate-500 dark:text-slate-300" />
          <input
            type="text"
            placeholder="ID / 区间 (100-1FF, 321)"
            value={idQuery}
            onChange={(e) => setIdQuery(e.target.value)}
            className="w-40 rounded border border-slate-300 bg-white py-0.5 pr-2 pl-6 font-mono-code text-xs text-slate-900 placeholder:text-slate-400 outline-none focus:border-sky-500 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
          />
        </div>

        <label
          className="flex cursor-pointer items-center gap-1 text-[0.75rem] text-slate-700 dark:text-slate-200"
          title="勾选后排除匹配的 ID（黑名单过滤）"
        >
          <input
            type="checkbox"
            checked={idExclude}
            onChange={(e) => setIdExclude(e.target.checked)}
            className="accent-rose-500"
          />
          排除
        </label>

        <input
          type="text"
          placeholder="载荷匹配 (如 55 ?? AA)"
          value={dataPattern}
          onChange={(e) => setDataPattern(e.target.value)}
          className="w-36 rounded border border-slate-300 bg-white px-2 py-0.5 font-mono-code text-xs uppercase text-slate-900 placeholder:text-slate-400 outline-none focus:border-sky-500 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
        />

        <div className="relative flex items-center gap-0.5">
          <div className="relative flex items-center">
            <Highlighter className="pointer-events-none absolute left-2 h-3 w-3 text-amber-500" />
            <input
              type="text"
              placeholder="高亮关键字"
              value={highlightQuery}
              onChange={(e) => setHighlightQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") jumpHighlight(e.shiftKey ? -1 : 1);
              }}
              className="w-28 rounded border border-slate-300 bg-white py-0.5 pr-2 pl-6 font-mono-code text-xs uppercase text-slate-900 placeholder:text-slate-400 outline-none focus:border-amber-500 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
            />
          </div>
          {normalizedHighlight && (
            <>
              <button
                type="button"
                onClick={() => jumpHighlight(-1)}
                className="rounded border border-slate-300 bg-white p-0.5 text-slate-700 hover:bg-amber-500/20 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-200"
                title="上一个高亮匹配 (Shift+Enter)"
              >
                <ChevronUp className="h-3.5 w-3.5" />
              </button>
              <button
                type="button"
                onClick={() => jumpHighlight(1)}
                className="rounded border border-slate-300 bg-white p-0.5 text-slate-700 hover:bg-amber-500/20 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-200"
                title="下一个高亮匹配 (Enter)"
              >
                <ChevronDown className="h-3.5 w-3.5" />
              </button>
            </>
          )}
        </div>

        <div className="ml-auto flex items-center gap-1.5">
          {dbcs.length === 0 ? (
            <button
              type="button"
              onClick={() => loadDemoDbc(null)}
              className="inline-flex items-center gap-1 rounded border border-teal-500/50 bg-teal-500/15 px-2 py-0.5 text-[0.75rem] font-medium text-teal-800 hover:bg-teal-500/25 dark:text-teal-300"
              title="一键加载内置示例 DBC（匹配 0x100 / 0x181 / 0x18FEF100）"
            >
              <Database className="h-3 w-3" />
              示例DBC
            </button>
          ) : (
            <button
              type="button"
              onClick={() => setShowDbc((v) => !v)}
              className={`inline-flex items-center gap-1 rounded px-2 py-0.5 text-[0.75rem] font-medium ${
                showDbc
                  ? "bg-teal-600 text-white"
                  : "border border-slate-300 bg-white text-slate-800 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100"
              }`}
              title={`已加载 ${dbcs.length} 个 DBC 数据库`}
            >
              <Database className="h-3 w-3" />
              DBC ({dbcs.length})
            </button>
          )}

          {viewMode === "trace" && (
            <button
              type="button"
              onClick={() => setTsMode((m) => (m === "rel" ? "delta" : "rel"))}
              className="rounded border border-slate-300 bg-white px-2 py-0.5 text-[0.75rem] text-slate-800 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100 dark:hover:bg-slate-700"
            >
              {tsMode === "rel" ? "相对时间" : "增量 Δt"}
            </button>
          )}

          <span className="font-mono-code text-[0.75rem] text-slate-700 dark:text-slate-200">
            {viewMode === "trace"
              ? `${totalRows.toLocaleString()} / ${totalUnfiltered.toLocaleString()}`
              : `${mergeRows.length} 组`}
          </span>

          {viewMode === "trace" && (
            <button
              type="button"
              onClick={() => setAutoScroll((v) => !v)}
              className={`inline-flex items-center gap-1 rounded px-2 py-0.5 text-[0.75rem] font-medium ${
                autoScroll
                  ? "bg-sky-600 text-white"
                  : "border border-slate-300 bg-white text-slate-800 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100 dark:hover:bg-slate-700"
              }`}
            >
              <ArrowDownToLine className="h-3 w-3" />
              跟随
            </button>
          )}

          <button
            type="button"
            onClick={() => setPaused((v) => !v)}
            className={`inline-flex items-center gap-1 rounded px-2 py-0.5 text-[0.75rem] font-medium ${
              paused
                ? "bg-amber-600 text-white"
                : "border border-slate-300 bg-white text-slate-800 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100 dark:hover:bg-slate-700"
            }`}
          >
            {paused ? <Play className="h-3 w-3" /> : <Pause className="h-3 w-3" />}
            {paused ? "继续" : "暂停"}
          </button>

          {exportNotice && (
            <span className="rounded bg-emerald-500/15 px-2 py-0.5 text-[0.72rem] font-medium text-emerald-700 dark:text-emerald-300">
              {exportNotice}
            </span>
          )}

          <div ref={exportMenuRef} className="relative">
            <button
              type="button"
              disabled={exporting || storedTotal === 0}
              onClick={() => setExportOpen((v) => !v)}
              className="inline-flex items-center gap-1 rounded border border-emerald-500/50 bg-emerald-500/10 px-2 py-0.5 text-[0.75rem] font-medium text-emerald-800 hover:bg-emerald-500/20 disabled:cursor-not-allowed disabled:opacity-45 dark:text-emerald-300"
              title="将当前已抓取的监控报文导出为 .asc / .csv / .zlog"
            >
              <Download className="h-3 w-3" />
              {exporting ? "导出中..." : "导出"}
            </button>
            {exportOpen && (
              <div className="absolute right-0 top-full z-40 mt-1 w-56 rounded-md border border-slate-300 bg-white p-2 text-xs shadow-lg dark:border-slate-600 dark:bg-[#1b2230]">
                <div className="mb-1.5 border-b border-slate-200 pb-1.5 dark:border-slate-700">
                  <div className="mb-1 text-[0.72rem] font-semibold text-slate-600 dark:text-slate-300">
                    导出当前监控缓存
                  </div>
                  {hasActiveFilter && (
                    <label className="flex cursor-pointer items-center gap-1.5 py-0.5 text-[0.75rem] text-slate-700 dark:text-slate-200">
                      <input
                        type="checkbox"
                        checked={exportFilteredOnly}
                        onChange={(e) => setExportFilteredOnly(e.target.checked)}
                        className="accent-sky-500"
                      />
                      <span>
                        仅导出当前过滤（{totalRows.toLocaleString()} / {storedTotal.toLocaleString()}）
                      </span>
                    </label>
                  )}
                  {dbcs.length > 0 && (
                    <label className="flex cursor-pointer items-center gap-1.5 py-0.5 text-[0.75rem] text-slate-700 dark:text-slate-200">
                      <input
                        type="checkbox"
                        checked={exportIncludeDbc}
                        onChange={(e) => setExportIncludeDbc(e.target.checked)}
                        className="accent-teal-500"
                      />
                      <span>CSV 附带 DBC 解码列</span>
                    </label>
                  )}
                </div>
                <div className="flex flex-col gap-1">
                  <button
                    type="button"
                    onClick={() => handleExportTrace("asc")}
                    className="flex items-center justify-between rounded px-2 py-1 text-left text-slate-800 hover:bg-sky-500/15 hover:text-sky-700 dark:text-slate-100 dark:hover:text-sky-300"
                  >
                    <span>Vector ASCII</span>
                    <span className="font-mono-code text-[0.7rem] text-slate-500 dark:text-slate-400">
                      .asc
                    </span>
                  </button>
                  <button
                    type="button"
                    onClick={() => handleExportTrace("csv")}
                    className="flex items-center justify-between rounded px-2 py-1 text-left text-slate-800 hover:bg-sky-500/15 hover:text-sky-700 dark:text-slate-100 dark:hover:text-sky-300"
                  >
                    <span>通用表格{dbcs.length > 0 && exportIncludeDbc ? " (含DBC)" : ""}</span>
                    <span className="font-mono-code text-[0.7rem] text-slate-500 dark:text-slate-400">
                      .csv
                    </span>
                  </button>
                  <button
                    type="button"
                    onClick={() => handleExportTrace("zlog")}
                    className="flex items-center justify-between rounded px-2 py-1 text-left text-slate-800 hover:bg-sky-500/15 hover:text-sky-700 dark:text-slate-100 dark:hover:text-sky-300"
                  >
                    <span>高速二进制日志</span>
                    <span className="font-mono-code text-[0.7rem] text-slate-500 dark:text-slate-400">
                      .zlog
                    </span>
                  </button>
                </div>
              </div>
            )}
          </div>

          <button
            type="button"
            onClick={() => {
              clearTrace();
              setTotalRows(0);
              setTotalUnfiltered(0);
              setRows([]);
              setMergeRows([]);
              prevEpochsRef.current.clear();
              flashTimesRef.current.clear();
            }}
            className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2 py-0.5 text-[0.75rem] text-slate-800 hover:bg-rose-50 hover:text-rose-700 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100 dark:hover:bg-rose-950/60 dark:hover:text-rose-300"
          >
            <Trash2 className="h-3 w-3" />
            清空
          </button>
        </div>
      </div>

      {/* Table Header */}
      {viewMode === "trace" ? (
        <div className="grid grid-cols-[4.5rem_7.25rem_3.75rem_2.8rem_6.5rem_7.8rem_2.8rem_1fr_13.5rem] items-center border-b border-slate-300 bg-slate-200/80 px-2 py-1 text-[0.75rem] font-semibold text-slate-800 dark:border-slate-700 dark:bg-[#20293a] dark:text-slate-200">
          <span>序号</span>
          <span>{tsMode === "rel" ? "时间戳 (s.ms.us)" : "增量 Δt"}</span>
          <span>通道</span>
          <span>方向</span>
          <span>帧 ID (Hex)</span>
          <span>属性</span>
          <span className="pr-2 text-right">长度</span>
          <span>数据 (Hex · 8B 分组)</span>
          <span>{showDbc && dbcs.length > 0 ? "DBC 解码 / ASCII" : "ASCII"}</span>
        </div>
      ) : (
        <div className="grid grid-cols-[1.6rem_3.75rem_2.8rem_6.5rem_7.8rem_2.8rem_4.8rem_6.2rem_1fr_11rem] items-center border-b border-slate-300 bg-slate-200/80 px-2 py-1 text-[0.75rem] font-semibold text-slate-800 dark:border-slate-700 dark:bg-[#20293a] dark:text-slate-200">
          <span />
          <span>通道</span>
          <span>方向</span>
          <span>帧 ID (Hex)</span>
          <span>属性</span>
          <span className="pr-2 text-right">长度</span>
          <span className="pr-2 text-right">计数</span>
          <span className="pr-2 text-right">周期 Δt</span>
          <span>最新数据 (变化字节高亮)</span>
          <span>{showDbc && dbcs.length > 0 ? "DBC 报文 / ASCII" : "ASCII"}</span>
        </div>
      )}

      {/* Virtualized Body (Trace) / Collapsible Tree Body (Merge) */}
      <div
        ref={scrollRef}
        onWheel={handleUserWheel}
        className="relative flex-1 overflow-auto font-mono-code text-[0.8125rem]"
      >
        {(viewMode === "trace" ? totalRows : mergeRows.length) === 0 ? (
          <div className="flex h-full items-center justify-center text-slate-600 dark:text-slate-300">
            {status?.running
              ? "等待符合过滤条件的总线报文..."
              : "请在左侧连接设备并启动通道，或在“录制与回放”中离线导入日志"}
          </div>
        ) : viewMode === "trace" ? (
          <div style={{ height: `${virtualizer.getTotalSize()}px`, position: "relative" }}>
            {virtualItems.map((vItem) => {
              const row = rows[vItem.index - windowStart];
              if (!row) {
                return (
                  <div
                    key={vItem.key}
                    style={{
                      position: "absolute",
                      top: 0,
                      left: 0,
                      width: "100%",
                      height: `${rowHeight}px`,
                      transform: `translateY(${vItem.start}px)`,
                    }}
                    className="flex items-center px-2 text-slate-500/40"
                  >
                    ...
                  </div>
                );
              }
              const isSelected = row.seq === selectedSeq;
              const hl = isHighlighted(row.id, row.isExtended, row.data);
              const dec = showDbc ? row.decoded : null;
              return (
                <div
                  key={vItem.key}
                  onClick={() => setSelectedSeq(row.seq)}
                  style={{
                    position: "absolute",
                    top: 0,
                    left: 0,
                    width: "100%",
                    height: `${rowHeight}px`,
                    transform: `translateY(${vItem.start}px)`,
                  }}
                  className={`grid cursor-pointer grid-cols-[4.5rem_7.25rem_3.75rem_2.8rem_6.5rem_7.8rem_2.8rem_1fr_13.5rem] items-center border-b border-slate-200/80 px-2 dark:border-slate-700/60 ${
                    isSelected
                      ? "bg-sky-500/25"
                      : hl
                        ? "bg-amber-400/20 dark:bg-amber-500/20"
                        : vItem.index % 2 === 0
                          ? "bg-transparent hover:bg-slate-100 dark:hover:bg-slate-800/70"
                          : "bg-slate-50 hover:bg-slate-100 dark:bg-[#19202d] dark:hover:bg-slate-800/70"
                  }`}
                >
                  <span className="text-slate-600 dark:text-slate-300">{row.seq}</span>
                  <span className="text-slate-700 dark:text-slate-200">
                    {tsMode === "rel"
                      ? formatTimestamp(row.timestampUs)
                      : formatDelta(row.deltaUs)}
                  </span>
                  <span>
                    <span
                      className={`inline-block rounded px-1.5 py-0 text-[0.6875rem] font-bold ${
                        row.channel === 0
                          ? "bg-sky-500/20 text-sky-800 dark:text-sky-300"
                          : "bg-emerald-500/20 text-emerald-800 dark:text-emerald-300"
                      }`}
                    >
                      CAN{row.channel}
                    </span>
                  </span>
                  <span
                    className={`font-semibold ${
                      row.direction === "Tx"
                        ? "text-amber-700 dark:text-amber-300"
                        : "text-sky-700 dark:text-sky-300"
                    }`}
                  >
                    {row.direction.toUpperCase()}
                  </span>
                  <span className="font-semibold text-slate-950 dark:text-white">
                    {formatId(row.id, row.isExtended)}
                  </span>
                  <span className="flex items-center gap-1 text-[0.6875rem]">
                    <span
                      className={`rounded px-1 font-medium ${
                        row.isFd
                          ? "bg-violet-500/25 text-violet-800 dark:text-violet-200"
                          : "bg-slate-500/20 text-slate-700 dark:text-slate-200"
                      }`}
                    >
                      {row.isFd ? "FD" : "CAN"}
                    </span>
                    {row.isBrs && (
                      <span className="rounded bg-amber-500/25 px-1 font-medium text-amber-800 dark:text-amber-200">
                        BRS
                      </span>
                    )}
                    <span className="rounded bg-slate-500/20 px-1 text-slate-700 dark:text-slate-200">
                      {row.isExtended ? "EXT" : "STD"}
                    </span>
                    {row.isRemote && (
                      <span className="rounded bg-rose-500/25 px-1 font-medium text-rose-700 dark:text-rose-200">
                        RTR
                      </span>
                    )}
                  </span>
                  <span className="pr-2 text-right text-slate-700 dark:text-slate-200">
                    {row.len}
                  </span>
                  <span className="truncate whitespace-pre text-slate-900 dark:text-slate-100">
                    {formatHexGrouped(row.data)}
                  </span>
                  <span
                    className="truncate text-[0.75rem]"
                    title={
                      dec
                        ? `${dec.messageName}: ${dec.signals.map((s) => `${s.name}=${s.formatted}`).join(", ")}`
                        : formatAscii(row.data)
                    }
                  >
                    {dec ? (
                      <span className="inline-flex items-center gap-1">
                        <span className="rounded bg-teal-500/20 px-1 font-sans text-[0.6875rem] font-semibold text-teal-800 dark:text-teal-300">
                          {dec.messageName}
                        </span>
                        <span className="text-slate-700 dark:text-slate-200">
                          {dec.signals
                            .slice(0, 2)
                            .map((s) => `${s.name}=${s.formatted}`)
                            .join(" ")}
                        </span>
                      </span>
                    ) : (
                      <span className="text-slate-600 dark:text-slate-300">
                        {formatAscii(row.data)}
                      </span>
                    )}
                  </span>
                </div>
              );
            })}
          </div>
        ) : (
          <div>
            {mergeRows.map((row, idx) => {
              const isSelected = row.key === selectedMergeKey;
              const hl = isHighlighted(row.id, row.isExtended, row.data);
              const flashArr = flashTimesRef.current.get(row.key);
              const dec = showDbc ? row.decoded : null;
              const isExpanded = !!dec && expandedMergeKeys.has(row.key);
              return (
                <div key={row.key}>
                  <div
                    onClick={() => setSelectedMergeKey(row.key)}
                    className={`grid min-h-[var(--trace-row-height)] cursor-pointer grid-cols-[1.6rem_3.75rem_2.8rem_6.5rem_7.8rem_2.8rem_4.8rem_6.2rem_1fr_11rem] items-center border-b border-slate-200/80 px-2 dark:border-slate-700/60 ${
                      isSelected
                        ? "bg-sky-500/25"
                        : hl
                          ? "bg-amber-400/20 dark:bg-amber-500/20"
                          : idx % 2 === 0
                            ? "bg-transparent hover:bg-slate-100 dark:hover:bg-slate-800/70"
                            : "bg-slate-50 hover:bg-slate-100 dark:bg-[#19202d] dark:hover:bg-slate-800/70"
                    }`}
                  >
                    <span>
                      {dec ? (
                        <button
                          type="button"
                          onClick={(e) => {
                            e.stopPropagation();
                            toggleMergeExpand(row.key);
                          }}
                          className="rounded p-0.5 text-teal-600 hover:bg-teal-500/20 dark:text-teal-300"
                          title="展开/收起 DBC 信号树"
                        >
                          {isExpanded ? (
                            <ChevronDown className="h-3.5 w-3.5" />
                          ) : (
                            <ChevronRight className="h-3.5 w-3.5" />
                          )}
                        </button>
                      ) : null}
                    </span>
                    <span>
                      <span
                        className={`inline-block rounded px-1.5 py-0 text-[0.6875rem] font-bold ${
                          row.channel === 0
                            ? "bg-sky-500/20 text-sky-800 dark:text-sky-300"
                            : "bg-emerald-500/20 text-emerald-800 dark:text-emerald-300"
                        }`}
                      >
                        CAN{row.channel}
                      </span>
                    </span>
                    <span
                      className={`font-semibold ${
                        row.direction === "Tx"
                          ? "text-amber-700 dark:text-amber-300"
                          : "text-sky-700 dark:text-sky-300"
                      }`}
                    >
                      {row.direction.toUpperCase()}
                    </span>
                    <span className="font-semibold text-slate-950 dark:text-white">
                      {formatId(row.id, row.isExtended)}
                    </span>
                    <span className="flex items-center gap-1 text-[0.6875rem]">
                      <span
                        className={`rounded px-1 font-medium ${
                          row.isFd
                            ? "bg-violet-500/25 text-violet-800 dark:text-violet-200"
                            : "bg-slate-500/20 text-slate-700 dark:text-slate-200"
                        }`}
                      >
                        {row.isFd ? "FD" : "CAN"}
                      </span>
                      {row.isBrs && (
                        <span className="rounded bg-amber-500/25 px-1 font-medium text-amber-800 dark:text-amber-200">
                          BRS
                        </span>
                      )}
                      <span className="rounded bg-slate-500/20 px-1 text-slate-700 dark:text-slate-200">
                        {row.isExtended ? "EXT" : "STD"}
                      </span>
                    </span>
                    <span className="pr-2 text-right text-slate-700 dark:text-slate-200">
                      {row.len}
                    </span>
                    <span className="pr-2 text-right font-semibold text-sky-700 dark:text-sky-300">
                      {row.count.toLocaleString()}
                    </span>
                    <span
                      className="pr-2 text-right text-slate-700 dark:text-slate-200"
                      title={`Min: ${(row.minPeriodUs / 1000).toFixed(2)} ms / Max: ${(row.maxPeriodUs / 1000).toFixed(2)} ms`}
                    >
                      {row.periodUs > 0 ? `${(row.periodUs / 1000).toFixed(2)} ms` : "-"}
                    </span>
                    <span className="flex items-center overflow-hidden whitespace-nowrap">
                      {row.data.map((b, bIdx) => {
                        const flashedAt = flashArr ? flashArr[bIdx] : 0;
                        const isFresh = flashedAt > 0 && renderNow - flashedAt < CHANGE_FLASH_MS;
                        const gap =
                          bIdx > 0 && bIdx % 8 === 0 ? "ml-2.5" : bIdx > 0 ? "ml-1" : "";
                        return (
                          <span
                            key={bIdx}
                            className={`${gap} rounded px-0.5 transition-colors duration-300 ${
                              isFresh
                                ? "bg-amber-500 font-bold text-slate-950 dark:bg-amber-400 dark:text-slate-950"
                                : "text-slate-900 dark:text-slate-100"
                            }`}
                          >
                            {b.toString(16).toUpperCase().padStart(2, "0")}
                          </span>
                        );
                      })}
                    </span>
                    <span className="truncate text-[0.75rem]">
                      {dec ? (
                        <span className="rounded bg-teal-500/20 px-1.5 py-0.5 font-sans text-[0.6875rem] font-semibold text-teal-800 dark:text-teal-300">
                          {dec.messageName} ({dec.signals.length})
                        </span>
                      ) : (
                        <span className="text-slate-600 dark:text-slate-300">
                          {formatAscii(row.data)}
                        </span>
                      )}
                    </span>
                  </div>

                  {/* Inline ZCANPRO-style collapsible signal tree for Merge Mode */}
                  {isExpanded && dec && (
                    <div className="border-b border-slate-300 bg-slate-100/90 py-1 pr-3 pl-9 dark:border-slate-700 dark:bg-[#10151f]">
                      <div className="grid grid-cols-[11.5rem_9rem_7.5rem_1fr_4.5rem] items-center gap-2 border-b border-slate-300/70 pb-0.5 text-[0.6875rem] font-semibold text-slate-600 dark:border-slate-700/70 dark:text-slate-400">
                        <span>信号名 ({dec.dbName})</span>
                        <span>物理值</span>
                        <span>原始值</span>
                        <span>枚举 / 说明</span>
                        <span className="text-right">操作</span>
                      </div>
                      {dec.signals.map((sig) => (
                        <div
                          key={sig.name}
                          className="grid grid-cols-[11.5rem_9rem_7.5rem_1fr_4.5rem] items-center gap-2 border-b border-slate-200/60 py-0.5 text-[0.75rem] last:border-b-0 dark:border-slate-800"
                        >
                          <span className="truncate font-semibold text-teal-800 dark:text-teal-300">
                            {sig.name}
                          </span>
                          <span className="font-semibold text-slate-950 dark:text-white">
                            {sig.physicalValue.toFixed(
                              Math.abs(sig.physicalValue - Math.round(sig.physicalValue)) < 1e-6
                                ? 0
                                : 2
                            )}{" "}
                            <span className="font-normal text-slate-600 dark:text-slate-300">
                              {sig.unit}
                            </span>
                          </span>
                          <span className="text-slate-600 dark:text-slate-300">
                            {sig.rawValue} (0x{(sig.rawValue >>> 0).toString(16).toUpperCase()})
                          </span>
                          <span className="truncate">
                            {sig.enumLabel ? (
                              <span className="rounded bg-indigo-500/20 px-1.5 py-0 text-[0.6875rem] font-medium text-indigo-800 dark:text-indigo-300">
                                {sig.enumLabel}
                              </span>
                            ) : (
                              <span className="text-slate-400">-</span>
                            )}
                          </span>
                          <span className="text-right">
                            <button
                              type="button"
                              onClick={() =>
                                handlePlotSignal(
                                  row.id,
                                  row.isExtended,
                                  row.channel,
                                  dec,
                                  sig.name,
                                  sig.unit
                                )
                              }
                              className="inline-flex items-center gap-0.5 rounded bg-sky-600/20 px-1.5 py-0 text-[0.6875rem] font-medium text-sky-800 hover:bg-sky-600 hover:text-white dark:text-sky-300"
                              title="添加到实时曲线并查看"
                            >
                              <LineChart className="h-2.5 w-2.5" />
                              曲线
                            </button>
                          </span>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>

      {/* Selected Frame Full-Payload & DBC Signal Inspector */}
      {(() => {
        const sel = viewMode === "trace" ? selectedTraceRow : selectedMergeRow;
        if (!sel) return null;
        const dec = showDbc ? sel.decoded : null;
        return (
          <div className="border-t border-slate-300 bg-slate-100 px-2.5 py-1.5 font-mono-code text-[0.75rem] dark:border-slate-700 dark:bg-[#1b2230]">
            <div className="flex items-center gap-3">
              <span className="font-semibold text-sky-700 dark:text-sky-300">
                {"seq" in sel ? `#${sel.seq} ` : ""}
                CAN{sel.channel} {formatId(sel.id, sel.isExtended)} [{sel.len}B]
                {"count" in sel
                  ? ` × ${sel.count} (Min ${(sel.minPeriodUs / 1000).toFixed(2)}ms / Max ${(sel.maxPeriodUs / 1000).toFixed(2)}ms)`
                  : ""}
              </span>
              {dec && (
                <span className="rounded bg-teal-500/20 px-1.5 py-0 text-[0.6875rem] font-semibold text-teal-800 dark:text-teal-300">
                  {dec.messageName} · {dec.dbName}
                </span>
              )}
              <span className="flex-1 select-text truncate text-slate-900 dark:text-slate-100">
                {formatHexGrouped(sel.data)}
              </span>
            </div>
            {dec && dec.signals.length > 0 && (
              <div className="mt-1.5 flex flex-wrap gap-1.5 border-t border-slate-300/70 pt-1.5 dark:border-slate-700">
                {dec.signals.map((sig) => (
                  <div
                    key={sig.name}
                    className="inline-flex items-center gap-1.5 rounded border border-slate-300 bg-white px-2 py-0.5 text-[0.75rem] dark:border-slate-600 dark:bg-[#141923]"
                  >
                    <span className="font-sans font-semibold text-teal-800 dark:text-teal-300">
                      {sig.name}:
                    </span>
                    <span className="font-semibold text-slate-950 dark:text-white">
                      {sig.formatted}
                    </span>
                    <button
                      type="button"
                      onClick={() =>
                        handlePlotSignal(
                          sel.id,
                          sel.isExtended,
                          sel.channel,
                          dec,
                          sig.name,
                          sig.unit
                        )
                      }
                      className="rounded bg-sky-500/20 px-1 py-0 text-[0.6875rem] text-sky-700 hover:bg-sky-600 hover:text-white dark:text-sky-300"
                      title="加入实时曲线"
                    >
                      +曲线
                    </button>
                  </div>
                ))}
              </div>
            )}
          </div>
        );
      })()}
    </div>
  );
}
