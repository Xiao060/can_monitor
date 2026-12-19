import { useEffect, useMemo, useRef, useState } from "react";
import { Copy, Grid3X3, LineChart, Table2, X } from "lucide-react";
import type { DecodedMessageDto, DecodedSignalDto, MergeRowDto, TraceRowDto } from "../types/can";

export type SelectedFrameItem = TraceRowDto | MergeRowDto;

interface FrameDetailInspectorProps {
  item: SelectedFrameItem | null;
  showDbc: boolean;
  isOffline: boolean;
  onPlotSignal: (
    msgId: number,
    isExtended: boolean,
    channel: number,
    decoded: DecodedMessageDto,
    sigName: string,
    unit: string
  ) => void;
  onCopyText?: (label: string, text: string) => void;
  onClose?: () => void;
}

/** Golden-angle distinct pastel palette matching blf-viewer's signal bit coloring. */
function signalFillStyle(index: number): { bg: string; border: string } {
  const hue = Math.round(((index * 0.61803398875) % 1) * 360);
  return {
    bg: `hsl(${hue}, 78%, 74%)`,
    border: `hsl(${hue}, 65%, 38%)`,
  };
}

function computeSignalBits(sig: DecodedSignalDto): number[] {
  const bits: number[] = [];
  const len = Math.min(64, Math.max(0, sig.length));
  if (!sig.isBigEndian) {
    for (let k = 0; k < len; k++) {
      bits.push(sig.startBit + k);
    }
  } else {
    let cur = sig.startBit;
    for (let k = 0; k < len; k++) {
      bits.push(cur);
      cur = (cur & 7) === 0 ? cur + 15 : cur - 1;
    }
  }
  return bits;
}

