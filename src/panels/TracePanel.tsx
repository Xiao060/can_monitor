import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { emit, listen } from "@tauri-apps/api/event";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  Activity,
  ArrowDownToLine,
  ArrowUpDown,
  ChevronDown,
  ChevronRight,
  ChevronUp,
  Clock,
  Copy,
  Database,
  Download,
  FileSpreadsheet,
  Filter,
  FolderOpen,
  GitCompareArrows,
  Highlighter,
  Layers,
  LineChart,
  List,
  Palette,
  PanelRight,
  Pause,
  Play,
  Search,
  Send,
  Stethoscope,
  Trash2,
  Upload,
  X,
} from "lucide-react";
import { canApi, isTauriRuntime } from "../api/canApi";
import { FrameDetailInspector } from "../components/FrameDetailInspector";
import { useWorkbench } from "../context/WorkbenchContext";
import type {
  CddSummaryDto,
  DecodedMessageDto,
  ExportLogFormat,
  FrameDirection,
  FrameKindFilter,
  MergeRowDto,
  OfflineLogMetaDto,
  OfflineSearchResultDto,
  OfflineSort,
  OfflineSortCol,
  TraceFilter,
  TraceRowDto,
} from "../types/can";

const BASE_ROW_HEIGHT = 26;
const OVERSCAN = 15;
const CHANGE_FLASH_MS = 700;

type TraceColKey = "seq" | "time" | "channel" | "dir" | "id" | "attr" | "len" | "data" | "dbc";
type MergeColKey = "channel" | "dir" | "id" | "attr" | "len" | "count" | "period" | "data" | "dbc";

const TRACE_COL_STORAGE_KEY = "can-monitor-trace-col-widths-v1";
const MERGE_COL_STORAGE_KEY = "can-monitor-merge-col-widths-v1";

const TRACE_COL_DEFAULTS: Record<TraceColKey, number> = {
  seq: 76,
  time: 120,
  channel: 64,
  dir: 46,
  id: 104,
  attr: 136,
  len: 48,
  data: 300,
  dbc: 220,
};

const TRACE_COL_MINS: Record<TraceColKey, number> = {
  seq: 46,
  time: 72,
  channel: 48,
  dir: 36,
  id: 68,
  attr: 64,
  len: 36,
  data: 80,
  dbc: 80,
};

const MERGE_COL_DEFAULTS: Record<MergeColKey, number> = {
  channel: 64,
  dir: 46,
  id: 104,
  attr: 124,
  len: 48,
  count: 76,
  period: 96,
  data: 280,
  dbc: 190,
};

const MERGE_COL_MINS: Record<MergeColKey, number> = {
  channel: 48,
  dir: 36,
  id: 68,
  attr: 64,
  len: 36,
  count: 52,
  period: 64,
  data: 80,
  dbc: 80,
};

function loadSavedColWidths<K extends string>(
  storageKey: string,
  defaults: Record<K, number>,
  mins: Record<K, number>
): Record<K, number> {
  const out = { ...defaults };
  try {
    const raw = localStorage.getItem(storageKey);
    if (!raw) return out;
    const parsed = JSON.parse(raw) as Partial<Record<K, number>>;
    for (const k of Object.keys(defaults) as K[]) {
      const v = parsed[k];
      if (typeof v === "number" && Number.isFinite(v)) {
        out[k] = Math.max(mins[k], Math.min(1600, Math.round(v)));
      }
    }
  } catch {
    // Ignore corrupt localStorage
  }
  return out;
}

type RowColorTag = "rose" | "amber" | "emerald" | "sky" | "violet";

const ROW_COLOR_TAGS: {
  id: RowColorTag;
  label: string;
  swatch: string;
  rowCls: string;
}[] = [
  {
    id: "rose",
    label: "红色",
    swatch: "bg-rose-500",
    rowCls: "bg-rose-500/20 hover:bg-rose-500/30 border-l-2 border-l-rose-500",
  },
  {
    id: "amber",
    label: "琥珀",
    swatch: "bg-amber-500",
    rowCls: "bg-amber-500/20 hover:bg-amber-500/30 border-l-2 border-l-amber-500",
  },
  {
    id: "emerald",
    label: "绿色",
    swatch: "bg-emerald-500",
    rowCls: "bg-emerald-500/20 hover:bg-emerald-500/30 border-l-2 border-l-emerald-500",
  },
  {
    id: "sky",
    label: "天蓝",
    swatch: "bg-sky-500",
    rowCls: "bg-sky-500/20 hover:bg-sky-500/30 border-l-2 border-l-sky-500",
  },
  {
    id: "violet",
    label: "紫色",
    swatch: "bg-violet-500",
    rowCls: "bg-violet-500/20 hover:bg-violet-500/30 border-l-2 border-l-violet-500",
  },
];

function rowColorClass(tag: RowColorTag | undefined): string | null {
  if (!tag) return null;
  return ROW_COLOR_TAGS.find((t) => t.id === tag)?.rowCls ?? null;
}

