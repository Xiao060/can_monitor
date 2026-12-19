import { useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import uPlot from "uplot";
import {
  Camera,
  Crosshair,
  Download,
  LineChart,
  Pause,
  Play,
  Plus,
  Trash2,
  X,
} from "lucide-react";
import { canApi, isTauriRuntime } from "../api/canApi";
import { PLOT_PALETTE, useWorkbench } from "../context/WorkbenchContext";
import type { PlotSeriesDataDto, PlotSeriesDef, PlotSnapshotDto } from "../types/can";

function alignPlotData(series: PlotSeriesDataDto[]): uPlot.AlignedData {
  if (series.length === 0) return [[]];
  // Collect sorted unique timestamps (quantized to 0.1ms so simultaneous messages align cleanly)
  const timeSet = new Set<number>();
  for (const s of series) {
    for (let i = 0; i < s.times.length; i++) {
      timeSet.add(Math.round(s.times[i] * 10000) / 10000);
    }
  }
  const x = Array.from(timeSet).sort((a, b) => a - b);
  if (x.length === 0) {
    return [[], ...series.map(() => [])];
  }
  const xIndex = new Map<number, number>();
  for (let i = 0; i < x.length; i++) {
    xIndex.set(x[i], i);
  }
  const ys: (number | null)[][] = series.map((s) => {
    const arr: (number | null)[] = new Array(x.length).fill(null);
    for (let i = 0; i < s.times.length; i++) {
      const idx = xIndex.get(Math.round(s.times[i] * 10000) / 10000);
      if (idx !== undefined) {
        arr[idx] = s.values[i];
      }
    }
    return arr;
  });
  return [x, ...ys];
}

function sampleAtTime(s: PlotSeriesDataDto, t: number): number | null {
  if (s.times.length === 0) return null;
  let lo = 0;
  let hi = s.times.length - 1;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (s.times[mid] < t) lo = mid + 1;
    else hi = mid;
  }
  if (lo > 0 && Math.abs(s.times[lo - 1] - t) < Math.abs(s.times[lo] - t)) {
    return s.values[lo - 1];
  }
  return s.values[lo];
}

function triggerDownload(filename: string, url: string) {
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
}

