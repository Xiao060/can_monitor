import { useEffect, useState } from "react";
import { Activity, BarChart3 } from "lucide-react";
import { canApi, isTauriRuntime } from "../api/canApi";
import { useWorkbench } from "../context/WorkbenchContext";
import type { BusLoadSample, StatsSnapshotDto } from "../types/can";

function buildPolyline(
  samples: BusLoadSample[],
  pick: (s: BusLoadSample) => number,
  w: number,
  h: number
): string {
  if (samples.length < 2) return "";
  const stepX = w / Math.max(119, samples.length - 1);
  return samples
    .map((s, idx) => {
      const x = idx * stepX;
      const clamped = Math.max(0, Math.min(100, pick(s)));
      const y = h - (clamped / 100) * h;
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    })
    .join(" ");
}

export function StatsPanel() {
  const { status } = useWorkbench();
  const [stats, setStats] = useState<StatsSnapshotDto | null>(null);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let cancelled = false;
    const poll = async () => {
      try {
        const res = await canApi.getStats();
        if (!cancelled) setStats(res);
      } catch {
        // Ignore transient poll error
      }
    };
    poll();
    const timer = window.setInterval(poll, status?.running ? 400 : 1000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [status?.running]);

  const channels = stats?.channels ?? [];
  const breakdown = stats?.breakdown ?? [];
  const history = stats?.loadHistory ?? [];
  const topIds = stats?.topIds ?? [];
  const maxTopCount = topIds.length > 0 ? Math.max(1, topIds[0].count) : 1;

  return (
    <div className="flex h-full flex-col gap-3 overflow-y-auto bg-slate-100 p-3 text-xs text-slate-900 dark:bg-[#141923] dark:text-slate-100">
      {/* Per-Channel Cards (1ch / 2ch / 4ch adaptive) */}
      <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
        {Array.from(
          { length: Math.max(1, Math.min(4, status?.channelCount ?? 2)) },
          (_, ch) => ch
        ).map((ch) => {
          const c = channels[ch];
          const b = breakdown[ch];
          const load = c?.busLoadPct ?? 0;
          const baseBars = ["bg-sky-500", "bg-emerald-500", "bg-amber-500", "bg-violet-500"];
          const titleColors = [
            "text-sky-700 dark:text-sky-300",
            "text-emerald-700 dark:text-emerald-300",
            "text-amber-700 dark:text-amber-300",
            "text-violet-700 dark:text-violet-300",
          ];
          const barColor =
            load > 75 ? "bg-rose-500" : load > 50 ? "bg-amber-500" : baseBars[ch % baseBars.length];
          return (
            <section
              key={ch}
              className="rounded-md border border-slate-300 bg-white p-3 dark:border-slate-700 dark:bg-[#1c2331]"
            >
              <div className="mb-2 flex items-center justify-between">
                <span className={`font-bold ${titleColors[ch % titleColors.length]}`}>
                  CAN{ch} 通道统计
                </span>
                <span className="font-mono-code text-[0.75rem] text-slate-700 dark:text-slate-200">
                  {c?.enabled ? `${c.arbKbps}k / ${c.dataKbps}k · ${c.busState}` : "未启动"}
                </span>
              </div>

              {/* Bus Load Progress */}
              <div className="mb-2.5">
                <div className="mb-1 flex justify-between font-mono-code text-[0.75rem]">
                  <span className="text-slate-600 dark:text-slate-300">总线负载率</span>
                  <span className="font-semibold">
                    {load.toFixed(1)}% ({(c?.txFps ?? 0) + (c?.rxFps ?? 0)} fps)
                  </span>
                </div>
                <div className="h-2 w-full overflow-hidden rounded bg-slate-200 dark:bg-slate-800">
                  <div
                    className={`h-full transition-all duration-300 ${barColor}`}
                    style={{ width: `${Math.min(100, load)}%` }}
                  />
                </div>
              </div>

              {/* Breakdown Grid */}
              <div className="grid grid-cols-3 gap-1.5 font-mono-code text-[0.75rem]">
                {[
                  ["总帧数", (b?.totalFrames ?? 0).toLocaleString()],
                  ["TX / RX", `${b?.txFrames ?? 0} / ${b?.rxFrames ?? 0}`],
                  ["TEC / REC", `${c?.tec ?? 0} / ${c?.rec ?? 0}`],
                  ["CAN / FD", `${b?.can20Frames ?? 0} / ${b?.canfdFrames ?? 0}`],
                  ["BRS 加速", (b?.brsFrames ?? 0).toLocaleString()],
                  ["STD / EXT", `${b?.stdFrames ?? 0} / ${b?.extFrames ?? 0}`],
                  ["远程帧 RTR", (b?.remoteFrames ?? 0).toLocaleString()],
                  ["实时 TX/RX", `${c?.txFps ?? 0} / ${c?.rxFps ?? 0} fps`],
                  ["累计载荷", `${((b?.totalBytes ?? 0) / 1024).toFixed(1)} KB`],
                ].map(([label, value]) => (
                  <div
                    key={label}
                    className="rounded border border-slate-200 bg-slate-50 px-2 py-1 dark:border-slate-700 dark:bg-[#141923]"
                  >
                    <div className="text-[0.6875rem] text-slate-600 dark:text-slate-300">{label}</div>
                    <div className="font-semibold text-slate-950 dark:text-white">{value}</div>
                  </div>
                ))}
              </div>
            </section>
          );
        })}
      </div>

      {/* 60-Second Bus Load Sparkline */}
      <section className="rounded-md border border-slate-300 bg-white p-3 dark:border-slate-700 dark:bg-[#1c2331]">
        <div className="mb-2 flex items-center justify-between">
          <span className="flex items-center gap-1.5 font-semibold">
            <Activity className="h-3.5 w-3.5 text-sky-500" />
            近 60 秒总线负载率趋势 (%)
          </span>
          <div className="flex items-center gap-3 font-mono-code text-[0.75rem]">
            <span className="flex items-center gap-1 text-sky-600 dark:text-sky-300">
              <span className="inline-block h-2 w-2 rounded-full bg-sky-500" />
              CAN0
            </span>
            <span className="flex items-center gap-1 text-emerald-600 dark:text-emerald-300">
              <span className="inline-block h-2 w-2 rounded-full bg-emerald-500" />
              CAN1
            </span>
          </div>
        </div>
        <div className="h-32 w-full rounded border border-slate-200 bg-slate-50 p-2 dark:border-slate-700 dark:bg-[#141923]">
          <svg viewBox="0 0 600 100" preserveAspectRatio="none" className="h-full w-full">
            {[25, 50, 75].map((pct) => (
              <line
                key={pct}
                x1="0"
                y1={100 - pct}
                x2="600"
                y2={100 - pct}
                stroke="currentColor"
                strokeOpacity="0.18"
                strokeDasharray="4 4"
              />
            ))}
            {history.length >= 2 && (
              <>
                <polyline
                  fill="none"
                  stroke="#38bdf8"
                  strokeWidth="2"
                  points={buildPolyline(history, (s) => s.can0LoadPct, 600, 100)}
                />
                <polyline
                  fill="none"
                  stroke="#34d399"
                  strokeWidth="2"
                  points={buildPolyline(history, (s) => s.can1LoadPct, 600, 100)}
                />
              </>
            )}
          </svg>
        </div>
      </section>

      {/* Top Active IDs */}
      <section className="rounded-md border border-slate-300 bg-white p-3 dark:border-slate-700 dark:bg-[#1c2331]">
        <div className="mb-2 flex items-center justify-between">
          <span className="flex items-center gap-1.5 font-semibold">
            <BarChart3 className="h-3.5 w-3.5 text-amber-500" />
            活跃帧 ID 频次排行 (Top 24)
          </span>
          <span className="font-mono-code text-[0.75rem] text-slate-600 dark:text-slate-300">
            心跳累计: {stats?.heartbeatCount ?? 0} · 失步: {stats?.droppedBytes ?? 0} B
          </span>
        </div>

        {topIds.length === 0 ? (
          <div className="py-6 text-center text-slate-600 dark:text-slate-300">
            暂无活跃报文统计数据
          </div>
        ) : (
          <table className="w-full border-collapse font-mono-code text-[0.75rem]">
            <thead>
              <tr className="border-b border-slate-300 text-left text-slate-700 dark:border-slate-700 dark:text-slate-200">
                <th className="p-1.5">#</th>
                <th className="p-1.5">通道</th>
                <th className="p-1.5">帧 ID</th>
                <th className="p-1.5">协议</th>
                <th className="p-1.5 text-right">帧数</th>
                <th className="p-1.5">占比</th>
                <th className="p-1.5 text-right">最新周期</th>
              </tr>
            </thead>
            <tbody>
              {topIds.map((item, idx) => (
                <tr
                  key={`${item.channel}-${item.id}-${item.isExtended}-${item.isFd}`}
                  className="border-b border-slate-200 dark:border-slate-700/60"
                >
                  <td className="p-1.5 text-slate-500 dark:text-slate-400">{idx + 1}</td>
                  <td className="p-1.5">
                    <span
                      className={`rounded px-1.5 py-0 text-[0.6875rem] font-bold ${
                        item.channel === 0
                          ? "bg-sky-500/20 text-sky-800 dark:text-sky-300"
                          : "bg-emerald-500/20 text-emerald-800 dark:text-emerald-300"
                      }`}
                    >
                      CAN{item.channel}
                    </span>
                  </td>
                  <td className="p-1.5 font-semibold text-slate-950 dark:text-white">
                    0x
                    {item.id
                      .toString(16)
                      .toUpperCase()
                      .padStart(item.isExtended ? 8 : 3, "0")}
                  </td>
                  <td className="p-1.5">{item.isFd ? "CAN-FD" : "CAN"}</td>
                  <td className="p-1.5 text-right font-semibold">
                    {item.count.toLocaleString()}
                  </td>
                  <td className="w-36 p-1.5">
                    <div className="h-2 w-full overflow-hidden rounded bg-slate-200 dark:bg-slate-800">
                      <div
                        className={item.channel === 0 ? "h-full bg-sky-500" : "h-full bg-emerald-500"}
                        style={{ width: `${Math.max(4, (item.count / maxTopCount) * 100)}%` }}
                      />
                    </div>
                  </td>
                  <td className="p-1.5 text-right">
                    {item.periodUs > 0 ? `${(item.periodUs / 1000).toFixed(2)} ms` : "-"}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </section>
    </div>
  );
}