function csvCell(s: string): string {
  if (/[,"\r\n]/.test(s)) return `"${s.replace(/"/g, '""')}"`;
  return s;
}

const CHANNEL_BADGE_STYLES = [
  "bg-sky-500/20 text-sky-800 dark:text-sky-300",
  "bg-emerald-500/20 text-emerald-800 dark:text-emerald-300",
  "bg-violet-500/20 text-violet-800 dark:text-violet-300",
  "bg-amber-500/20 text-amber-800 dark:text-amber-300",
  "bg-pink-500/20 text-pink-800 dark:text-pink-300",
  "bg-cyan-500/20 text-cyan-800 dark:text-cyan-300",
  "bg-indigo-500/20 text-indigo-800 dark:text-indigo-300",
  "bg-lime-500/20 text-lime-800 dark:text-lime-300",
];

function channelBadgeClass(ch: number): string {
  return CHANNEL_BADGE_STYLES[ch % CHANNEL_BADGE_STYLES.length];
}

function formatTimestamp(tsUs: number): string {
  const sec = Math.floor(tsUs / 1_000_000);
  const ms = Math.floor((tsUs % 1_000_000) / 1_000);
  const us = tsUs % 1_000;
  return `${String(sec).padStart(4, "0")}.${String(ms).padStart(3, "0")}.${String(us).padStart(3, "0")}`;
}

function formatUtcShort(utcMs: number): string {
  const d = new Date(utcMs);
  if (Number.isNaN(d.getTime())) return "-";
  const hh = String(d.getUTCHours()).padStart(2, "0");
  const mm = String(d.getUTCMinutes()).padStart(2, "0");
  const ss = String(d.getUTCSeconds()).padStart(2, "0");
  const ms = String(d.getUTCMilliseconds()).padStart(3, "0");
  return `${hh}:${mm}:${ss}.${ms}`;
}

function formatUtcFull(utcMs: number): string {
  const d = new Date(utcMs);
  if (Number.isNaN(d.getTime())) return "";
  return d.toISOString().replace("T", " ").replace("Z", " UTC");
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

function parseOptionalSec(raw: string): number | null {
  const s = raw.trim().replace(/[sS]$/, "").trim();
  if (!s) return null;
  const n = Number(s);
  return Number.isFinite(n) ? n : null;
}

function isSupportedLogPath(path: string): boolean {
  const lower = path.toLowerCase();
  return (
    lower.endsWith(".blf") ||
    lower.endsWith(".asc") ||
    lower.endsWith(".csv") ||
    lower.endsWith(".zlog")
  );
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

  // Dual source mode: live hardware capture vs imported offline log (BLF / ASC / CSV / ZLOG)
  const [offlineMeta, setOfflineMeta] = useState<OfflineLogMetaDto | null>(null);
  const [sourceMode, setSourceMode] = useState<"live" | "offline">("live");
  const isOffline = sourceMode === "offline" && offlineMeta !== null;

  // Offline import progress & drag-and-drop state
  const [importing, setImporting] = useState(false);
  const [importProgress, setImportProgress] = useState(0);
  const [importFileName, setImportFileName] = useState<string | null>(null);
  const [isDragOver, setIsDragOver] = useState(false);

  const [viewMode, setViewMode] = useState<"trace" | "merge">("trace");
  const [showDbc, setShowDbc] = useState(true);
  const [expandedMergeKeys, setExpandedMergeKeys] = useState<Set<string>>(() => new Set());
  const [chFilter, setChFilter] = useState<number | null>(null);
  const [dirFilter, setDirFilter] = useState<FrameDirection | null>(null);
  const [kindFilter, setKindFilter] = useState<FrameKindFilter>("All");
  const [idQuery, setIdQuery] = useState("");
  const [idExclude, setIdExclude] = useState(false);
  const [dataPattern, setDataPattern] = useState("");
  const [startSecInput, setStartSecInput] = useState("");
  const [endSecInput, setEndSecInput] = useState("");
  const [highlightQuery, setHighlightQuery] = useState("");
  const [tsMode, setTsMode] = useState<"rel" | "delta" | "utc">("rel");

  // Offline sorting & full-log search state
  const [offlineSort, setOfflineSort] = useState<OfflineSort>({ col: "index", desc: false });
  const [offlineSearch, setOfflineSearch] = useState<OfflineSearchResultDto | null>(null);
  const [lastSearchViewIdx, setLastSearchViewIdx] = useState<number | null>(null);

  // Trace mode state
  const [selectedSeq, setSelectedSeq] = useState<number | null>(null);
  const [selectedSeqs, setSelectedSeqs] = useState<Set<number>>(() => new Set());
  const [selectionAnchorIdx, setSelectionAnchorIdx] = useState<number | null>(null);
  const [rowColors, setRowColors] = useState<Map<number, RowColorTag>>(() => new Map());
  const [idColors, setIdColors] = useState<Map<number, RowColorTag>>(() => new Map());
  const [jumpTimeInput, setJumpTimeInput] = useState("");
  const jumpTimeRef = useRef<HTMLInputElement | null>(null);
  const [contextMenu, setContextMenu] = useState<{
    x: number;
    y: number;
    row: TraceRowDto;
  } | null>(null);

  // Right-side detail inspector split state (persisted width + toggle)
  const [inspectorOpen, setInspectorOpen] = useState(true);
  const [inspectorWidth, setInspectorWidth] = useState<number>(() => {
    const saved = Number(localStorage.getItem("can-monitor-trace-inspector-width"));
    return Number.isFinite(saved) && saved >= 260 && saved <= 760 ? saved : 380;
  });
  const resizingRef = useRef<{ startX: number; startW: number } | null>(null);

  // Resizable column widths for left Trace / Merge table
  const [traceColWidths, setTraceColWidths] = useState<Record<TraceColKey, number>>(() =>
    loadSavedColWidths(TRACE_COL_STORAGE_KEY, TRACE_COL_DEFAULTS, TRACE_COL_MINS)
  );
  const [mergeColWidths, setMergeColWidths] = useState<Record<MergeColKey, number>>(() =>
    loadSavedColWidths(MERGE_COL_STORAGE_KEY, MERGE_COL_DEFAULTS, MERGE_COL_MINS)
  );
  const headerScrollRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    try {
      localStorage.setItem(TRACE_COL_STORAGE_KEY, JSON.stringify(traceColWidths));
    } catch {
      // Ignore storage quota errors
    }
  }, [traceColWidths]);

  useEffect(() => {
    try {
      localStorage.setItem(MERGE_COL_STORAGE_KEY, JSON.stringify(mergeColWidths));
    } catch {
      // Ignore storage quota errors
    }
  }, [mergeColWidths]);

  const startResizeTraceCol = (e: React.MouseEvent, col: TraceColKey) => {
    e.preventDefault();
    e.stopPropagation();
    const startX = e.clientX;
    const startW = traceColWidths[col];
    document.body.style.cursor = "col-resize";
    document.body.style.userSelect = "none";
    const onMove = (ev: MouseEvent) => {
      const next = Math.max(
        TRACE_COL_MINS[col],
        Math.min(1600, Math.round(startW + (ev.clientX - startX)))
      );
      setTraceColWidths((prev) => (prev[col] === next ? prev : { ...prev, [col]: next }));
    };
    const onUp = () => {
      document.body.style.cursor = "";
      document.body.style.userSelect = "";
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  };

  const startResizeMergeCol = (e: React.MouseEvent, col: MergeColKey) => {
    e.preventDefault();
    e.stopPropagation();
    const startX = e.clientX;
    const startW = mergeColWidths[col];
    document.body.style.cursor = "col-resize";
    document.body.style.userSelect = "none";
    const onMove = (ev: MouseEvent) => {
      const next = Math.max(
        MERGE_COL_MINS[col],
        Math.min(1600, Math.round(startW + (ev.clientX - startX)))
      );
      setMergeColWidths((prev) => (prev[col] === next ? prev : { ...prev, [col]: next }));
    };
    const onUp = () => {
      document.body.style.cursor = "";
      document.body.style.userSelect = "";
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  };

  const traceGridCols = useMemo(
    () =>
      `${traceColWidths.seq}px ${traceColWidths.time}px ${traceColWidths.channel}px ${traceColWidths.dir}px ${traceColWidths.id}px ${traceColWidths.attr}px ${traceColWidths.len}px ${traceColWidths.data}px minmax(${traceColWidths.dbc}px, 1fr)`,
    [traceColWidths]
  );

  const traceMinWidth = useMemo(
    () =>
      traceColWidths.seq +
      traceColWidths.time +
      traceColWidths.channel +
      traceColWidths.dir +
      traceColWidths.id +
      traceColWidths.attr +
      traceColWidths.len +
      traceColWidths.data +
      traceColWidths.dbc +
      16,
    [traceColWidths]
  );

  const mergeGridCols = useMemo(
    () =>
      `26px ${mergeColWidths.channel}px ${mergeColWidths.dir}px ${mergeColWidths.id}px ${mergeColWidths.attr}px ${mergeColWidths.len}px ${mergeColWidths.count}px ${mergeColWidths.period}px ${mergeColWidths.data}px minmax(${mergeColWidths.dbc}px, 1fr)`,
    [mergeColWidths]
  );

  const mergeMinWidth = useMemo(
    () =>
      26 +
      mergeColWidths.channel +
      mergeColWidths.dir +
      mergeColWidths.id +
      mergeColWidths.attr +
      mergeColWidths.len +
      mergeColWidths.count +
      mergeColWidths.period +
      mergeColWidths.data +
      mergeColWidths.dbc +
      16,
    [mergeColWidths]
  );

  const startResizeInspector = (e: React.MouseEvent) => {
    e.preventDefault();
    resizingRef.current = { startX: e.clientX, startW: inspectorWidth };
    const onMove = (ev: MouseEvent) => {
      if (!resizingRef.current) return;
      const delta = resizingRef.current.startX - ev.clientX;
      const next = Math.max(260, Math.min(760, resizingRef.current.startW + delta));
      setInspectorWidth(next);
    };
    const onUp = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      if (resizingRef.current) {
        resizingRef.current = null;
      }
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  };

  useEffect(() => {
    try {
      localStorage.setItem("can-monitor-trace-inspector-width", String(inspectorWidth));
    } catch {
      // Ignore storage quota errors
    }
  }, [inspectorWidth]);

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

  // CDD / Passive ISO-TP UDS popover state
  const [cddSummary, setCddSummary] = useState<CddSummaryDto | null>(null);
  const [cddOpen, setCddOpen] = useState(false);
  const [cddBusy, setCddBusy] = useState(false);
  const [udsReqInput, setUdsReqInput] = useState("7E0");
  const [udsRespInput, setUdsRespInput] = useState("7E8");
  const cddMenuRef = useRef<HTMLDivElement | null>(null);

  const hasArxml = useMemo(
    () => dbcs.some((d) => d.sourceFormat === "arxml"),
    [dbcs]
  );

  const scrollRef = useRef<HTMLDivElement | null>(null);
  const inflightRef = useRef(false);

  const startSec = useMemo(
    () => (isOffline ? parseOptionalSec(startSecInput) : null),
    [isOffline, startSecInput]
  );
  const endSec = useMemo(
    () => (isOffline ? parseOptionalSec(endSecInput) : null),
    [isOffline, endSecInput]
  );

  const filter = useMemo<TraceFilter>(
    () => ({
      channel: chFilter,
      direction: dirFilter,
      frameKind:
        !isOffline &&
        (kindFilter === "ErrorOnly" ||
          kindFilter === "DiagOnly" ||
          kindFilter === "UdsOnly" ||
          kindFilter === "TpOnly")
          ? "All"
          : kindFilter,
      idQuery: idQuery.trim() ? idQuery.trim() : null,
      idExclude,
      dataPattern: dataPattern.trim() ? dataPattern.trim() : null,
      startSec,
      endSec,
    }),
    [chFilter, dirFilter, kindFilter, idQuery, idExclude, dataPattern, startSec, endSec, isOffline]
  );

  // Sync offline log & CDD metadata on mount & across detached windows
  useEffect(() => {
    if (!isTauriRuntime()) return;
    canApi
      .getOfflineLogMeta()
      .then((meta) => {
        if (meta) {
          setOfflineMeta(meta);
        }
      })
      .catch(() => {});
    canApi
      .getCddSummary()
      .then((s) => {
        if (s) {
          setCddSummary(s);
          if (s.requestCanId != null) setUdsReqInput(s.requestCanId.toString(16).toUpperCase());
          if (s.responseCanId != null) setUdsRespInput(s.responseCanId.toString(16).toUpperCase());
        }
      })
      .catch(() => {});

    let unlisten: (() => void) | null = null;
    listen<OfflineLogMetaDto | null>("can-monitor:offline-log-changed", (ev) => {
      const next = ev.payload ?? null;
      setOfflineMeta(next);
      if (next) {
        setSourceMode("offline");
        setOfflineSort({ col: "index", desc: false });
        setOfflineSearch(null);
        setLastSearchViewIdx(null);
        setSelectedSeq(null);
        if (scrollRef.current) scrollRef.current.scrollTop = 0;
        canApi.getCddSummary().then(setCddSummary).catch(() => {});
      } else {
        setSourceMode("live");
      }
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      unlisten?.();
    };
  }, []);

  // Poll import progress bar while parsing large BLF files
  useEffect(() => {
    if (!isTauriRuntime() || !importing) return;
    const timer = window.setInterval(async () => {
      try {
        const p = await canApi.getLogImportProgress();
        setImportProgress(p.progress);
        if (p.fileName) setImportFileName(p.fileName);
      } catch {
        // Ignore transient errors
      }
    }, 80);
    return () => window.clearInterval(timer);
  }, [importing]);

  const runImport = useCallback(
    async (loader: () => Promise<OfflineLogMetaDto | null>) => {
      if (!isTauriRuntime() || importing) return;
      setImporting(true);
      setImportProgress(0);
      setErrorMsg(null);
      try {
        const meta = await loader();
        if (meta) {
          setOfflineMeta(meta);
          setSourceMode("offline");
          setOfflineSort({ col: "index", desc: false });
          setOfflineSearch(null);
          setLastSearchViewIdx(null);
          setSelectedSeq(null);
          setChFilter(null);
          setStartSecInput("");
          setEndSecInput("");
          if (!meta.hasUtc && tsMode === "utc") {
            setTsMode("rel");
          }
          if (scrollRef.current) scrollRef.current.scrollTop = 0;
        }
      } catch (e) {
        const msg = String(e);
        if (!msg.includes("已取消")) {
          setErrorMsg(msg);
        }
      } finally {
        setImporting(false);
        setImportProgress(0);
        setImportFileName(null);
      }
    },
    [importing, setErrorMsg, tsMode]
  );

  const handleImportDialog = useCallback(() => {
    runImport(() => canApi.importLogDialog());
  }, [runImport]);

  const handleImportPath = useCallback(
    (path: string) => {
      runImport(() => canApi.importLogFile(path));
    },
    [runImport]
  );

  const handleCloseOfflineLog = useCallback(async () => {
    if (!isTauriRuntime()) return;
    try {
      await canApi.closeOfflineLog();
      setOfflineMeta(null);
      setSourceMode("live");
      setOfflineSearch(null);
      setLastSearchViewIdx(null);
      if (tsMode === "utc") setTsMode("rel");
    } catch (e) {
      setErrorMsg(String(e));
    }
  }, [setErrorMsg, tsMode]);

  // Native OS file drag-and-drop support (.blf / .asc / .csv / .zlog)
  useEffect(() => {
    if (!isTauriRuntime()) return;
    let unlisten: (() => void) | null = null;
    getCurrentWebviewWindow()
      .onDragDropEvent((event) => {
        const payload = event.payload;
        if (payload.type === "over" || payload.type === "enter") {
          setIsDragOver(true);
        } else if (payload.type === "leave") {
          setIsDragOver(false);
        } else if (payload.type === "drop") {
          setIsDragOver(false);
          const match = payload.paths.find(isSupportedLogPath);
          if (match) {
            handleImportPath(match);
          }
        }
      })
      .then((fn) => {
        unlisten = fn;
      })
      .catch(() => {});
    return () => {
      unlisten?.();
    };
  }, [handleImportPath]);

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

  useEffect(() => {
    if (!cddOpen) return;
    const onDocDown = (e: MouseEvent) => {
      if (cddMenuRef.current && !cddMenuRef.current.contains(e.target as Node)) {
        setCddOpen(false);
      }
    };
    document.addEventListener("mousedown", onDocDown);
    return () => document.removeEventListener("mousedown", onDocDown);
  }, [cddOpen]);

  useEffect(() => {
    if (!contextMenu) return;
    const close = () => setContextMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setContextMenu(null);
    };
    window.addEventListener("mousedown", close);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", close);
      window.removeEventListener("keydown", onKey);
    };
  }, [contextMenu]);

  // Ctrl+G focuses the Go-to-Time input in offline mode
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.ctrlKey && !e.altKey && e.key.toLowerCase() === "g" && isOffline) {
        e.preventDefault();
        jumpTimeRef.current?.focus();
        jumpTimeRef.current?.select();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [isOffline]);

  const showToast = useCallback((msg: string) => {
    setExportNotice(msg);
    window.setTimeout(() => {
      setExportNotice((prev) => (prev === msg ? null : prev));
    }, 3000);
  }, []);

  const handleJumpToTime = async () => {
    if (!isTauriRuntime() || !isOffline) return;
    const targetSec = parseOptionalSec(jumpTimeInput);
    if (targetSec === null) {
      setErrorMsg("请输入合法的跳转秒数（例如 12.5）");
      return;
    }
    try {
      const res = await canApi.jumpOfflineTime(targetSec, filter, offlineSort);
      if (res.found && res.viewIndex !== null) {
        if (res.seq !== null) {
          setSelectedSeq(res.seq);
          setSelectedSeqs(new Set([res.seq]));
        }
        virtualizer.scrollToIndex(res.viewIndex, { align: "center" });
        showToast(`已定位至 #${res.seq ?? res.viewIndex + 1} (约 ${targetSec}s)`);
      } else {
        showToast("当前视图无报文");
      }
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handleTraceRowClick = (
    e: React.MouseEvent,
    row: TraceRowDto,
    viewIndex: number
  ) => {
    setSelectedSeq(row.seq);
    if (e.shiftKey && selectionAnchorIdx !== null) {
      const lo = Math.min(selectionAnchorIdx, viewIndex);
      const hi = Math.max(selectionAnchorIdx, viewIndex);
      const next = new Set<number>();
      for (let idx = lo; idx <= hi; idx++) {
        const r = rows[idx - windowStart];
        if (r) next.add(r.seq);
      }
      if (next.size === 0) next.add(row.seq);
      setSelectedSeqs(next);
    } else if (e.ctrlKey || e.metaKey) {
      setSelectedSeqs((prev) => {
        const next = new Set(prev);
        if (next.has(row.seq)) next.delete(row.seq);
        else next.add(row.seq);
        return next;
      });
      setSelectionAnchorIdx(viewIndex);
    } else {
      setSelectedSeqs(new Set([row.seq]));
      setSelectionAnchorIdx(viewIndex);
    }
  };

  const handleTraceRowContextMenu = (
    e: React.MouseEvent,
    row: TraceRowDto,
    viewIndex: number
  ) => {
    e.preventDefault();
    if (!selectedSeqs.has(row.seq)) {
      setSelectedSeq(row.seq);
      setSelectedSeqs(new Set([row.seq]));
      setSelectionAnchorIdx(viewIndex);
    }
    const menuW = 240;
    const menuH = 380;
    const x = Math.min(e.clientX, Math.max(8, window.innerWidth - menuW - 8));
    const y = Math.min(e.clientY, Math.max(8, window.innerHeight - menuH - 8));
    setContextMenu({ x, y, row });
  };

  const copySelectedRowsAsCsv = (fallbackRow: TraceRowDto) => {
    const targets = rows.filter((r) => selectedSeqs.has(r.seq));
    const list = targets.length > 0 ? targets : [fallbackRow];
    const sigNames: string[] = [];
    const seen = new Set<string>();
    for (const r of list) {
      if (showDbc && r.decoded) {
        for (const s of r.decoded.signals) {
          if (!seen.has(s.name)) {
            seen.add(s.name);
            sigNames.push(s.name);
          }
        }
      }
    }
    const header = [
      "seq",
      "time_s",
      "channel",
      "dir",
      "id_hex",
      "type",
      "len",
      "data_hex",
      "message_or_uds",
      ...sigNames,
    ].map(csvCell);
    const lines = [header.join(",")];
    for (const r of list) {
      const sigMap = new Map<string, string>();
      if (showDbc && r.decoded) {
        for (const s of r.decoded.signals) sigMap.set(s.name, s.formatted);
      }
      const kind = r.diagType
        ? `UDS.${r.diagType}`
        : r.isError
          ? "ERR"
          : r.tpKind
            ? r.tpKind
            : r.isFd
              ? r.isBrs
                ? "FD+BRS"
                : "FD"
              : "CAN";
      const label = r.diagName ?? r.decoded?.messageName ?? "";
      const rowCells = [
        String(r.seq),
        (r.timestampUs / 1_000_000).toFixed(6),
        String(r.channel),
        r.direction.toUpperCase(),
        formatId(r.id, r.isExtended),
        kind,
        String(r.len),
        r.tpFormatted ?? formatHexGrouped(r.data),
        label,
        ...sigNames.map((n) => sigMap.get(n) ?? ""),
      ].map(csvCell);
      lines.push(rowCells.join(","));
    }
    navigator.clipboard?.writeText(lines.join("\n")).catch(() => {});
    showToast(`已复制 ${list.length} 行为 CSV${sigNames.length > 0 ? ` (含 ${sigNames.length} 个信号列)` : ""}`);
  };

  const sendRowToTxPanel = (row: TraceRowDto) => {
    const payload = {
      channel: row.channel,
      id: row.id,
      isExtended: row.isExtended,
      isRemote: row.isRemote,
      isFd: row.isFd || row.data.length > 8,
      isBrs: row.isBrs,
      data: row.data.slice(0, 64),
    };
    try {
      sessionStorage.setItem("can-monitor-pending-tx", JSON.stringify(payload));
    } catch {
      // Ignore
    }
    window.dispatchEvent(new CustomEvent("can-monitor:prefill-tx", { detail: payload }));
    if (isTauriRuntime()) {
      emit("can-monitor:prefill-tx", payload).catch(() => {});
    }
    focusPanel("tx");
    showToast(`已填充 ${formatId(row.id, row.isExtended)} 到报文发送中心`);
  };

  const handleImportCdd = async () => {
    if (!isTauriRuntime() || cddBusy) return;
    setCddBusy(true);
    setErrorMsg(null);
    try {
      const res = await canApi.pickAndLoadCdd();
      if (res) {
        setCddSummary(res.cdd);
        if (res.cdd.requestCanId != null) {
          setUdsReqInput(res.cdd.requestCanId.toString(16).toUpperCase());
        }
        if (res.cdd.responseCanId != null) {
          setUdsRespInput(res.cdd.responseCanId.toString(16).toUpperCase());
        }
        if (res.offlineMeta) {
          setOfflineMeta(res.offlineMeta);
        }
        if (res.cdd.active) {
          setCddOpen(false);
          setExportNotice(
            `CDD 已启用：重组 ${res.cdd.reassembledUdsCount.toLocaleString()} 条 UDS`
          );
          window.setTimeout(() => setExportNotice(null), 4000);
        }
      }
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setCddBusy(false);
    }
  };

  const handleApplyManualUds = async () => {
    if (!isTauriRuntime() || cddBusy) return;
    const req = Number.parseInt(udsReqInput.trim().replace(/^0x/i, ""), 16);
    const resp = Number.parseInt(udsRespInput.trim().replace(/^0x/i, ""), 16);
    if (!Number.isFinite(req) || !Number.isFinite(resp)) {
      setErrorMsg("请输入合法的十六进制请求/响应 CAN ID（例如 7E0 / 7E8）");
      return;
    }
    setCddBusy(true);
    setErrorMsg(null);
    try {
      const res = await canApi.configurePassiveUds(req, resp);
      setCddSummary(res.cdd);
      if (res.offlineMeta) {
        setOfflineMeta(res.offlineMeta);
      }
      setCddOpen(false);
      setExportNotice(
        `被动 UDS 已启用 (0x${req.toString(16).toUpperCase()}↔0x${resp
          .toString(16)
          .toUpperCase()})：重组 ${res.cdd.reassembledUdsCount.toLocaleString()} 条`
      );
      window.setTimeout(() => setExportNotice(null), 4000);
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setCddBusy(false);
    }
  };

  const handleClearCdd = async () => {
    if (!isTauriRuntime() || cddBusy) return;
    setCddBusy(true);
    try {
      const updated = await canApi.clearCdd();
      setCddSummary(null);
      if (updated) setOfflineMeta(updated);
      if (kindFilter === "DiagOnly" || kindFilter === "UdsOnly" || kindFilter === "TpOnly") {
        setKindFilter("All");
      }
      setCddOpen(false);
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setCddBusy(false);
    }
  };

  const hasActiveFilter =
    chFilter !== null ||
    dirFilter !== null ||
    kindFilter !== "All" ||
    idQuery.trim().length > 0 ||
    dataPattern.trim().length > 0 ||
    startSec !== null ||
    endSec !== null;

  const storedTotal = isOffline
    ? offlineMeta.totalFrames
    : Math.max(totalUnfiltered, status?.totalStored ?? 0);

  const handleExportTrace = async (fmt: ExportLogFormat) => {
    if (!isTauriRuntime() || exporting) return;
    setExporting(true);
    setExportOpen(false);
    try {
      const res = await canApi.exportTraceDialog(
        fmt,
        exportFilteredOnly && hasActiveFilter ? filter : null,
        exportIncludeDbc && dbcs.length > 0,
        isOffline ? "offline" : "live"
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
      offline: isOffline,
    });
    focusPanel("plot");
  };

  const toggleOfflineSort = (col: OfflineSortCol) => {
    if (!isOffline) return;
    setOfflineSort((prev) =>
      prev.col === col ? { col, desc: !prev.desc } : { col, desc: false }
    );
    setOfflineSearch(null);
    setLastSearchViewIdx(null);
    if (scrollRef.current) scrollRef.current.scrollTop = 0;
  };

  const virtualItems = virtualizer.getVirtualItems();
  const visibleStart = virtualItems.length > 0 ? virtualItems[0].index : 0;
  const visibleCount = Math.max(virtualItems.length + 20, 60);

  const fetchViewport = useCallback(
    async (forceTail: boolean) => {
      if (!isTauriRuntime() || inflightRef.current) return;
      inflightRef.current = true;
      try {
        if (isOffline) {
          if (viewMode === "merge") {
            const snap = await canApi.getOfflineMergeRows(filter);
            setMergeRows(snap.rows);
          } else {
            const count = Math.min(visibleCount, 250);
            const win = await canApi.getOfflineTraceWindow(
              visibleStart,
              count,
              filter,
              offlineSort
            );
            setTotalRows(win.total);
            setTotalUnfiltered(win.totalUnfiltered);
            setWindowStart(win.start);
            setRows(win.rows);
          }
        } else if (viewMode === "merge") {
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
    [
      filter,
      isOffline,
      offlineSort,
      status?.totalStored,
      totalRows,
      viewMode,
      visibleCount,
      visibleStart,
    ]
  );

  // Live mode polls smoothly; offline mode is event-driven (0% idle CPU)
  useEffect(() => {
    if (!isTauriRuntime()) return;
    if (isOffline) {
      fetchViewport(false);
      return;
    }
    fetchViewport(viewMode === "trace" && autoScroll && !paused);
    if (paused) return;
    const ms = status?.running ? 40 : 350;
    const timer = window.setInterval(() => {
      fetchViewport(viewMode === "trace" && autoScroll);
    }, ms);
    return () => window.clearInterval(timer);
  }, [autoScroll, fetchViewport, isOffline, paused, status?.running, viewMode]);

  // Refetch immediately when viewport / filter / sort / DBC-ARXML / offline log changes
  useEffect(() => {
    fetchViewport(false);
  }, [visibleStart, filter, offlineSort, viewMode, offlineMeta, dbcs, fetchViewport]);

  // Reset offline search state when filter or query changes
  useEffect(() => {
    setOfflineSearch(null);
    setLastSearchViewIdx(null);
  }, [highlightQuery, filter, offlineSort, isOffline]);

  useEffect(() => {
    if (!isOffline && viewMode === "trace" && autoScroll && !paused && totalRows > 0) {
      const el = scrollRef.current;
      if (el) el.scrollTop = el.scrollHeight;
    }
  }, [autoScroll, isOffline, paused, totalRows, viewMode]);

  const handleUserWheel = () => {
    if (isOffline || viewMode !== "trace") return;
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
    return formatHexGrouped(data).replace(/\s+/g, "").includes(normalizedHighlight.replace(/\s+/g, ""));
  };

  const jumpHighlight = async (dir: -1 | 1) => {
    if (!normalizedHighlight) return;
    if (viewMode === "trace" && isOffline) {
      if (totalRows === 0) return;
      const fromPos =
        lastSearchViewIdx === null
          ? dir > 0
            ? 0
            : totalRows - 1
          : (lastSearchViewIdx + dir + totalRows) % totalRows;
      try {
        const res = await canApi.searchOfflineTrace(
          highlightQuery.trim(),
          fromPos,
          dir > 0,
          filter,
          offlineSort
        );
        setOfflineSearch(res);
        if (res.found && res.viewIndex !== null) {
          setLastSearchViewIdx(res.viewIndex);
          if (res.seq !== null) setSelectedSeq(res.seq);
          virtualizer.scrollToIndex(res.viewIndex, { align: "center" });
        }
      } catch (e) {
        setErrorMsg(String(e));
      }
      return;
    }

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

  const cycleTsMode = () => {
    setTsMode((m) => {
      if (m === "rel") return "delta";
      if (m === "delta" && isOffline && offlineMeta?.hasUtc) return "utc";
      return "rel";
    });
  };

  const selectedTraceRow = useMemo(
    () => rows.find((r) => r.seq === selectedSeq) ?? null,
    [rows, selectedSeq]
  );
  const selectedMergeRow = useMemo(
    () => mergeRows.find((r) => r.key === selectedMergeKey) ?? null,
    [mergeRows, selectedMergeKey]
  );

  const channelOptions = useMemo(() => {
    if (isOffline && offlineMeta) {
      return offlineMeta.channels;
    }
    return Array.from({ length: Math.max(2, status?.channelCount ?? 2) }, (_, ch) => ch);
  }, [isOffline, offlineMeta, status?.channelCount]);

  const renderSortableHeader = (label: string, col: OfflineSortCol, extraCls = "") => {
    if (!isOffline) {
      return <span className={extraCls}>{label}</span>;
    }
    const active = offlineSort.col === col;
    return (
      <button
        type="button"
        onClick={() => toggleOfflineSort(col)}
        className={`inline-flex items-center gap-0.5 text-left hover:text-sky-600 dark:hover:text-sky-300 ${
          active ? "text-sky-700 dark:text-sky-300" : ""
        } ${extraCls}`}
        title={`点击按「${label}」排序`}
      >
        <span>{label}</span>
        {active ? (
          offlineSort.desc ? (
            <ChevronDown className="h-3 w-3 shrink-0" />
          ) : (
            <ChevronUp className="h-3 w-3 shrink-0" />
          )
        ) : (
          <ArrowUpDown className="h-2.5 w-2.5 shrink-0 opacity-40" />
        )}
      </button>
    );
  };

  const renderTraceHeaderCell = (
    colKey: TraceColKey,
    label: string,
    sortCol?: OfflineSortCol,
    extraCls = ""
  ) => (
    <div className={`relative flex min-w-0 items-center pr-2.5 select-none ${extraCls}`}>
      <div className="min-w-0 flex-1 truncate">
        {sortCol ? renderSortableHeader(label, sortCol, "max-w-full truncate") : label}
      </div>
      <span
        onMouseDown={(e) => startResizeTraceCol(e, colKey)}
        onClick={(e) => e.stopPropagation()}
        onDoubleClick={(e) => {
          e.stopPropagation();
          setTraceColWidths((prev) => ({ ...prev, [colKey]: TRACE_COL_DEFAULTS[colKey] }));
        }}
        title="左右拖拽调整列宽（双击恢复默认宽度）"
        className="group/resizer absolute top-0 right-0 bottom-0 z-10 flex w-2.5 cursor-col-resize items-center justify-center"
      >
        <span className="h-3.5 w-[2px] rounded-full bg-slate-400/50 transition-colors group-hover/resizer:bg-sky-500 dark:bg-slate-500/60" />
      </span>
    </div>
  );

  const renderMergeHeaderCell = (colKey: MergeColKey, label: string, extraCls = "") => (
    <div className={`relative flex min-w-0 items-center pr-2.5 select-none ${extraCls}`}>
      <span className="min-w-0 flex-1 truncate">{label}</span>
      <span
        onMouseDown={(e) => startResizeMergeCol(e, colKey)}
        onClick={(e) => e.stopPropagation()}
        onDoubleClick={(e) => {
          e.stopPropagation();
          setMergeColWidths((prev) => ({ ...prev, [colKey]: MERGE_COL_DEFAULTS[colKey] }));
        }}
        title="左右拖拽调整列宽（双击恢复默认宽度）"
        className="group/resizer absolute top-0 right-0 bottom-0 z-10 flex w-2.5 cursor-col-resize items-center justify-center"
      >
        <span className="h-3.5 w-[2px] rounded-full bg-slate-400/50 transition-colors group-hover/resizer:bg-sky-500 dark:bg-slate-500/60" />
      </span>
    </div>
  );

  return (
    <div className="relative flex h-full flex-col bg-white text-xs text-slate-900 dark:bg-[#141923] dark:text-slate-100">
      {/* Drag-and-drop overlay */}
      {isDragOver && (
        <div className="pointer-events-none absolute inset-0 z-50 flex items-center justify-center border-2 border-dashed border-sky-500 bg-sky-500/15 backdrop-blur-[1px]">
          <div className="rounded-lg border border-sky-500/50 bg-white/95 px-6 py-4 text-center shadow-xl dark:bg-[#1b2230]/95">
            <FolderOpen className="mx-auto mb-1.5 h-7 w-7 text-sky-500" />
            <div className="text-sm font-semibold text-slate-900 dark:text-white">
              松开即可在监控视图中打开日志
            </div>
            <div className="mt-0.5 text-[0.75rem] text-slate-600 dark:text-slate-300">
              支持 Vector .blf / .asc / .csv / .zlog（百万帧级高速解析）
            </div>
          </div>
        </div>
      )}

      {/* Import progress bar */}
      {importing && (
        <div className="flex items-center gap-2.5 border-b border-sky-500/40 bg-sky-500/10 px-3 py-1.5 text-[0.75rem] text-sky-900 dark:text-sky-200">
          <span className="font-medium">
            正在解析日志 {importFileName ? `(${importFileName})` : "..."}
          </span>
          <div className="h-1.5 flex-1 overflow-hidden rounded-full bg-slate-300 dark:bg-slate-700">
            <div
              className="h-full bg-sky-500 transition-all duration-100"
              style={{ width: `${Math.max(4, Math.round(importProgress * 100))}%` }}
            />
          </div>
          <span className="w-10 text-right font-mono-code font-semibold">
            {Math.round(importProgress * 100)}%
          </span>
          <button
            type="button"
            onClick={() => canApi.cancelLogImport()}
            className="rounded border border-rose-500/50 bg-rose-500/15 px-2 py-0.5 text-[0.7rem] font-medium text-rose-700 hover:bg-rose-500/25 dark:text-rose-300"
          >
            取消
          </button>
        </div>
      )}

      {/* Offline Log Mode Banner (persists whenever a log file is loaded so user can toggle Live <-> Offline freely) */}
      {offlineMeta && (
        <div
          className={`flex flex-wrap items-center gap-2 border-b px-2.5 py-1 text-[0.75rem] ${
            isOffline
              ? "border-indigo-500/40 bg-indigo-500/10 text-indigo-950 dark:text-indigo-100"
              : "border-slate-300 bg-slate-100/80 text-slate-700 dark:border-slate-700 dark:bg-[#182030] dark:text-slate-300"
          }`}
        >
          {/* Live / Offline source toggle */}
          <div className="flex overflow-hidden rounded border border-indigo-400/50 dark:border-indigo-500/40">
            <button
              type="button"
              onClick={() => {
                setSourceMode("live");
                if (tsMode === "utc") setTsMode("rel");
              }}
              className={`inline-flex items-center gap-1 px-2 py-0.5 text-[0.72rem] font-medium ${
                !isOffline
                  ? "bg-emerald-600 text-white"
                  : "bg-white text-slate-700 hover:bg-slate-100 dark:bg-[#1b2230] dark:text-slate-300 dark:hover:bg-slate-700"
              }`}
            >
              <Activity className="h-3 w-3" />
              实时监控
            </button>
            <button
              type="button"
              onClick={() => setSourceMode("offline")}
              className={`inline-flex items-center gap-1 px-2 py-0.5 text-[0.72rem] font-medium ${
                isOffline
                  ? "bg-indigo-600 text-white"
                  : "bg-white text-slate-700 hover:bg-slate-100 dark:bg-[#1b2230] dark:text-slate-300 dark:hover:bg-slate-700"
              }`}
            >
              <FileSpreadsheet className="h-3 w-3" />
              离线日志
            </button>
          </div>

          <span
            className="max-w-[260px] truncate font-mono-code font-semibold"
            title={offlineMeta.filePath}
          >
            {offlineMeta.fileName}
          </span>
          <span className="rounded bg-indigo-500/20 px-1.5 py-0 font-mono-code text-[0.6875rem] font-bold uppercase text-indigo-800 dark:text-indigo-200">
            {offlineMeta.format}
          </span>
          <span className="font-mono-code">
            <strong>{offlineMeta.totalFrames.toLocaleString()}</strong> 帧 ·{" "}
            <strong>{offlineMeta.durationSec.toFixed(2)}s</strong>
          </span>
          <span className="text-[0.72rem] text-slate-600 dark:text-slate-300">
            通道: {offlineMeta.channels.map((c) => `CAN${c}`).join(", ") || "-"}
          </span>
          {offlineMeta.startUtc && (
            <span className="hidden font-mono-code text-[0.72rem] text-slate-600 xl:inline dark:text-slate-300">
              UTC {offlineMeta.startUtc}
            </span>
          )}
          {offlineMeta.errFrames > 0 && (
            <span className="rounded bg-rose-500/20 px-1.5 py-0 font-mono-code text-[0.6875rem] font-semibold text-rose-700 dark:text-rose-300">
              ERR {offlineMeta.errFrames.toLocaleString()}
            </span>
          )}

          {/* CDD / Passive ISO-TP UDS Popover */}
          <div ref={cddMenuRef} className="relative">
            <button
              type="button"
              disabled={cddBusy}
              onClick={() => setCddOpen((v) => !v)}
              className={`inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[0.72rem] font-medium ${
                offlineMeta.cddActive
                  ? "border-cyan-500/60 bg-cyan-500/20 text-cyan-900 dark:text-cyan-200"
                  : "border-indigo-400/50 bg-white text-indigo-800 hover:bg-indigo-500/10 dark:border-indigo-500/40 dark:bg-[#253044] dark:text-indigo-200"
              }`}
              title="导入 Vector .cdd 诊断描述文件，或指定 Req/Resp CAN ID 对离线日志进行被动 ISO-TP / UDS 重组"
            >
              <Stethoscope className="h-3 w-3" />
              {offlineMeta.cddActive
                ? `UDS 重组 (${offlineMeta.diagFrames.toLocaleString()})`
                : "CDD / UDS重组"}
            </button>

            {cddOpen && (
              <div className="absolute left-0 top-full z-40 mt-1 w-80 rounded-md border border-slate-300 bg-white p-2.5 text-xs text-slate-900 shadow-xl dark:border-slate-600 dark:bg-[#1b2230] dark:text-slate-100">
                <div className="mb-2 flex items-center justify-between border-b border-slate-200 pb-1.5 dark:border-slate-700">
                  <span className="font-semibold">CDD 导入与被动 ISO-TP / UDS 重组</span>
                  {cddSummary && (
                    <button
                      type="button"
                      onClick={handleClearCdd}
                      className="text-[0.7rem] text-rose-600 hover:underline dark:text-rose-400"
                    >
                      卸载
                    </button>
                  )}
                </div>

                {cddSummary && (
                  <div className="mb-2 rounded border border-slate-200 bg-slate-50 p-2 text-[0.72rem] dark:border-slate-700 dark:bg-[#141923]">
                    <div className="truncate font-semibold">{cddSummary.fileName}</div>
                    <div className="mt-0.5 text-slate-600 dark:text-slate-300">
                      服务定义: {cddSummary.serviceCount} · 重组 UDS: {offlineMeta.diagFrames} · TP 帧: {offlineMeta.tpFrames}
                    </div>
                    {!cddSummary.active && (
                      <div className="mt-1 text-amber-700 dark:text-amber-300">
                        此 CDD 未内置 Request/Response CAN-ID，请在下方填入后启用重组。
                      </div>
                    )}
                  </div>
                )}

                <button
                  type="button"
                  disabled={cddBusy}
                  onClick={handleImportCdd}
                  className="mb-2.5 inline-flex w-full items-center justify-center gap-1.5 rounded bg-cyan-600 px-2.5 py-1.5 font-medium text-white hover:bg-cyan-500 disabled:opacity-45"
                >
                  <Upload className="h-3.5 w-3.5" />
                  导入 Vector .cdd 文件
                </button>

                <div className="border-t border-slate-200 pt-2 dark:border-slate-700">
                  <div className="mb-1 text-[0.7rem] text-slate-600 dark:text-slate-300">
                    请求 / 响应 CAN ID（Hex，可覆盖 CDD 或无 CDD 直接按标准 ISO 14229 重组）：
                  </div>
                  <div className="flex items-center gap-1.5">
                    <input
                      type="text"
                      value={udsReqInput}
                      onChange={(e) => setUdsReqInput(e.target.value)}
                      placeholder="Req 7E0"
                      className="w-24 rounded border border-slate-300 bg-white px-1.5 py-1 font-mono-code text-xs uppercase dark:border-slate-600 dark:bg-[#141923]"
                    />
                    <span className="text-slate-400">↔</span>
                    <input
                      type="text"
                      value={udsRespInput}
                      onChange={(e) => setUdsRespInput(e.target.value)}
                      placeholder="Resp 7E8"
                      className="w-24 rounded border border-slate-300 bg-white px-1.5 py-1 font-mono-code text-xs uppercase dark:border-slate-600 dark:bg-[#141923]"
                    />
                    <button
                      type="button"
                      disabled={cddBusy}
                      onClick={handleApplyManualUds}
                      className="ml-auto rounded bg-indigo-600 px-2.5 py-1 font-medium text-white hover:bg-indigo-500 disabled:opacity-45"
                    >
                      重组
                    </button>
                  </div>
                </div>
              </div>
            )}
          </div>

          {offlineMeta.cddActive && offlineMeta.cddReqId != null && offlineMeta.cddRespId != null && (
            <span className="hidden font-mono-code text-[0.7rem] text-cyan-800 lg:inline dark:text-cyan-300">
              0x{offlineMeta.cddReqId.toString(16).toUpperCase()}↔0x
              {offlineMeta.cddRespId.toString(16).toUpperCase()}
            </span>
          )}

          {hasArxml && (
            <button
              type="button"
              onClick={() => focusPanel("dbc")}
              className="inline-flex items-center gap-1 rounded border border-violet-500/50 bg-violet-500/15 px-2 py-0.5 text-[0.72rem] font-medium text-violet-800 hover:bg-violet-500/25 dark:text-violet-300"
              title="前往 DBC/ARXML 面板查看或微调各通道的 Cluster 映射"
            >
              <GitCompareArrows className="h-3 w-3" />
              ARXML 通道映射
            </button>
          )}

          <button
            type="button"
            onClick={handleCloseOfflineLog}
            className="ml-auto inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2 py-0.5 text-[0.72rem] text-slate-700 hover:bg-rose-50 hover:text-rose-700 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-200 dark:hover:bg-rose-950/60 dark:hover:text-rose-300"
            title="卸载离线日志并释放内存"
          >
            <X className="h-3 w-3" />
            关闭日志
          </button>
        </div>
      )}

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
          {channelOptions.map((ch) => (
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
          {isOffline && <option value="ErrorOnly">仅错误帧</option>}
          {isOffline && offlineMeta?.cddActive && (
            <>
              <option value="DiagOnly">仅诊断 (UDS+TP)</option>
              <option value="UdsOnly">仅重组 UDS</option>
              <option value="TpOnly">仅传输层 TP</option>
            </>
          )}
        </select>

        <div className="relative flex items-center">
          <Search className="pointer-events-none absolute left-2 h-3 w-3 text-slate-500 dark:text-slate-300" />
          <input
            type="text"
            placeholder={isOffline ? "ID / 区间 / @通道 (503@1)" : "ID / 区间 (100-1FF, 321)"}
            value={idQuery}
            onChange={(e) => setIdQuery(e.target.value)}
            className="w-44 rounded border border-slate-300 bg-white py-0.5 pr-2 pl-6 font-mono-code text-xs text-slate-900 placeholder:text-slate-400 outline-none focus:border-sky-500 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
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
          placeholder="载荷匹配 (55 ?? AA / 3E80)"
          value={dataPattern}
          onChange={(e) => setDataPattern(e.target.value)}
          className="w-40 rounded border border-slate-300 bg-white px-2 py-0.5 font-mono-code text-xs uppercase text-slate-900 placeholder:text-slate-400 outline-none focus:border-sky-500 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
        />

        {/* Offline relative time range filter & Go to Time */}
        {isOffline && viewMode === "trace" && (
          <div className="flex items-center gap-1 font-mono-code text-[0.72rem]">
            <input
              type="text"
              placeholder="From(s)"
              value={startSecInput}
              onChange={(e) => setStartSecInput(e.target.value)}
              className="w-16 rounded border border-slate-300 bg-white px-1.5 py-0.5 text-xs text-slate-900 placeholder:text-slate-400 outline-none focus:border-indigo-500 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
              title="相对起始时间（秒，闭区间）"
            />
            <span className="text-slate-400">~</span>
            <input
              type="text"
              placeholder="To(s)"
              value={endSecInput}
              onChange={(e) => setEndSecInput(e.target.value)}
              className="w-16 rounded border border-slate-300 bg-white px-1.5 py-0.5 text-xs text-slate-900 placeholder:text-slate-400 outline-none focus:border-indigo-500 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
              title="相对结束时间（秒，闭区间）"
            />
            <div className="relative ml-0.5 flex items-center">
              <Clock className="pointer-events-none absolute left-1.5 h-3 w-3 text-indigo-500" />
              <input
                ref={jumpTimeRef}
                type="text"
                placeholder="跳至(s)"
                value={jumpTimeInput}
                onChange={(e) => setJumpTimeInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") handleJumpToTime();
                }}
                className="w-20 rounded border border-indigo-400/60 bg-white py-0.5 pr-1.5 pl-5 text-xs text-slate-900 placeholder:text-slate-400 outline-none focus:border-indigo-500 dark:border-indigo-500/50 dark:bg-[#141923] dark:text-slate-100"
                title="按相对时间（秒）定位最接近的报文 — 按 Enter 跳转 (Ctrl+G)"
              />
            </div>
          </div>
        )}

        <div className="relative flex items-center gap-0.5">
          <div className="relative flex items-center">
            <Highlighter className="pointer-events-none absolute left-2 h-3 w-3 text-amber-500" />
            <input
              type="text"
              placeholder={isOffline ? "全文查找 / 高亮" : "高亮关键字"}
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
                title="上一个匹配 (Shift+Enter)"
              >
                <ChevronUp className="h-3.5 w-3.5" />
              </button>
              <button
                type="button"
                onClick={() => jumpHighlight(1)}
                className="rounded border border-slate-300 bg-white p-0.5 text-slate-700 hover:bg-amber-500/20 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-200"
                title="下一个匹配 (Enter)"
              >
                <ChevronDown className="h-3.5 w-3.5" />
              </button>
              {isOffline && offlineSearch && (
                <span className="ml-0.5 font-mono-code text-[0.7rem] text-amber-700 dark:text-amber-300">
                  {offlineSearch.found
                    ? `${offlineSearch.ordinal}/${offlineSearch.totalMatches}`
                    : "0 匹配"}
                </span>
              )}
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
              onClick={cycleTsMode}
              className="rounded border border-slate-300 bg-white px-2 py-0.5 text-[0.75rem] text-slate-800 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100 dark:hover:bg-slate-700"
              title="切换时间列显示模式"
            >
              {tsMode === "rel" ? "相对时间" : tsMode === "delta" ? "增量 Δt" : "UTC 时间"}
            </button>
          )}

          <span className="font-mono-code text-[0.75rem] text-slate-700 dark:text-slate-200">
            {viewMode === "trace"
              ? `${totalRows.toLocaleString()} / ${totalUnfiltered.toLocaleString()}`
              : `${mergeRows.length} 组`}
          </span>

          {viewMode === "trace" && selectedSeqs.size > 1 && (
            <span className="inline-flex items-center gap-1 rounded bg-sky-500/20 px-1.5 py-0.5 font-mono-code text-[0.7rem] font-semibold text-sky-800 dark:text-sky-200">
              已选 {selectedSeqs.size}
              <button
                type="button"
                onClick={() => setSelectedSeqs(selectedSeq !== null ? new Set([selectedSeq]) : new Set())}
                className="hover:text-rose-500"
                title="取消多选"
              >
                <X className="h-2.5 w-2.5" />
              </button>
            </span>
          )}

          {!isOffline && viewMode === "trace" && (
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

          {!isOffline && (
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
          )}

          {exportNotice && (
            <span className="rounded bg-emerald-500/15 px-2 py-0.5 text-[0.72rem] font-medium text-emerald-700 dark:text-emerald-300">
              {exportNotice}
            </span>
          )}

          <button
            type="button"
            disabled={importing}
            onClick={handleImportDialog}
            className="inline-flex items-center gap-1 rounded border border-indigo-500/50 bg-indigo-500/10 px-2 py-0.5 text-[0.75rem] font-medium text-indigo-800 hover:bg-indigo-500/20 disabled:cursor-not-allowed disabled:opacity-45 dark:text-indigo-300"
            title="导入 .blf / .asc / .csv / .zlog 日志文件直接查看（也可直接拖拽文件到窗口）"
          >
            <FolderOpen className="h-3 w-3" />
            {importing ? "导入中..." : "导入日志"}
          </button>

          <div ref={exportMenuRef} className="relative">
            <button
              type="button"
              disabled={exporting || storedTotal === 0}
              onClick={() => setExportOpen((v) => !v)}
              className="inline-flex items-center gap-1 rounded border border-emerald-500/50 bg-emerald-500/10 px-2 py-0.5 text-[0.75rem] font-medium text-emerald-800 hover:bg-emerald-500/20 disabled:cursor-not-allowed disabled:opacity-45 dark:text-emerald-300"
              title={
                isOffline
                  ? "将当前离线日志（全量或过滤结果）导出为 .asc / .csv / .zlog"
                  : "将当前已抓取的监控报文导出为 .asc / .csv / .zlog"
              }
            >
              <Download className="h-3 w-3" />
              {exporting ? "导出中..." : "导出"}
            </button>
            {exportOpen && (
              <div className="absolute right-0 top-full z-40 mt-1 w-60 rounded-md border border-slate-300 bg-white p-2 text-xs shadow-lg dark:border-slate-600 dark:bg-[#1b2230]">
                <div className="mb-1.5 border-b border-slate-200 pb-1.5 dark:border-slate-700">
                  <div className="mb-1 text-[0.72rem] font-semibold text-slate-600 dark:text-slate-300">
                    {isOffline ? "导出当前离线日志" : "导出当前监控缓存"}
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

          {!isOffline && (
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
          )}

          <button
            type="button"
            onClick={() => setInspectorOpen((v) => !v)}
            className={`inline-flex items-center gap-1 rounded px-2 py-0.5 text-[0.75rem] font-medium ${
              inspectorOpen
                ? "bg-sky-600 text-white"
                : "border border-slate-300 bg-white text-slate-800 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100 dark:hover:bg-slate-700"
            }`}
            title="显示 / 隐藏右侧位布局图与字节详情栏"
          >
            <PanelRight className="h-3 w-3" />
            详情
          </button>
        </div>
      </div>

      {/* Main Left-Right Split: Trace/Merge Table (Left) + Bit Layout & Byte Inspector (Right) */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        <div className="flex min-w-0 flex-1 flex-col overflow-hidden">
          {/* Table Header (synced horizontally with body scroll) */}
          <div
            ref={headerScrollRef}
            className="shrink-0 overflow-hidden border-b border-slate-300 bg-slate-200/80 dark:border-slate-700 dark:bg-[#20293a]"
          >
            {viewMode === "trace" ? (
              <div
                style={{ gridTemplateColumns: traceGridCols, minWidth: `${traceMinWidth}px` }}
                className="grid items-center px-2 py-1 text-[0.75rem] font-semibold text-slate-800 dark:text-slate-200"
              >
                {renderTraceHeaderCell("seq", "序号", "index")}
                {renderTraceHeaderCell(
                  "time",
                  tsMode === "rel"
                    ? "时间戳 (s.ms.us)"
                    : tsMode === "delta"
                      ? "增量 Δt"
                      : "UTC 时间",
                  "time"
                )}
                {renderTraceHeaderCell("channel", "通道", "channel")}
                {renderTraceHeaderCell("dir", "方向", "dir")}
                {renderTraceHeaderCell("id", "帧 ID (Hex)", "id")}
                {renderTraceHeaderCell("attr", "属性", "type")}
                {renderTraceHeaderCell("len", "长度", "dlc", "text-right")}
                {renderTraceHeaderCell("data", "数据 (Hex · 8B 分组)")}
                {renderTraceHeaderCell(
                  "dbc",
                  showDbc && dbcs.length > 0 ? "DBC 解码 / ASCII" : "ASCII"
                )}
              </div>
            ) : (
              <div
                style={{ gridTemplateColumns: mergeGridCols, minWidth: `${mergeMinWidth}px` }}
                className="grid items-center px-2 py-1 text-[0.75rem] font-semibold text-slate-800 dark:text-slate-200"
              >
                <span />
                {renderMergeHeaderCell("channel", "通道")}
                {renderMergeHeaderCell("dir", "方向")}
                {renderMergeHeaderCell("id", "帧 ID (Hex)")}
                {renderMergeHeaderCell("attr", "属性")}
                {renderMergeHeaderCell("len", "长度", "text-right")}
                {renderMergeHeaderCell("count", "计数", "text-right")}
                {renderMergeHeaderCell("period", "周期 Δt", "text-right")}
                {renderMergeHeaderCell("data", "最新数据 (变化字节高亮)")}
                {renderMergeHeaderCell(
                  "dbc",
                  showDbc && dbcs.length > 0 ? "DBC 报文 / ASCII" : "ASCII"
                )}
              </div>
            )}
          </div>

          {/* Virtualized Body (Trace) / Collapsible Tree Body (Merge) */}
          <div
            ref={scrollRef}
            onWheel={handleUserWheel}
            onScroll={(e) => {
              if (headerScrollRef.current) {
                headerScrollRef.current.scrollLeft = e.currentTarget.scrollLeft;
              }
            }}
            className="relative flex-1 overflow-auto font-mono-code text-[0.8125rem]"
          >
        {(viewMode === "trace" ? totalRows : mergeRows.length) === 0 ? (
          <div className="flex h-full items-center justify-center text-slate-600 dark:text-slate-300">
            {isOffline
              ? "当前过滤条件下无匹配报文"
              : status?.running
                ? "等待符合过滤条件的总线报文..."
                : "请在左侧连接设备并启动通道，或点击「导入日志」/ 拖拽 .blf .asc .csv .zlog 文件查看"}
          </div>
        ) : viewMode === "trace" ? (
          <div
            style={{
              height: `${virtualizer.getTotalSize()}px`,
              minWidth: `${traceMinWidth}px`,
              position: "relative",
            }}
          >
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
              const isSelected = row.seq === selectedSeq || selectedSeqs.has(row.seq);
              const hl = isHighlighted(row.id, row.isExtended, row.data);
              const dec = showDbc ? row.decoded : null;
              const isUdsRow = !!row.diagType;
              const customColorCls = rowColorClass(rowColors.get(row.seq) ?? idColors.get(row.id));
              const rowBg = isSelected
                ? "bg-sky-500/25 ring-1 ring-inset ring-sky-500/40"
                : customColorCls
                  ? customColorCls
                  : row.isError
                    ? "bg-rose-500/12 hover:bg-rose-500/20"
                    : row.diagType === "neg"
                      ? "bg-rose-500/15 hover:bg-rose-500/25"
                      : row.diagType === "pos"
                        ? "bg-emerald-500/12 hover:bg-emerald-500/20"
                        : row.diagType === "req"
                          ? "bg-cyan-500/12 hover:bg-cyan-500/20"
                          : hl
                            ? "bg-amber-400/20 dark:bg-amber-500/20"
                            : vItem.index % 2 === 0
                              ? "bg-transparent hover:bg-slate-100 dark:hover:bg-slate-800/70"
                              : "bg-slate-50 hover:bg-slate-100 dark:bg-[#19202d] dark:hover:bg-slate-800/70";
              return (
                <div
                  key={vItem.key}
                  onClick={(e) => handleTraceRowClick(e, row, vItem.index)}
                  onContextMenu={(e) => handleTraceRowContextMenu(e, row, vItem.index)}
                  style={{
                    position: "absolute",
                    top: 0,
                    left: 0,
                    width: "100%",
                    height: `${rowHeight}px`,
                    transform: `translateY(${vItem.start}px)`,
                    gridTemplateColumns: traceGridCols,
                  }}
                  className={`grid cursor-pointer items-center border-b border-slate-200/80 px-2 dark:border-slate-700/60 ${rowBg}`}
                >
                  <span className="truncate pr-1 text-slate-600 dark:text-slate-300">{row.seq}</span>
                  <span
                    className="truncate pr-1 text-slate-700 dark:text-slate-200"
                    title={row.utcMs != null ? formatUtcFull(row.utcMs) : undefined}
                  >
                    {tsMode === "utc" && row.utcMs != null
                      ? formatUtcShort(row.utcMs)
                      : tsMode === "delta"
                        ? isUdsRow
                          ? "-"
                          : formatDelta(row.deltaUs)
                        : formatTimestamp(row.timestampUs)}
                  </span>
                  <span className="truncate pr-1">
                    <span
                      className={`inline-block rounded px-1.5 py-0 text-[0.6875rem] font-bold ${channelBadgeClass(
                        row.channel
                      )}`}
                    >
                      CAN{row.channel}
                    </span>
                  </span>
                  <span
                    className={`truncate pr-1 font-semibold ${
                      row.isError
                        ? "text-rose-600 dark:text-rose-400"
                        : isUdsRow
                          ? row.diagType === "neg"
                            ? "text-rose-600 dark:text-rose-300"
                            : row.diagType === "pos"
                              ? "text-emerald-700 dark:text-emerald-300"
                              : "text-cyan-700 dark:text-cyan-300"
                          : row.direction === "Tx"
                            ? "text-amber-700 dark:text-amber-300"
                            : "text-sky-700 dark:text-sky-300"
                    }`}
                  >
                    {row.isError ? "ERR" : isUdsRow ? "UDS" : row.direction.toUpperCase()}
                  </span>
                  <span className="truncate pr-1 font-semibold text-slate-950 dark:text-white">
                    {formatId(row.id, row.isExtended)}
                  </span>
                  <span className="flex min-w-0 items-center gap-1 overflow-hidden pr-1 text-[0.6875rem]">
                    {isUdsRow ? (
                      <>
                        <span
                          className={`rounded px-1 font-semibold uppercase ${
                            row.diagType === "neg"
                              ? "bg-rose-600/25 text-rose-800 dark:text-rose-200"
                              : row.diagType === "pos"
                                ? "bg-emerald-600/25 text-emerald-800 dark:text-emerald-200"
                                : "bg-cyan-600/25 text-cyan-800 dark:text-cyan-200"
                          }`}
                        >
                          UDS.{row.diagType}
                        </span>
                        {row.diagSrc && row.diagDst && (
                          <span className="truncate text-[0.65rem] text-slate-600 dark:text-slate-300">
                            {row.diagSrc}→{row.diagDst}
                          </span>
                        )}
                      </>
                    ) : row.isError ? (
                      <span className="rounded bg-rose-600/25 px-1 font-semibold text-rose-800 dark:text-rose-200">
                        ERR
                      </span>
                    ) : (
                      <>
                        <span
                          className={`rounded px-1 font-medium ${
                            row.isFd
                              ? "bg-violet-500/25 text-violet-800 dark:text-violet-200"
                              : "bg-slate-500/20 text-slate-700 dark:text-slate-200"
                          }`}
                        >
                          {row.isFd ? "FD" : "CAN"}
                        </span>
                        {row.tpKind && (
                          <span className="rounded bg-indigo-500/25 px-1 font-semibold text-indigo-800 dark:text-indigo-200">
                            {row.tpKind}
                          </span>
                        )}
                        {row.isBrs && (
                          <span className="rounded bg-amber-500/25 px-1 font-medium text-amber-800 dark:text-amber-200">
                            BRS
                          </span>
                        )}
                        {row.isEsi && (
                          <span className="rounded bg-orange-500/25 px-1 font-medium text-orange-800 dark:text-orange-200">
                            ESI
                          </span>
                        )}
                        {!row.tpKind && (
                          <span className="rounded bg-slate-500/20 px-1 text-slate-700 dark:text-slate-200">
                            {row.isExtended ? "EXT" : "STD"}
                          </span>
                        )}
                        {row.isRemote && (
                          <span className="rounded bg-rose-500/25 px-1 font-medium text-rose-700 dark:text-rose-200">
                            RTR
                          </span>
                        )}
                      </>
                    )}
                  </span>
                  <span className="truncate pr-2 text-right text-slate-700 dark:text-slate-200">
                    {row.len}
                  </span>
                  <span className="truncate pr-2 whitespace-pre text-slate-900 dark:text-slate-100">
                    {row.tpFormatted ?? formatHexGrouped(row.data)}
                  </span>
                  <span
                    className="truncate text-[0.75rem]"
                    title={
                      isUdsRow
                        ? `${row.diagName ?? ""} [${row.diagId ?? ""}] ${row.diagSrc ?? ""}→${row.diagDst ?? ""} #${row.diagConn ?? ""}`
                        : dec
                          ? `${dec.messageName}: ${dec.signals.map((s) => `${s.name}=${s.formatted}`).join(", ")}`
                          : formatAscii(row.data)
                    }
                  >
                    {isUdsRow ? (
                      <span className="inline-flex items-center gap-1">
                        {row.diagId && (
                          <span className="rounded bg-slate-500/20 px-1 font-mono-code text-[0.6875rem] font-semibold text-slate-800 dark:text-slate-200">
                            {row.diagId}
                          </span>
                        )}
                        <span
                          className={`truncate font-sans font-semibold ${
                            row.diagType === "neg"
                              ? "text-rose-700 dark:text-rose-300"
                              : row.diagType === "pos"
                                ? "text-emerald-800 dark:text-emerald-300"
                                : "text-cyan-800 dark:text-cyan-300"
                          }`}
                        >
                          {row.diagName}
                        </span>
                      </span>
                    ) : dec ? (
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
          <div style={{ minWidth: `${mergeMinWidth}px` }}>
            {mergeRows.map((row, idx) => {
              const isSelected = row.key === selectedMergeKey;
              const hl = isHighlighted(row.id, row.isExtended, row.data);
              const flashArr = !isOffline ? flashTimesRef.current.get(row.key) : undefined;
              const dec = showDbc ? row.decoded : null;
              const isExpanded = !!dec && expandedMergeKeys.has(row.key);
              return (
                <div key={row.key}>
                  <div
                    onClick={() => setSelectedMergeKey(row.key)}
                    style={{ gridTemplateColumns: mergeGridCols }}
                    className={`grid min-h-[var(--trace-row-height)] cursor-pointer items-center border-b border-slate-200/80 px-2 dark:border-slate-700/60 ${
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
                    <span className="truncate pr-1">
                      <span
                        className={`inline-block rounded px-1.5 py-0 text-[0.6875rem] font-bold ${channelBadgeClass(
                          row.channel
                        )}`}
                      >
                        CAN{row.channel}
                      </span>
                    </span>
                    <span
                      className={`truncate pr-1 font-semibold ${
                        row.direction === "Tx"
                          ? "text-amber-700 dark:text-amber-300"
                          : "text-sky-700 dark:text-sky-300"
                      }`}
                    >
                      {row.direction.toUpperCase()}
                    </span>
                    <span className="truncate pr-1 font-semibold text-slate-950 dark:text-white">
                      {formatId(row.id, row.isExtended)}
                    </span>
                    <span className="flex min-w-0 items-center gap-1 overflow-hidden pr-1 text-[0.6875rem]">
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
                    <span className="truncate pr-2 text-right text-slate-700 dark:text-slate-200">
                      {row.len}
                    </span>
                    <span className="truncate pr-2 text-right font-semibold text-sky-700 dark:text-sky-300">
                      {row.count.toLocaleString()}
                    </span>
                    <span
                      className="truncate pr-2 text-right text-slate-700 dark:text-slate-200"
                      title={`Min: ${(row.minPeriodUs / 1000).toFixed(2)} ms / Max: ${(row.maxPeriodUs / 1000).toFixed(2)} ms`}
                    >
                      {row.periodUs > 0 ? `${(row.periodUs / 1000).toFixed(2)} ms` : "-"}
                    </span>
                    <span className="flex min-w-0 items-center overflow-hidden pr-2 whitespace-nowrap">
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

                  {/* Inline collapsible signal tree for Merge Mode */}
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
                              title={isOffline ? "从整份离线日志提取完整波形" : "添加到实时曲线并查看"}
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
        </div>

        {/* Draggable Splitter + Right-Side 8-bit Signal Bit Layout Grid & Byte Inspector */}
        {inspectorOpen && (
          <>
            <div
              onMouseDown={startResizeInspector}
              className="w-1.5 shrink-0 cursor-col-resize border-l border-slate-300 bg-slate-200/60 transition-colors hover:bg-sky-500/50 dark:border-slate-700 dark:bg-slate-800/80 dark:hover:bg-sky-500/60"
              title="左右拖拽调整详情栏宽度"
            />
            <div style={{ width: `${inspectorWidth}px` }} className="h-full shrink-0 overflow-hidden">
              <FrameDetailInspector
                item={viewMode === "trace" ? selectedTraceRow : selectedMergeRow}
                showDbc={showDbc}
                isOffline={isOffline}
                onPlotSignal={handlePlotSignal}
                onCopyText={(label) => showToast(`已复制${label}`)}
                onClose={() => setInspectorOpen(false)}
              />
            </div>
          </>
        )}
      </div>

      {/* Row Right-Click Context Menu */}
      {contextMenu && (
        <div
          onMouseDown={(e) => e.stopPropagation()}
          style={{ left: contextMenu.x, top: contextMenu.y }}
          className="fixed z-50 w-60 rounded-md border border-slate-300 bg-white py-1 text-xs text-slate-900 shadow-2xl dark:border-slate-600 dark:bg-[#1b2230] dark:text-slate-100"
        >
          <div className="border-b border-slate-200 px-2.5 py-1 font-mono-code text-[0.7rem] text-slate-500 dark:border-slate-700 dark:text-slate-400">
            #{contextMenu.row.seq} · CAN{contextMenu.row.channel} ·{" "}
            {formatId(contextMenu.row.id, contextMenu.row.isExtended)}
            {selectedSeqs.size > 1 ? ` (已选 ${selectedSeqs.size} 行)` : ""}
          </div>

          <button
            type="button"
            onClick={() => {
              setIdQuery(formatId(contextMenu.row.id, contextMenu.row.isExtended));
              setIdExclude(false);
              setContextMenu(null);
            }}
            className="flex w-full items-center gap-2 px-2.5 py-1.5 text-left hover:bg-sky-500/15"
          >
            <Filter className="h-3.5 w-3.5 text-sky-500" />
            仅看此 ID ({formatId(contextMenu.row.id, contextMenu.row.isExtended)})
          </button>

          {isOffline && (
            <button
              type="button"
              onClick={() => {
                setIdQuery(
                  `${contextMenu.row.id.toString(16).toUpperCase()}@${contextMenu.row.channel}`
                );
                setIdExclude(false);
                setContextMenu(null);
              }}
              className="flex w-full items-center gap-2 px-2.5 py-1.5 text-left hover:bg-sky-500/15"
            >
              <Filter className="h-3.5 w-3.5 text-indigo-500" />
              仅看 {contextMenu.row.id.toString(16).toUpperCase()}@CAN{contextMenu.row.channel}
            </button>
          )}

          <button
            type="button"
            onClick={() => {
              const tok = formatId(contextMenu.row.id, contextMenu.row.isExtended);
              setIdQuery((prev) => {
                const trimmed = prev.trim();
                if (!trimmed || !idExclude) return tok;
                return trimmed.includes(tok) ? trimmed : `${trimmed}, ${tok}`;
              });
              setIdExclude(true);
              setContextMenu(null);
            }}
            className="flex w-full items-center gap-2 px-2.5 py-1.5 text-left hover:bg-rose-500/15"
          >
            <Filter className="h-3.5 w-3.5 text-rose-500" />
            排除此 ID（加入黑名单）
          </button>

          <button
            type="button"
            onClick={() => {
              setHighlightQuery(formatId(contextMenu.row.id, contextMenu.row.isExtended));
              setContextMenu(null);
            }}
            className="flex w-full items-center gap-2 px-2.5 py-1.5 text-left hover:bg-amber-500/15"
          >
            <Highlighter className="h-3.5 w-3.5 text-amber-500" />
            高亮 / 查找此 ID
          </button>

          <div className="my-1 border-t border-slate-200 dark:border-slate-700" />

          {/* Colorize selected rows or all rows with same ID */}
          <div className="px-2.5 py-1">
            <div className="mb-1 flex items-center gap-1.5 text-[0.7rem] text-slate-600 dark:text-slate-300">
              <Palette className="h-3 w-3 text-violet-500" />
              标记此 ID 颜色 / 选中行颜色
            </div>
            <div className="flex items-center gap-1.5">
              {ROW_COLOR_TAGS.map((tag) => (
                <button
                  key={tag.id}
                  type="button"
                  title={`用${tag.label}标记所有 ID=${formatId(contextMenu.row.id, contextMenu.row.isExtended)} 报文（Shift+点击仅标记选中行）`}
                  onClick={(e) => {
                    if (e.shiftKey) {
                      setRowColors((prev) => {
                        const next = new Map(prev);
                        const targets =
                          selectedSeqs.size > 0 ? Array.from(selectedSeqs) : [contextMenu.row.seq];
                        for (const s of targets) next.set(s, tag.id);
                        return next;
                      });
                    } else {
                      setIdColors((prev) => {
                        const next = new Map(prev);
                        next.set(contextMenu.row.id, tag.id);
                        return next;
                      });
                    }
                    setContextMenu(null);
                  }}
                  className={`h-4 w-4 rounded-full ${tag.swatch} ring-1 ring-black/20 transition hover:scale-110`}
                />
              ))}
              <button
                type="button"
                onClick={() => {
                  setIdColors((prev) => {
                    const next = new Map(prev);
                    next.delete(contextMenu.row.id);
                    return next;
                  });
                  setRowColors((prev) => {
                    const next = new Map(prev);
                    const targets =
                      selectedSeqs.size > 0 ? Array.from(selectedSeqs) : [contextMenu.row.seq];
                    for (const s of targets) next.delete(s);
                    return next;
                  });
                  setContextMenu(null);
                }}
                className="ml-auto rounded border border-slate-300 px-1.5 py-0 text-[0.6875rem] text-slate-600 hover:bg-slate-100 dark:border-slate-600 dark:text-slate-300 dark:hover:bg-slate-700"
              >
                清除
              </button>
            </div>
          </div>

          <div className="my-1 border-t border-slate-200 dark:border-slate-700" />

          <button
            type="button"
            onClick={() => {
              const idStr = formatId(contextMenu.row.id, contextMenu.row.isExtended);
              navigator.clipboard?.writeText(idStr).catch(() => {});
              showToast(`已复制 ID: ${idStr}`);
              setContextMenu(null);
            }}
            className="flex w-full items-center gap-2 px-2.5 py-1.5 text-left hover:bg-slate-100 dark:hover:bg-slate-700"
          >
            <Copy className="h-3.5 w-3.5 text-slate-500" />
            复制帧 ID
          </button>

          <button
            type="button"
            onClick={() => {
              const hex = formatHexGrouped(contextMenu.row.data);
              navigator.clipboard?.writeText(hex).catch(() => {});
              showToast("已复制载荷 Hex");
              setContextMenu(null);
            }}
            className="flex w-full items-center gap-2 px-2.5 py-1.5 text-left hover:bg-slate-100 dark:hover:bg-slate-700"
          >
            <Copy className="h-3.5 w-3.5 text-slate-500" />
            复制载荷 (Hex)
          </button>

          <button
            type="button"
            onClick={() => {
              copySelectedRowsAsCsv(contextMenu.row);
              setContextMenu(null);
            }}
            className="flex w-full items-center gap-2 px-2.5 py-1.5 text-left hover:bg-slate-100 dark:hover:bg-slate-700"
          >
            <FileSpreadsheet className="h-3.5 w-3.5 text-emerald-600 dark:text-emerald-400" />
            复制选中行为 CSV{dbcs.length > 0 && showDbc ? " (含 DBC 信号)" : ""}
          </button>

          {!contextMenu.row.isError && !contextMenu.row.diagType && (
            <>
              <div className="my-1 border-t border-slate-200 dark:border-slate-700" />
              <button
                type="button"
                onClick={() => {
                  sendRowToTxPanel(contextMenu.row);
                  setContextMenu(null);
                }}
                className="flex w-full items-center gap-2 px-2.5 py-1.5 text-left font-medium text-amber-700 hover:bg-amber-500/15 dark:text-amber-300"
              >
                <Send className="h-3.5 w-3.5 text-amber-500" />
                发送到报文发送中心 (Tx)
              </button>
            </>
          )}
        </div>
      )}
    </div>
  );
}