export function PlotPanel() {
  const {
    status,
    theme,
    fontScale,
    dbcs,
    plotSeries,
    addPlotSeries,
    removePlotSeries,
    loadDemoDbc,
    setErrorMsg,
  } = useWorkbench();

  const [windowSec, setWindowSec] = useState(30);
  const [paused, setPaused] = useState(false);
  const [snapshot, setSnapshot] = useState<PlotSnapshotDto | null>(null);
  const [showAddForm, setShowAddForm] = useState(false);
  const [addTab, setAddTab] = useState<"dbc" | "raw">("dbc");
  const [exportToast, setExportToast] = useState<string | null>(null);

  // Dual cursors A & B
  const [cursorsOn, setCursorsOn] = useState(false);
  const [cursorA, setCursorA] = useState<number | null>(null);
  const [cursorB, setCursorB] = useState<number | null>(null);
  const [nextCursorSlot, setNextCursorSlot] = useState<"A" | "B">("A");
  // Independent right Y2 axis assignment per seriesId
  const [rightAxisIds, setRightAxisIds] = useState<Set<string>>(() => new Set());

  const toggleSeriesAxis = (seriesId: string) => {
    setRightAxisIds((prev) => {
      const next = new Set(prev);
      if (next.has(seriesId)) next.delete(seriesId);
      else next.add(seriesId);
      return next;
    });
  };

  // Add-from-DBC state
  const [dbcIdx, setDbcIdx] = useState(0);
  const [msgIdx, setMsgIdx] = useState(0);
  const [sigIdx, setSigIdx] = useState(0);
  const [addChannel, setAddChannel] = useState<number | null>(null);

  // Add-Raw-Bits state
  const [rawLabel, setRawLabel] = useState("Raw_Sig");
  const [rawMsgId, setRawMsgId] = useState("100");
  const [rawExt, setRawExt] = useState(false);
  const [rawStartBit, setRawStartBit] = useState(0);
  const [rawLen, setRawLen] = useState(16);
  const [rawBigEndian, setRawBigEndian] = useState(false);
  const [rawSigned, setRawSigned] = useState(false);
  const [rawFactor, setRawFactor] = useState(1);
  const [rawOffset, setRawOffset] = useState(0);
  const [rawUnit, setRawUnit] = useState("");

  const chartHostRef = useRef<HTMLDivElement | null>(null);
  const uplotRef = useRef<uPlot | null>(null);
  const cursorsRef = useRef({ cursorsOn, cursorA, cursorB, nextCursorSlot });
  cursorsRef.current = { cursorsOn, cursorA, cursorB, nextCursorSlot };

  const seriesSignature = useMemo(
    () =>
      plotSeries
        .map((s) => `${s.seriesId}:${s.color}:${s.label}:${rightAxisIds.has(s.seriesId) ? "y2" : "y"}`)
        .join("|"),
    [plotSeries, rightAxisIds]
  );

  // Switch to full-history window when an offline log series is plotted
  useEffect(() => {
    if (!isTauriRuntime()) return;
    let unlisten: (() => void) | null = null;
    listen<boolean>("can-monitor:plot-full-window", () => {
      setWindowSec(0);
      setPaused(false);
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      unlisten?.();
    };
  }, []);

  // Poll plot data at ~25 FPS while active
  useEffect(() => {
    if (!isTauriRuntime() || paused) return;
    let cancelled = false;
    const fetchSnap = async () => {
      try {
        const snap = await canApi.getPlotSnapshot(windowSec, 1200);
        if (!cancelled) setSnapshot(snap);
      } catch {
        // Ignore transient poll error
      }
    };
    fetchSnap();
    const timer = window.setInterval(fetchSnap, 40);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [windowSec, paused, seriesSignature]);

  // Build / rebuild uPlot instance when theme or series list changes
  useEffect(() => {
    const host = chartHostRef.current;
    if (!host) return;
    if (uplotRef.current) {
      uplotRef.current.destroy();
      uplotRef.current = null;
    }
    if (plotSeries.length === 0) return;

    const isDark = theme === "dark";
    const axisStroke = isDark ? "#cbd5e1" : "#334155";
    const gridStroke = isDark ? "rgba(148,163,184,0.16)" : "rgba(15,23,42,0.12)";

    const hasY2 = plotSeries.some((s) => rightAxisIds.has(s.seriesId));
    const axisFont = `${Math.round(12 * fontScale)}px monospace`;
    const axisSize = Math.round(64 * fontScale);
    const rect = host.getBoundingClientRect();
    const axes: uPlot.Axis[] = [
      {
        stroke: axisStroke,
        font: axisFont,
        grid: { stroke: gridStroke, width: 1 },
        ticks: { stroke: gridStroke },
        size: Math.round(40 * fontScale),
        values: (_u, vals) => vals.map((v) => `${v.toFixed(2)}s`),
      },
      {
        scale: "y",
        stroke: axisStroke,
        font: axisFont,
        grid: { stroke: gridStroke, width: 1 },
        ticks: { stroke: gridStroke },
        size: axisSize,
      },
    ];
    if (hasY2) {
      axes.push({
        scale: "y2",
        side: 1,
        stroke: "#f59e0b",
        font: axisFont,
        grid: { show: false },
        ticks: { stroke: gridStroke },
        size: axisSize,
      });
    }

    const opts: uPlot.Options = {
      width: Math.max(300, Math.floor(rect.width)),
      height: Math.max(180, Math.floor(rect.height)),
      scales: {
        x: { time: false },
        y: { auto: true },
        ...(hasY2 ? { y2: { auto: true } } : {}),
      },
      axes,
      cursor: {
        drag: { x: true, y: false },
      },
      series: [
        { label: "Time (s)" },
        ...plotSeries.map((s) => ({
          label: s.unit ? `${s.label} (${s.unit})` : s.label,
          scale: rightAxisIds.has(s.seriesId) ? "y2" : "y",
          stroke: s.color,
          width: 2,
          spanGaps: true,
          points: { show: false },
        })),
      ],
      hooks: {
        draw: [
          (u) => {
            const { cursorsOn: on, cursorA: a, cursorB: b } = cursorsRef.current;
            if (!on) return;
            const ctx = u.ctx;
            const { top, height, left, width } = u.bbox;
            const drawLine = (t: number | null, color: string, tag: string) => {
              if (t === null) return;
              const px = u.valToPos(t, "x", true);
              if (px < left || px > left + width) return;
              ctx.save();
              ctx.strokeStyle = color;
              ctx.lineWidth = 1.5;
              ctx.setLineDash([4, 3]);
              ctx.beginPath();
              ctx.moveTo(px, top);
              ctx.lineTo(px, top + height);
              ctx.stroke();
              ctx.setLineDash([]);
              ctx.fillStyle = color;
              ctx.font = "bold 11px monospace";
              ctx.fillText(tag, px + 4, top + 14);
              ctx.restore();
            };
            drawLine(a, "#f59e0b", "A");
            drawLine(b, "#ec4899", "B");
          },
        ],
      },
    };

    const u = new uPlot(opts, [[]], host);
    uplotRef.current = u;

    // Click to place Cursor A / B when dual cursor mode is enabled
    const onOverClick = (ev: MouseEvent) => {
      if (!cursorsRef.current.cursorsOn) return;
      const box = u.over.getBoundingClientRect();
      const xPos = ev.clientX - box.left;
      const tVal = u.posToVal(xPos, "x");
      if (!Number.isFinite(tVal)) return;
      if (cursorsRef.current.nextCursorSlot === "A") {
        setCursorA(tVal);
        setNextCursorSlot("B");
      } else {
        setCursorB(tVal);
        setNextCursorSlot("A");
      }
    };
    u.over.addEventListener("click", onOverClick);

    const ro = new ResizeObserver((entries) => {
      const cr = entries[0]?.contentRect;
      if (cr && uplotRef.current && cr.width > 50 && cr.height > 50) {
        uplotRef.current.setSize({
          width: Math.floor(cr.width),
          height: Math.floor(cr.height),
        });
      }
    });
    ro.observe(host);

    return () => {
      u.over.removeEventListener("click", onOverClick);
      ro.disconnect();
      u.destroy();
      uplotRef.current = null;
    };
  }, [theme, fontScale, seriesSignature]);

  // Feed live snapshot into uPlot without recreating it
  useEffect(() => {
    const u = uplotRef.current;
    if (!u || !snapshot) return;
    const aligned = alignPlotData(snapshot.series);
    if (aligned.length !== u.series.length) return;
    u.setData(aligned);
  }, [snapshot, cursorA, cursorB, cursorsOn]);

  const handleAddDbcSignal = async () => {
    const db = dbcs[dbcIdx];
    const msg = db?.messages[msgIdx];
    const sig = msg?.signals[sigIdx];
    if (!db || !msg || !sig) return;
    const def: PlotSeriesDef = {
      seriesId: `dbc:${msg.id.toString(16)}:${sig.name}:${Date.now()}`,
      label: `${msg.name}.${sig.name}`,
      color: PLOT_PALETTE[plotSeries.length % PLOT_PALETTE.length],
      unit: sig.unit,
      channel: addChannel,
      msgId: msg.id,
      isExtended: msg.isExtended,
      source: { kind: "dbcSignal", signalName: sig.name },
    };
    await addPlotSeries(def);
    setShowAddForm(false);
  };

  const handleAddRawSignal = async () => {
    const parsedId = parseInt(rawMsgId.trim().replace(/^0x/i, ""), 16);
    if (Number.isNaN(parsedId)) {
      setErrorMsg("请输入有效的十六进制帧 ID");
      return;
    }
    const def: PlotSeriesDef = {
      seriesId: `raw:${parsedId.toString(16)}:${rawStartBit}:${rawLen}:${Date.now()}`,
      label: rawLabel.trim() || `0x${parsedId.toString(16).toUpperCase()}[${rawStartBit}:${rawLen}]`,
      color: PLOT_PALETTE[plotSeries.length % PLOT_PALETTE.length],
      unit: rawUnit.trim(),
      channel: addChannel,
      msgId: parsedId,
      isExtended: rawExt,
      source: {
        kind: "rawBits",
        startBit: rawStartBit,
        length: rawLen,
        isBigEndian: rawBigEndian,
        isSigned: rawSigned,
        factor: rawFactor,
        offset: rawOffset,
      },
    };
    await addPlotSeries(def);
    setShowAddForm(false);
  };

  const handleExportPng = async () => {
    const canvas = chartHostRef.current?.querySelector("canvas");
    if (!canvas) return;
    const dataUrl = canvas.toDataURL("image/png");
    if (isTauriRuntime()) {
      try {
        const saved = await canApi.savePngDialog(dataUrl);
        if (saved) {
          setExportToast(`已保存 PNG: ${saved}`);
          window.setTimeout(() => setExportToast(null), 3000);
        }
      } catch (e) {
        setErrorMsg(String(e));
      }
      return;
    }
    triggerDownload(`can_monitor_plot_${Date.now()}.png`, dataUrl);
  };

  const handleExportCsv = async () => {
    try {
      if (isTauriRuntime()) {
        const saved = await canApi.savePlotCsvDialog();
        if (saved) {
          setExportToast(`已保存 CSV: ${saved}`);
          window.setTimeout(() => setExportToast(null), 3000);
        }
        return;
      }
      const csv = await canApi.exportPlotCsv();
      const blob = new Blob([csv], { type: "text/csv;charset=utf-8;" });
      const url = URL.createObjectURL(blob);
      triggerDownload(`can_monitor_plot_${Date.now()}.csv`, url);
      window.setTimeout(() => URL.revokeObjectURL(url), 1500);
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const selectedDbc = dbcs[dbcIdx] ?? null;
  const selectedMsg = selectedDbc?.messages[msgIdx] ?? null;
  const deltaTMs =
    cursorA !== null && cursorB !== null ? Math.abs(cursorB - cursorA) * 1000 : null;

  return (
    <div className="flex h-full flex-col bg-white text-xs text-slate-900 dark:bg-[#141923] dark:text-slate-100">
      {/* Toolbar */}
      <div className="flex flex-wrap items-center gap-1.5 border-b border-slate-300 bg-slate-100 px-2.5 py-1.5 dark:border-slate-700 dark:bg-[#1b2230]">
        <div className="flex items-center gap-1.5 pr-1 font-semibold text-slate-900 dark:text-white">
          <LineChart className="h-3.5 w-3.5 text-sky-600 dark:text-sky-400" />
          实时曲线
        </div>

        <button
          type="button"
          onClick={() => setShowAddForm((v) => !v)}
          className="inline-flex items-center gap-1 rounded bg-sky-600 px-2 py-0.5 text-[0.75rem] font-medium text-white hover:bg-sky-500"
        >
          <Plus className="h-3 w-3" />
          添加信号 ({plotSeries.length}/16)
        </button>

        <select
          value={windowSec}
          onChange={(e) => setWindowSec(Number(e.target.value))}
          className="rounded border border-slate-300 bg-white px-1.5 py-0.5 text-xs dark:border-slate-600 dark:bg-[#141923]"
          title="时间滚动窗口"
        >
          <option value={5}>窗口: 5s</option>
          <option value={15}>窗口: 15s</option>
          <option value={30}>窗口: 30s</option>
          <option value={60}>窗口: 60s</option>
          <option value={0}>全部历史</option>
        </select>

        <button
          type="button"
          onClick={() => setPaused((v) => !v)}
          className={`inline-flex items-center gap-1 rounded px-2 py-0.5 text-[0.75rem] font-medium ${
            paused
              ? "bg-amber-600 text-white"
              : "border border-slate-300 bg-white text-slate-800 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100"
          }`}
        >
          {paused ? <Play className="h-3 w-3" /> : <Pause className="h-3 w-3" />}
          {paused ? "继续" : "冻结"}
        </button>

        <button
          type="button"
          onClick={() => {
            setCursorsOn((v) => {
              const next = !v;
              if (next && snapshot && snapshot.latestTimeSec > 0 && cursorA === null) {
                const span = windowSec > 0 ? Math.min(windowSec, snapshot.latestTimeSec) : snapshot.latestTimeSec;
                setCursorA(Math.max(0, snapshot.latestTimeSec - span * 0.65));
                setCursorB(Math.max(0, snapshot.latestTimeSec - span * 0.25));
              }
              return next;
            });
          }}
          className={`inline-flex items-center gap-1 rounded px-2 py-0.5 text-[0.75rem] font-medium ${
            cursorsOn
              ? "bg-pink-600 text-white"
              : "border border-slate-300 bg-white text-slate-800 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100"
          }`}
          title="启用后点击曲线任意位置依次放置游标 A 与游标 B"
        >
          <Crosshair className="h-3 w-3" />
          双游标 A/B
        </button>

        <div className="ml-auto flex items-center gap-1.5">
          {exportToast && (
            <span className="max-w-[220px] truncate text-[0.75rem] font-medium text-emerald-700 dark:text-emerald-300">
              {exportToast}
            </span>
          )}
          <button
            type="button"
            onClick={handleExportPng}
            disabled={plotSeries.length === 0}
            className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2 py-0.5 text-[0.75rem] text-slate-800 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100"
          >
            <Camera className="h-3 w-3" />
            PNG
          </button>
          <button
            type="button"
            onClick={handleExportCsv}
            disabled={plotSeries.length === 0}
            className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2 py-0.5 text-[0.75rem] text-slate-800 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100"
          >
            <Download className="h-3 w-3" />
            CSV
          </button>
          <button
            type="button"
            onClick={() => canApi.clearPlotData()}
            className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2 py-0.5 text-[0.75rem] text-slate-800 hover:bg-rose-50 hover:text-rose-700 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100 dark:hover:text-rose-300"
          >
            <Trash2 className="h-3 w-3" />
            清波形
          </button>
        </div>
      </div>

      {/* Collapsible Add Signal Drawer */}
      {showAddForm && (
        <div className="border-b border-slate-300 bg-slate-50 px-3 py-2 dark:border-slate-700 dark:bg-[#19202d]">
          <div className="mb-2 flex items-center gap-2">
            <button
              type="button"
              onClick={() => setAddTab("dbc")}
              className={`rounded px-2 py-0.5 text-[0.75rem] font-medium ${
                addTab === "dbc"
                  ? "bg-teal-600 text-white"
                  : "bg-slate-200 text-slate-800 dark:bg-slate-700 dark:text-slate-200"
              }`}
            >
              从 DBC 信号添加
            </button>
            <button
              type="button"
              onClick={() => setAddTab("raw")}
              className={`rounded px-2 py-0.5 text-[0.75rem] font-medium ${
                addTab === "raw"
                  ? "bg-violet-600 text-white"
                  : "bg-slate-200 text-slate-800 dark:bg-slate-700 dark:text-slate-200"
              }`}
            >
              原始 Bit 切片（无需 DBC）
            </button>
            <select
              value={addChannel === null ? "all" : String(addChannel)}
              onChange={(e) =>
                setAddChannel(e.target.value === "all" ? null : Number(e.target.value))
              }
              className="rounded border border-slate-300 bg-white px-1.5 py-0.5 text-[0.75rem] dark:border-slate-600 dark:bg-[#141923]"
            >
              <option value="all">全部通道</option>
              {Array.from({ length: Math.max(2, status?.channelCount ?? 2) }, (_, ch) => (
                <option key={ch} value={String(ch)}>
                  仅 CAN{ch}
                </option>
              ))}
            </select>
            <button
              type="button"
              onClick={() => setShowAddForm(false)}
              className="ml-auto rounded p-0.5 hover:bg-slate-300 dark:hover:bg-slate-700"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>

          {addTab === "dbc" ? (
            dbcs.length === 0 ? (
              <div className="flex items-center gap-2 text-slate-600 dark:text-slate-300">
                <span>当前未加载 DBC。</span>
                <button
                  type="button"
                  onClick={() => loadDemoDbc(null)}
                  className="rounded bg-teal-600 px-2 py-0.5 text-[0.75rem] font-medium text-white hover:bg-teal-500"
                >
                  一键加载示例 DBC
                </button>
              </div>
            ) : (
              <div className="flex flex-wrap items-center gap-2">
                <select
                  value={dbcIdx}
                  onChange={(e) => {
                    setDbcIdx(Number(e.target.value));
                    setMsgIdx(0);
                    setSigIdx(0);
                  }}
                  className="rounded border border-slate-300 bg-white px-2 py-1 text-xs dark:border-slate-600 dark:bg-[#141923]"
                >
                  {dbcs.map((d, i) => (
                    <option key={d.dbId} value={i}>
                      {d.name}
                    </option>
                  ))}
                </select>
                <select
                  value={msgIdx}
                  onChange={(e) => {
                    setMsgIdx(Number(e.target.value));
                    setSigIdx(0);
                  }}
                  className="rounded border border-slate-300 bg-white px-2 py-1 text-xs dark:border-slate-600 dark:bg-[#141923]"
                >
                  {(selectedDbc?.messages ?? []).map((m, i) => (
                    <option key={`${m.id}:${i}`} value={i}>
                      0x{m.id.toString(16).toUpperCase()} {m.name}
                    </option>
                  ))}
                </select>
                <select
                  value={sigIdx}
                  onChange={(e) => setSigIdx(Number(e.target.value))}
                  className="rounded border border-slate-300 bg-white px-2 py-1 text-xs dark:border-slate-600 dark:bg-[#141923]"
                >
                  {(selectedMsg?.signals ?? []).map((s, i) => (
                    <option key={s.name} value={i}>
                      {s.name} {s.unit ? `(${s.unit})` : ""}
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  onClick={handleAddDbcSignal}
                  className="rounded bg-emerald-600 px-3 py-1 text-xs font-medium text-white hover:bg-emerald-500"
                >
                  确认添加
                </button>
              </div>
            )
          ) : (
            <div className="flex flex-wrap items-center gap-2">
              <input
                value={rawLabel}
                onChange={(e) => setRawLabel(e.target.value)}
                placeholder="标签名"
                className="w-24 rounded border border-slate-300 bg-white px-1.5 py-1 text-xs dark:border-slate-600 dark:bg-[#141923]"
              />
              <label className="flex items-center gap-1">
                <span>ID 0x</span>
                <input
                  value={rawMsgId}
                  onChange={(e) => setRawMsgId(e.target.value)}
                  className="w-20 rounded border border-slate-300 bg-white px-1.5 py-1 font-mono-code text-xs uppercase dark:border-slate-600 dark:bg-[#141923]"
                />
              </label>
              <label className="flex items-center gap-1">
                <input
                  type="checkbox"
                  checked={rawExt}
                  onChange={(e) => setRawExt(e.target.checked)}
                />
                EXT
              </label>
              <label className="flex items-center gap-1">
                <span>StartBit</span>
                <input
                  type="number"
                  min={0}
                  max={511}
                  value={rawStartBit}
                  onChange={(e) => setRawStartBit(Number(e.target.value))}
                  className="w-14 rounded border border-slate-300 bg-white px-1.5 py-1 font-mono-code text-xs dark:border-slate-600 dark:bg-[#141923]"
                />
              </label>
              <label className="flex items-center gap-1">
                <span>Len</span>
                <input
                  type="number"
                  min={1}
                  max={64}
                  value={rawLen}
                  onChange={(e) => setRawLen(Number(e.target.value))}
                  className="w-14 rounded border border-slate-300 bg-white px-1.5 py-1 font-mono-code text-xs dark:border-slate-600 dark:bg-[#141923]"
                />
              </label>
              <select
                value={rawBigEndian ? "motorola" : "intel"}
                onChange={(e) => setRawBigEndian(e.target.value === "motorola")}
                className="rounded border border-slate-300 bg-white px-1.5 py-1 text-xs dark:border-slate-600 dark:bg-[#141923]"
              >
                <option value="intel">Intel (LE)</option>
                <option value="motorola">Motorola (BE)</option>
              </select>
              <label className="flex items-center gap-1">
                <input
                  type="checkbox"
                  checked={rawSigned}
                  onChange={(e) => setRawSigned(e.target.checked)}
                />
                Signed
              </label>
              <label className="flex items-center gap-1">
                <span>×</span>
                <input
                  type="number"
                  step="any"
                  value={rawFactor}
                  onChange={(e) => setRawFactor(Number(e.target.value))}
                  className="w-16 rounded border border-slate-300 bg-white px-1.5 py-1 font-mono-code text-xs dark:border-slate-600 dark:bg-[#141923]"
                />
              </label>
              <label className="flex items-center gap-1">
                <span>+</span>
                <input
                  type="number"
                  step="any"
                  value={rawOffset}
                  onChange={(e) => setRawOffset(Number(e.target.value))}
                  className="w-16 rounded border border-slate-300 bg-white px-1.5 py-1 font-mono-code text-xs dark:border-slate-600 dark:bg-[#141923]"
                />
              </label>
              <input
                value={rawUnit}
                onChange={(e) => setRawUnit(e.target.value)}
                placeholder="单位"
                className="w-14 rounded border border-slate-300 bg-white px-1.5 py-1 text-xs dark:border-slate-600 dark:bg-[#141923]"
              />
              <button
                type="button"
                onClick={handleAddRawSignal}
                className="rounded bg-emerald-600 px-3 py-1 text-xs font-medium text-white hover:bg-emerald-500"
              >
                确认添加
              </button>
            </div>
          )}
        </div>
      )}

      {/* Dual Cursor Measurement Banner */}
      {cursorsOn && (
        <div className="flex flex-wrap items-center gap-3 border-b border-pink-500/40 bg-pink-500/10 px-3 py-1 font-mono-code text-[0.75rem]">
          <span className="font-sans font-semibold text-pink-700 dark:text-pink-300">
            双游标测量（点击波形图放置游标 {nextCursorSlot}）:
          </span>
          <span className="text-amber-700 dark:text-amber-300">
            T_A = {cursorA !== null ? `${cursorA.toFixed(4)} s` : "--"}
          </span>
          <span className="text-pink-700 dark:text-pink-300">
            T_B = {cursorB !== null ? `${cursorB.toFixed(4)} s` : "--"}
          </span>
          <span className="font-bold text-slate-900 dark:text-white">
            ΔT = {deltaTMs !== null ? `${deltaTMs.toFixed(2)} ms` : "--"}
          </span>
        </div>
      )}

      {/* uPlot Canvas Area */}
      <div className="relative min-h-0 flex-1 p-2">
        {plotSeries.length === 0 ? (
          <div className="flex h-full flex-col items-center justify-center gap-2 text-center text-slate-600 dark:text-slate-300">
            <LineChart className="h-9 w-9 text-slate-400" />
            <div className="font-semibold">尚未订阅曲线信号</div>
            <div className="text-[0.75rem]">
              点击上方“添加信号”，或在“监控/DBC 数据库”面板中点击任意信号旁的“曲线”按钮一键加入
            </div>
          </div>
        ) : (
          <div ref={chartHostRef} className="h-full w-full" />
        )}
      </div>

      {/* Bottom Legend & Statistics Table */}
      {plotSeries.length > 0 && (
        <div className="max-h-36 overflow-auto border-t border-slate-300 bg-slate-100 px-2.5 py-1.5 font-mono-code text-[0.75rem] dark:border-slate-700 dark:bg-[#1b2230]">
          <div className="grid grid-cols-[11.5rem_3.2rem_5.5rem_5rem_5rem_5rem_1fr_2rem] items-center gap-2 border-b border-slate-300 pb-0.5 font-sans text-[0.6875rem] font-semibold text-slate-600 dark:border-slate-700 dark:text-slate-400">
            <span>信号</span>
            <span className="text-center">Y轴</span>
            <span className="text-right">当前值</span>
            <span className="text-right">Min</span>
            <span className="text-right">Max</span>
            <span className="text-right">Avg</span>
            <span>{cursorsOn ? "游标 Y_A / Y_B / ΔY" : "样本数"}</span>
            <span />
          </div>
          {plotSeries.map((def) => {
            const sd = snapshot?.series.find((s) => s.def.seriesId === def.seriesId);
            const yA = sd && cursorA !== null ? sampleAtTime(sd, cursorA) : null;
            const yB = sd && cursorB !== null ? sampleAtTime(sd, cursorB) : null;
            const dY = yA !== null && yB !== null ? yB - yA : null;
            const isY2 = rightAxisIds.has(def.seriesId);
            return (
              <div
                key={def.seriesId}
                className="grid grid-cols-[11.5rem_3.2rem_5.5rem_5rem_5rem_5rem_1fr_2rem] items-center gap-2 border-b border-slate-200/70 py-0.5 last:border-b-0 dark:border-slate-800"
              >
                <span className="flex items-center gap-1.5 truncate font-sans font-semibold text-slate-900 dark:text-white">
                  <span
                    className="inline-block h-2.5 w-2.5 shrink-0 rounded-full"
                    style={{ backgroundColor: def.color }}
                  />
                  <span className="truncate">{def.label}</span>
                  {def.unit && (
                    <span className="text-[0.6875rem] font-normal text-slate-500 dark:text-slate-400">
                      ({def.unit})
                    </span>
                  )}
                </span>
                <button
                  type="button"
                  onClick={() => toggleSeriesAxis(def.seriesId)}
                  className={`justify-self-center rounded px-1.5 py-0 text-[0.6875rem] font-bold ${
                    isY2
                      ? "bg-amber-500/25 text-amber-800 dark:text-amber-300"
                      : "bg-slate-200 text-slate-700 hover:bg-slate-300 dark:bg-slate-700 dark:text-slate-200"
                  }`}
                  title="点击切换左 Y1 / 独立右 Y2 坐标轴"
                >
                  {isY2 ? "Y2右" : "Y1左"}
                </button>
                <span className="text-right font-bold text-slate-950 dark:text-white">
                  {sd?.latest !== null && sd?.latest !== undefined ? sd.latest.toFixed(2) : "--"}
                </span>
                <span className="text-right text-slate-700 dark:text-slate-300">
                  {sd?.min !== null && sd?.min !== undefined ? sd.min.toFixed(2) : "--"}
                </span>
                <span className="text-right text-slate-700 dark:text-slate-300">
                  {sd?.max !== null && sd?.max !== undefined ? sd.max.toFixed(2) : "--"}
                </span>
                <span className="text-right text-slate-700 dark:text-slate-300">
                  {sd?.avg !== null && sd?.avg !== undefined ? sd.avg.toFixed(2) : "--"}
                </span>
                <span className="truncate text-slate-700 dark:text-slate-300">
                  {cursorsOn
                    ? `A:${yA !== null ? yA.toFixed(2) : "--"}  B:${yB !== null ? yB.toFixed(2) : "--"}  Δ:${dY !== null ? dY.toFixed(2) : "--"}`
                    : `${(sd?.count ?? 0).toLocaleString()} pts`}
                </span>
                <button
                  type="button"
                  onClick={() => removePlotSeries(def.seriesId)}
                  className="justify-self-end rounded p-0.5 text-slate-500 hover:bg-rose-500/20 hover:text-rose-500"
                  title="移除该信号"
                >
                  <X className="h-3 w-3" />
                </button>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