function formatId(id: number, isExtended: boolean): string {
  return isExtended
    ? `0x${id.toString(16).toUpperCase().padStart(8, "0")}`
    : `0x${id.toString(16).toUpperCase().padStart(3, "0")}`;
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

function formatUtcFull(utcMs: number): string {
  const d = new Date(utcMs);
  if (Number.isNaN(d.getTime())) return "";
  return d.toISOString().replace("T", " ").replace("Z", " UTC");
}

function formatRawHex(sig: DecodedSignalDto): string {
  const maskBits = Math.min(32, Math.max(1, sig.length));
  const val = sig.rawValue < 0 ? sig.rawValue >>> 0 : sig.rawValue;
  const hexDigits = Math.max(1, Math.ceil(maskBits / 4));
  return `0x${val.toString(16).toUpperCase().padStart(hexDigits, "0")}`;
}

export function FrameDetailInspector({
  item,
  showDbc,
  isOffline,
  onPlotSignal,
  onCopyText,
  onClose,
}: FrameDetailInspectorProps) {
  const [detailTab, setDetailTab] = useState<"layout" | "data">("layout");
  const [highlightSigIdx, setHighlightSigIdx] = useState<number | null>(null);
  const [hoverBit, setHoverBit] = useState<number | null>(null);

  const sigRowRefs = useRef<Map<number, HTMLTableRowElement>>(new Map());
  const byteRowRefs = useRef<Map<number, HTMLTableRowElement>>(new Map());

  const dec = item && showDbc ? item.decoded ?? null : null;
  const signals = dec?.signals ?? [];

  // Reset highlighted signal when switching to a different CAN ID
  useEffect(() => {
    setHighlightSigIdx(null);
    setHoverBit(null);
  }, [item?.id, item?.isExtended, item?.channel]);

  const gridByteCount = useMemo(() => {
    if (!item) return 0;
    return Math.min(item.data.length, 64);
  }, [item]);

  const { owners, startMarks, bitLists } = useMemo(() => {
    const totalBits = gridByteCount * 8;
    const ow: (number | null)[] = new Array(totalBits).fill(null);
    const marks: (string | null)[] = new Array(totalBits).fill(null);
    const lists: number[][] = [];
    for (let si = 0; si < signals.length; si++) {
      const sig = signals[si];
      const bits = computeSignalBits(sig);
      lists.push(bits);
      for (const b of bits) {
        if (b >= 0 && b < totalBits && ow[b] === null) {
          ow[b] = si;
        }
      }
      if (sig.startBit >= 0 && sig.startBit < totalBits && ow[sig.startBit] === si) {
        marks[sig.startBit] = sig.isBigEndian ? ">" : "<";
      }
    }
    return { owners: ow, startMarks: marks, bitLists: lists };
  }, [gridByteCount, signals]);

  const highlightBitSet = useMemo(() => {
    const set = new Set<number>();
    if (highlightSigIdx !== null && bitLists[highlightSigIdx]) {
      for (const b of bitLists[highlightSigIdx]) set.add(b);
    }
    return set;
  }, [bitLists, highlightSigIdx]);

  const selectSignalAndScrollGrid = (si: number) => {
    setHighlightSigIdx((prev) => (prev === si ? null : si));
    setDetailTab("layout");
    const sig = signals[si];
    if (sig) {
      const byteIdx = Math.floor(sig.startBit / 8);
      byteRowRefs.current.get(byteIdx)?.scrollIntoView({ block: "nearest" });
    }
  };

  const selectBitAndScrollSignal = (si: number) => {
    setHighlightSigIdx(si);
    sigRowRefs.current.get(si)?.scrollIntoView({ block: "nearest" });
  };

  if (!item) {
    return (
      <div className="flex h-full flex-col bg-slate-50 text-xs text-slate-600 dark:bg-[#161c28] dark:text-slate-300">
        <div className="flex items-center justify-between border-b border-slate-300 bg-slate-100 px-2.5 py-1.5 font-semibold text-slate-800 dark:border-slate-700 dark:bg-[#1b2230] dark:text-slate-100">
          <span className="inline-flex items-center gap-1.5">
            <Grid3X3 className="h-3.5 w-3.5 text-sky-500" />
            帧详情与位布局图
          </span>
          {onClose && (
            <button
              type="button"
              onClick={onClose}
              className="rounded p-0.5 text-slate-500 hover:bg-slate-200 hover:text-slate-800 dark:hover:bg-slate-700 dark:hover:text-slate-200"
              title="隐藏右侧详情栏"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          )}
        </div>
        <div className="flex flex-1 items-center justify-center p-6 text-center text-[0.75rem] text-slate-500 dark:text-slate-400">
          点击左侧任意报文，即可在此查看 8-bit 信号位布局图、DBC/ARXML 解码信号与逐字节表。
        </div>
      </div>
    );
  }

  const hoveredOwner = hoverBit !== null ? owners[hoverBit] ?? null : null;
  const hoveredSignal = hoveredOwner !== null ? signals[hoveredOwner] ?? null : null;
  const isTrace = "seq" in item;
  const isUds = isTrace && !!item.diagType;
  const isTp = isTrace && !!item.tpKind;

  return (
    <div className="flex h-full flex-col bg-white font-mono-code text-[0.75rem] dark:bg-[#141923]">
      {/* Right-Pane Header */}
      <div className="shrink-0 border-b border-slate-300 bg-slate-100 px-2.5 py-1.5 dark:border-slate-700 dark:bg-[#1b2230]">
        <div className="flex items-center gap-1.5">
          <span className="truncate font-semibold text-sky-700 dark:text-sky-300">
            {isTrace ? `#${item.seq} ` : ""}
            CAN{item.channel} {formatId(item.id, item.isExtended)} [{item.len}B]
          </span>
          <div className="ml-auto flex shrink-0 items-center gap-1">
            <button
              type="button"
              onClick={() => {
                const hex = formatHexGrouped(item.data);
                navigator.clipboard?.writeText(hex).catch(() => {});
                onCopyText?.("载荷 Hex", hex);
              }}
              className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-1.5 py-0.5 font-sans text-[0.6875rem] text-slate-700 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-200 dark:hover:bg-slate-700"
              title="复制十六进制载荷"
            >
              <Copy className="h-3 w-3" />
              Hex
            </button>
            {onClose && (
              <button
                type="button"
                onClick={onClose}
                className="rounded p-0.5 text-slate-500 hover:bg-slate-200 hover:text-slate-800 dark:hover:bg-slate-700 dark:hover:text-slate-200"
                title="隐藏右侧详情栏"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            )}
          </div>
        </div>

        {/* Badges + Tabs */}
        <div className="mt-1 flex flex-wrap items-center gap-1.5">
          {dec && (
            <span className="truncate rounded bg-teal-500/20 px-1.5 py-0 font-sans text-[0.6875rem] font-semibold text-teal-800 dark:text-teal-300">
              {dec.messageName} · {dec.dbName}
            </span>
          )}
          {isUds && (
            <span className="rounded bg-cyan-500/20 px-1.5 py-0 font-sans text-[0.6875rem] font-semibold text-cyan-800 dark:text-cyan-200">
              UDS.{item.diagType} · {item.diagName}
            </span>
          )}
          {isTp && (
            <span className="rounded bg-indigo-500/20 px-1.5 py-0 font-sans text-[0.6875rem] font-semibold text-indigo-800 dark:text-indigo-200">
              ISO-TP {item.tpKind} · {item.diagSrc}→{item.diagDst}
            </span>
          )}
          {"count" in item && (
            <span className="text-[0.6875rem] text-slate-600 dark:text-slate-300">
              ×{item.count.toLocaleString()} ({(item.minPeriodUs / 1000).toFixed(1)}~
              {(item.maxPeriodUs / 1000).toFixed(1)}ms)
            </span>
          )}
          {isTrace && item.utcMs != null && (
            <span className="text-[0.6875rem] text-slate-600 dark:text-slate-400">
              {formatUtcFull(item.utcMs)}
            </span>
          )}
        </div>

        {/* Mode Switcher */}
        <div className="mt-1.5 flex items-center justify-between gap-2">
          <div className="flex overflow-hidden rounded border border-slate-300 font-sans dark:border-slate-600">
            <button
              type="button"
              onClick={() => setDetailTab("layout")}
              className={`inline-flex items-center gap-1 px-2.5 py-0.5 text-[0.72rem] font-medium ${
                detailTab === "layout"
                  ? "bg-sky-600 text-white"
                  : "bg-white text-slate-700 hover:bg-slate-200 dark:bg-[#253044] dark:text-slate-200 dark:hover:bg-slate-700"
              }`}
            >
              <Grid3X3 className="h-3 w-3" />
              位布局图 (Layout)
            </button>
            <button
              type="button"
              onClick={() => setDetailTab("data")}
              className={`inline-flex items-center gap-1 px-2.5 py-0.5 text-[0.72rem] font-medium ${
                detailTab === "data"
                  ? "bg-sky-600 text-white"
                  : "bg-white text-slate-700 hover:bg-slate-200 dark:bg-[#253044] dark:text-slate-200 dark:hover:bg-slate-700"
              }`}
            >
              <Table2 className="h-3 w-3" />
              字节表 (Data)
            </button>
          </div>
          <span className="font-sans text-[0.65rem] text-slate-500 dark:text-slate-400">
            &lt; Intel · &gt; Motorola
          </span>
        </div>
      </div>

      {/* Synthetic UDS summary */}
      {isUds && item.data.length > 0 && (
        <div className="shrink-0 space-y-0.5 border-b border-slate-300/80 bg-cyan-500/8 px-2.5 py-1.5 text-[0.72rem] text-slate-700 dark:border-slate-700 dark:text-slate-300">
          <div className="flex flex-wrap items-center gap-2">
            <span className="font-sans font-semibold text-cyan-800 dark:text-cyan-200">
              {item.diagService}
            </span>
            <span>ID: {item.diagId}</span>
            <span>
              {item.diagSrc}→{item.diagDst} (#{item.diagConn})
            </span>
          </div>
          <div className="select-text break-all text-[0.7rem] text-slate-600 dark:text-slate-300">
            ASCII: {formatAscii(item.data.slice(0, 128))}
          </div>
        </div>
      )}

      {/* Payload Hex Preview Strip */}
      <div className="shrink-0 select-text break-all border-b border-slate-200 bg-slate-50 px-2.5 py-1 text-[0.7rem] text-slate-800 dark:border-slate-700/80 dark:bg-[#171d29] dark:text-slate-200">
        {item.data.length === 0
          ? "（空载荷）"
          : isTrace && item.tpFormatted
            ? item.tpFormatted
            : formatHexGrouped(item.data.slice(0, 128))}
        {item.data.length > 128 ? ` ... (共 ${item.data.length}B)` : ""}
      </div>

      {/* Main Inspector Content (fills full remaining vertical height) */}
      {item.data.length === 0 ? (
        <div className="flex flex-1 items-center justify-center p-4 font-sans text-slate-500">
          此帧无数据字节
        </div>
      ) : detailTab === "layout" ? (
        <div className="flex min-h-0 flex-1 flex-col divide-y divide-slate-200 dark:divide-slate-700">
          {/* Top: 8-bit Signal Bit Layout Grid */}
          <div className="max-h-[52%] shrink-0 overflow-auto p-2">
            <table className="mx-auto border-separate border-spacing-[2px] text-center text-[0.6875rem]">
              <thead>
                <tr className="text-slate-500 dark:text-slate-400">
                  <th className="px-1 font-semibold">Byte</th>
                  {[7, 6, 5, 4, 3, 2, 1, 0].map((b) => (
                    <th key={b} className="w-7 font-semibold">
                      b{b}
                    </th>
                  ))}
                  <th className="pl-1 font-semibold">Hex</th>
                </tr>
              </thead>
              <tbody>
                {Array.from({ length: gridByteCount }, (_, byteIdx) => {
                  const byteVal = item.data[byteIdx] ?? 0;
                  return (
                    <tr
                      key={byteIdx}
                      ref={(el) => {
                        if (el) byteRowRefs.current.set(byteIdx, el);
                        else byteRowRefs.current.delete(byteIdx);
                      }}
                    >
                      <td className="px-1 text-right text-slate-500 dark:text-slate-400">
                        B{byteIdx}
                      </td>
                      {[7, 6, 5, 4, 3, 2, 1, 0].map((bitInByte) => {
                        const globalBit = byteIdx * 8 + bitInByte;
                        const bitVal = (byteVal >> bitInByte) & 1;
                        const owner = owners[globalBit];
                        const mark = startMarks[globalBit];
                        const isHl = highlightBitSet.has(globalBit);
                        const fill = owner !== null ? signalFillStyle(owner) : null;
                        const sig = owner !== null ? signals[owner] : null;
                        const tip = sig
                          ? `${sig.name} (Bit ${globalBit}, 值=${bitVal})\n原始值: ${sig.rawValue} (${formatRawHex(sig)})\n物理值: ${sig.formatted}`
                          : `Byte ${byteIdx} · b${bitInByte} (Bit ${globalBit}) = ${bitVal}`;
                        return (
                          <td key={bitInByte} className="p-0">
                            <button
                              type="button"
                              title={tip}
                              onMouseEnter={() => setHoverBit(globalBit)}
                              onMouseLeave={() => setHoverBit((p) => (p === globalBit ? null : p))}
                              onClick={() => {
                                if (owner !== null) selectBitAndScrollSignal(owner);
                              }}
                              style={
                                fill
                                  ? {
                                      backgroundColor: fill.bg,
                                      borderColor: isHl ? "#0f172a" : fill.border,
                                      color: "#0f172a",
                                    }
                                  : undefined
                              }
                              className={`flex h-5 w-7 items-center justify-center rounded-[3px] border text-[0.65rem] leading-none transition-transform ${
                                fill
                                  ? isHl
                                    ? "z-10 scale-105 font-bold ring-2 ring-slate-900 dark:ring-white"
                                    : "font-medium hover:brightness-95"
                                  : bitVal === 1
                                    ? "border-sky-500/40 bg-sky-500/15 font-semibold text-sky-800 dark:text-sky-200"
                                    : "border-slate-200 bg-slate-100 text-slate-500 dark:border-slate-700 dark:bg-[#1b2230] dark:text-slate-400"
                              }`}
                            >
                              <span>{mark ? `${mark}${globalBit}` : globalBit}</span>
                              {bitVal === 1 && (
                                <span
                                  className={`ml-[1px] inline-block h-1 w-1 rounded-full ${
                                    fill ? "bg-slate-900/75" : "bg-sky-500"
                                  }`}
                                />
                              )}
                            </button>
                          </td>
                        );
                      })}
                      <td className="pl-1 text-left font-semibold text-slate-700 dark:text-slate-200">
                        {byteVal.toString(16).toUpperCase().padStart(2, "0")}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>

            {/* Hover readout */}
            <div className="mt-1.5 min-h-[1.2rem] rounded bg-slate-100 px-2 py-0.5 font-sans text-[0.6875rem] text-slate-700 dark:bg-[#1b2230] dark:text-slate-300">
              {hoverBit !== null ? (
                hoveredSignal ? (
                  <span>
                    <strong className="text-teal-700 dark:text-teal-300">
                      {hoveredSignal.name}
                    </strong>{" "}
                    · Bit {hoverBit} (=
                    {((item.data[Math.floor(hoverBit / 8)] ?? 0) >> (hoverBit % 8)) & 1}) · Raw{" "}
                    <span className="font-mono-code">{formatRawHex(hoveredSignal)}</span> · Phys{" "}
                    <strong className="font-mono-code">{hoveredSignal.formatted}</strong>
                  </span>
                ) : (
                  <span>
                    Bit {hoverBit} (B{Math.floor(hoverBit / 8)}.b{hoverBit % 8}) ={" "}
                    <strong>
                      {((item.data[Math.floor(hoverBit / 8)] ?? 0) >> (hoverBit % 8)) & 1}
                    </strong>{" "}
                    （未定义位）
                  </span>
                )
              ) : (
                <span className="text-slate-500 dark:text-slate-400">
                  悬停位格查值，点击位格与下方信号双向高亮（实心点 = 1）
                </span>
              )}
            </div>
          </div>

          {/* Bottom: Decoded Signals Table */}
          <div className="min-h-0 flex-1 overflow-auto p-2">
            {dec && signals.length > 0 ? (
              <table className="w-full border-collapse text-left text-[0.72rem]">
                <thead>
                  <tr className="border-b border-slate-200 font-sans text-[0.6875rem] text-slate-500 dark:border-slate-700 dark:text-slate-400">
                    <th className="py-1 pr-1.5">信号</th>
                    <th className="py-1 pr-1.5">物理值</th>
                    <th className="py-1 pr-1.5">原始值</th>
                    <th className="py-1 text-right">曲线</th>
                  </tr>
                </thead>
                <tbody>
                  {signals.map((sig, si) => {
                    const fill = signalFillStyle(si);
                    const active = highlightSigIdx === si;
                    return (
                      <tr
                        key={sig.name}
                        ref={(el) => {
                          if (el) sigRowRefs.current.set(si, el);
                          else sigRowRefs.current.delete(si);
                        }}
                        onClick={() => selectSignalAndScrollGrid(si)}
                        className={`cursor-pointer border-b border-slate-100 last:border-b-0 dark:border-slate-800 ${
                          active
                            ? "bg-sky-500/20"
                            : "hover:bg-slate-100 dark:hover:bg-slate-800/70"
                        }`}
                      >
                        <td className="py-1 pr-1.5 font-sans">
                          <div className="flex items-center gap-1.5 font-semibold text-slate-900 dark:text-slate-100">
                            <span
                              className="inline-block h-2.5 w-2.5 shrink-0 rounded-sm border"
                              style={{ backgroundColor: fill.bg, borderColor: fill.border }}
                            />
                            <span className="truncate" title={sig.name}>
                              {sig.name}
                            </span>
                          </div>
                          <div className="pl-4 font-mono-code text-[0.64rem] text-slate-500 dark:text-slate-400">
                            {sig.startBit}|{sig.length} {sig.isBigEndian ? "BE" : "LE"}
                          </div>
                        </td>
                        <td className="py-1 pr-1.5 font-semibold text-teal-800 dark:text-teal-300">
                          {sig.formatted}
                        </td>
                        <td className="py-1 pr-1.5 text-[0.6875rem] text-slate-600 dark:text-slate-300">
                          {formatRawHex(sig)}
                        </td>
                        <td className="py-1 text-right">
                          <button
                            type="button"
                            onClick={(e) => {
                              e.stopPropagation();
                              onPlotSignal(
                                item.id,
                                item.isExtended,
                                item.channel,
                                dec,
                                sig.name,
                                sig.unit
                              );
                            }}
                            className="inline-flex items-center gap-0.5 rounded bg-sky-500/20 px-1.5 py-0.5 font-sans text-[0.6875rem] text-sky-700 hover:bg-sky-600 hover:text-white dark:text-sky-300"
                            title={isOffline ? "从离线日志提取整段波形" : "加入实时曲线"}
                          >
                            <LineChart className="h-2.5 w-2.5" />
                            +曲线
                          </button>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            ) : (
              <div className="flex h-full items-center justify-center px-3 text-center font-sans text-[0.72rem] text-slate-500 dark:text-slate-400">
                当前帧无匹配的 DBC / ARXML 信号；上方 8-bit 网格已标出所有 bit=1 位，可切到「字节表 (Data)」逐字节查看。
              </div>
            )}
          </div>
        </div>
      ) : (
        /* Data Tab: Full-height Byte-by-byte Hex / Dec / Binary / ASCII Table */
        <div className="min-h-0 flex-1 overflow-auto p-2">
          <table className="w-full border-collapse text-left text-[0.72rem]">
            <thead className="sticky top-0 bg-white dark:bg-[#141923]">
              <tr className="border-b border-slate-200 font-sans text-[0.6875rem] text-slate-500 dark:border-slate-700 dark:text-slate-400">
                <th className="px-1.5 py-1">Byte</th>
                <th className="px-1.5 py-1">Hex</th>
                <th className="px-1.5 py-1">U8</th>
                <th className="px-1.5 py-1">I8</th>
                <th className="px-1.5 py-1">Binary</th>
                <th className="px-1.5 py-1">ASCII</th>
              </tr>
            </thead>
            <tbody>
              {item.data.slice(0, 256).map((b, idx) => {
                const signed = b > 127 ? b - 256 : b;
                const bin = b.toString(2).padStart(8, "0");
                const ch = b >= 0x20 && b <= 0x7e ? String.fromCharCode(b) : ".";
                return (
                  <tr
                    key={idx}
                    className="border-b border-slate-100 last:border-b-0 hover:bg-slate-50 dark:border-slate-800 dark:hover:bg-slate-800/60"
                  >
                    <td className="px-1.5 py-0.5 text-slate-500 dark:text-slate-400">B{idx}</td>
                    <td className="px-1.5 py-0.5 font-semibold text-sky-700 dark:text-sky-300">
                      0x{b.toString(16).toUpperCase().padStart(2, "0")}
                    </td>
                    <td className="px-1.5 py-0.5">{b}</td>
                    <td className="px-1.5 py-0.5 text-slate-600 dark:text-slate-300">{signed}</td>
                    <td className="px-1.5 py-0.5 text-slate-800 dark:text-slate-200">
                      {bin.slice(0, 4)} {bin.slice(4)}
                    </td>
                    <td className="px-1.5 py-0.5 text-slate-600 dark:text-slate-300">{ch}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
          {item.data.length > 256 && (
            <div className="mt-1 px-1.5 font-sans text-[0.7rem] text-slate-500">
              仅展示前 256 字节（共 {item.data.length} 字节）
            </div>
          )}
        </div>
      )}
    </div>
  );
}
