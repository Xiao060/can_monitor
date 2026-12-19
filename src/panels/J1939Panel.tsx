import { useEffect, useState } from "react";
import {
  AlertTriangle,
  Layers,
  Send,
  Sparkles,
  Trash2,
  Truck,
} from "lucide-react";
import { canApi, isTauriRuntime } from "../api/canApi";
import { useWorkbench } from "../context/WorkbenchContext";
import type { J1939SnapshotDto } from "../types/can";

function fmtHex(bytes: number[]): string {
  return bytes.map((b) => b.toString(16).toUpperCase().padStart(2, "0")).join(" ");
}

function LampPill({ label, state, activeClass }: { label: string; state: number; activeClass: string }) {
  const on = state === 1;
  return (
    <span
      className={`rounded px-1.5 py-0.5 text-[0.6875rem] font-bold ${
        on
          ? activeClass
          : "bg-slate-200 text-slate-500 dark:bg-slate-700 dark:text-slate-400"
      }`}
    >
      {label}:{on ? "ON" : "OFF"}
    </span>
  );
}

export function J1939Panel() {
  const { status, setErrorMsg } = useWorkbench();
  const [subTab, setSubTab] = useState<"pgns" | "dm" | "tp">("pgns");
  const [snap, setSnap] = useState<J1939SnapshotDto | null>(null);
  const [channel, setChannel] = useState(0);

  // Request PGN form
  const [reqPgn, setReqPgn] = useState("65226");
  const [reqSaHex, setReqSaHex] = useState("F9");
  const [reqDaHex, setReqDaHex] = useState("FF");

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let cancelled = false;
    const poll = async () => {
      try {
        const s = await canApi.j1939GetSnapshot();
        if (!cancelled) setSnap(s);
      } catch {
        // Ignore
      }
    };
    poll();
    const timer = window.setInterval(poll, 350);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, []);

  const handleRequestPgn = async () => {
    const pgnVal = reqPgn.trim().toLowerCase().startsWith("0x")
      ? parseInt(reqPgn.trim(), 16)
      : parseInt(reqPgn.trim(), 10);
    const sa = parseInt(reqSaHex.trim(), 16);
    const da = parseInt(reqDaHex.trim(), 16);
    if (Number.isNaN(pgnVal) || Number.isNaN(sa) || Number.isNaN(da)) {
      setErrorMsg("请输入有效的 PGN / SA / DA");
      return;
    }
    setErrorMsg(null);
    try {
      await canApi.j1939RequestPgn(channel, pgnVal, sa & 0xff, da & 0xff);
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handleInjectDemo = async () => {
    try {
      setSnap(await canApi.j1939InjectDemo(channel));
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const pgns = snap?.pgns ?? [];
  const dtcs = snap?.dtcs ?? [];
  const multipackets = snap?.multipackets ?? [];

  return (
    <div className="flex h-full flex-col bg-white text-xs text-slate-900 dark:bg-[#141923] dark:text-slate-100">
      {/* Top Toolbar */}
      <div className="flex flex-wrap items-center gap-2 border-b border-slate-300 bg-slate-100 px-3 py-1.5 dark:border-slate-700 dark:bg-[#1b2230]">
        <div className="flex items-center gap-1.5 font-semibold text-slate-900 dark:text-white">
          <Truck className="h-3.5 w-3.5 text-amber-600 dark:text-amber-400" />
          SAE J1939 (29-bit PGN / TP / DM1)
        </div>

        <div className="flex overflow-hidden rounded border border-slate-300 dark:border-slate-600">
          {(
            [
              ["pgns", `PGN 列表 (${pgns.length})`],
              ["dm", `DM1/DM2 故障码 (${dtcs.length})`],
              ["tp", `多包重组 (${multipackets.length})`],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              onClick={() => setSubTab(id)}
              className={`px-2.5 py-0.5 text-[0.75rem] font-medium ${
                subTab === id
                  ? "bg-amber-600 text-white"
                  : "bg-white text-slate-800 hover:bg-slate-200 dark:bg-[#253044] dark:text-slate-100"
              }`}
            >
              {label}
            </button>
          ))}
        </div>

        <select
          value={channel}
          onChange={(e) => setChannel(Number(e.target.value))}
          className="rounded border border-slate-300 bg-white px-1.5 py-0.5 text-xs dark:border-slate-600 dark:bg-[#141923]"
        >
          {Array.from({ length: Math.max(2, status?.channelCount ?? 2) }, (_, ch) => (
            <option key={ch} value={ch}>
              CAN{ch}
            </option>
          ))}
        </select>

        <button
          type="button"
          onClick={handleInjectDemo}
          className="inline-flex items-center gap-1 rounded bg-sky-600 px-2 py-0.5 text-[0.75rem] font-medium text-white hover:bg-sky-500"
          title="注入 EEC1 / ET1 / CCVS 及 BAM 多包 DM1（含 2 条 SPN/FMI 故障码）演示流量"
        >
          <Sparkles className="h-3 w-3" />
          示例 J1939 + BAM DM1
        </button>

        <button
          type="button"
          onClick={() => canApi.j1939Clear()}
          className="ml-auto inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2 py-0.5 text-[0.75rem] hover:bg-rose-50 hover:text-rose-700 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100"
        >
          <Trash2 className="h-3 w-3" />
          清空
        </button>
      </div>

      {/* Request PGN Bar */}
      <div className="flex flex-wrap items-center gap-2 border-b border-slate-300 bg-slate-50 px-3 py-1.5 dark:border-slate-700 dark:bg-[#171d29]">
        <span className="font-semibold text-slate-700 dark:text-slate-200">
          发送 PGN 59904 请求:
        </span>
        <label className="flex items-center gap-1 font-mono-code">
          <span className="font-sans text-[0.75rem]">目标 PGN:</span>
          <input
            value={reqPgn}
            onChange={(e) => setReqPgn(e.target.value)}
            className="w-24 rounded border border-slate-300 bg-white px-1.5 py-0.5 text-xs dark:border-slate-600 dark:bg-[#141923]"
            placeholder="65226 或 0xFECA"
          />
        </label>
        <label className="flex items-center gap-1 font-mono-code">
          <span className="font-sans text-[0.75rem]">SA:0x</span>
          <input
            value={reqSaHex}
            onChange={(e) => setReqSaHex(e.target.value)}
            className="w-10 rounded border border-slate-300 bg-white px-1 py-0.5 uppercase dark:border-slate-600 dark:bg-[#141923]"
          />
        </label>
        <label className="flex items-center gap-1 font-mono-code">
          <span className="font-sans text-[0.75rem]">DA:0x</span>
          <input
            value={reqDaHex}
            onChange={(e) => setReqDaHex(e.target.value)}
            className="w-10 rounded border border-slate-300 bg-white px-1 py-0.5 uppercase dark:border-slate-600 dark:bg-[#141923]"
          />
        </label>
        <button
          type="button"
          onClick={handleRequestPgn}
          className="inline-flex items-center gap-1 rounded bg-amber-600 px-2.5 py-0.5 text-[0.75rem] font-medium text-white hover:bg-amber-500"
        >
          <Send className="h-3 w-3" />
          请求 PGN
        </button>
        <div className="ml-auto flex items-center gap-1 text-[0.6875rem]">
          {[
            ["DM1", "65226"],
            ["DM2", "65227"],
            ["VI", "65260"],
            ["HOURS", "65253"],
          ].map(([name, val]) => (
            <button
              key={val}
              type="button"
              onClick={() => setReqPgn(val)}
              className="rounded border border-slate-300 bg-white px-1.5 py-0.5 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#1c2331]"
            >
              {name} ({val})
            </button>
          ))}
        </div>
      </div>

      {/* Main Content */}
      <div className="min-h-0 flex-1 overflow-auto p-3">
        {subTab === "pgns" && (
          pgns.length === 0 ? (
            <div className="flex h-full flex-col items-center justify-center gap-2 text-slate-600 dark:text-slate-300">
              <Truck className="h-9 w-9 text-slate-400" />
              <div className="font-semibold">尚未收到 29-bit J1939 扩展帧</div>
              <div className="text-[0.75rem]">
                收到扩展帧后自动拆解 Priority / PGN / SA / DA 并自动重组 BAM/RTS-CTS 多包；也可点击上方“示例 J1939 + BAM DM1”体验
              </div>
            </div>
          ) : (
            <table className="w-full border-collapse font-mono-code text-[0.75rem]">
              <thead>
                <tr className="border-b border-slate-300 bg-slate-100 text-left font-sans text-slate-700 dark:border-slate-700 dark:bg-[#1b2230] dark:text-slate-200">
                  <th className="px-2 py-1.5">通道</th>
                  <th className="px-2 py-1.5">Prio</th>
                  <th className="px-2 py-1.5">PGN (Dec / Hex)</th>
                  <th className="px-2 py-1.5">SA → DA</th>
                  <th className="px-2 py-1.5 text-right">长度</th>
                  <th className="px-2 py-1.5 text-right">计数</th>
                  <th className="px-2 py-1.5">名称与快速解码</th>
                  <th className="px-2 py-1.5">载荷 (Hex)</th>
                </tr>
              </thead>
              <tbody>
                {pgns.map((row) => (
                  <tr
                    key={`${row.channel}:${row.pgn}:${row.sa}`}
                    className="border-b border-slate-200 hover:bg-slate-50 dark:border-slate-800 dark:hover:bg-slate-800/60"
                  >
                    <td className="px-2 py-1.5">CAN{row.channel}</td>
                    <td className="px-2 py-1.5">{row.priority}</td>
                    <td className="px-2 py-1.5 font-bold text-amber-700 dark:text-amber-300">
                      {row.pgn} (0x{row.pgn.toString(16).toUpperCase().padStart(4, "0")})
                      {row.isMultipacket && (
                        <span className="ml-1 rounded bg-violet-500/25 px-1 text-[0.625rem] text-violet-800 dark:text-violet-200">
                          TP
                        </span>
                      )}
                    </td>
                    <td className="px-2 py-1.5">
                      0x{row.sa.toString(16).toUpperCase().padStart(2, "0")} →{" "}
                      {row.da !== null
                        ? `0x${row.da.toString(16).toUpperCase().padStart(2, "0")}`
                        : "广播"}
                    </td>
                    <td className="px-2 py-1.5 text-right">{row.len}B</td>
                    <td className="px-2 py-1.5 text-right">{row.count}</td>
                    <td className="px-2 py-1.5 font-sans">
                      <div className="font-semibold text-slate-900 dark:text-white">
                        {row.pgnName}
                      </div>
                      <div className="text-[0.6875rem] text-teal-700 dark:text-teal-300">
                        {row.summary}
                      </div>
                    </td>
                    <td className="max-w-[220px] truncate px-2 py-1.5 text-slate-600 dark:text-slate-300">
                      {fmtHex(row.data)}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )
        )}

        {subTab === "dm" && (
          dtcs.length === 0 ? (
            <div className="flex h-full flex-col items-center justify-center gap-2 text-slate-600 dark:text-slate-300">
              <AlertTriangle className="h-9 w-9 text-slate-400" />
              <div className="font-semibold">当前无 DM1 / DM2 故障码</div>
            </div>
          ) : (
            <div className="space-y-2">
              {dtcs.map((d, idx) => (
                <div
                  key={`${d.channel}:${d.sa}:${d.spn}:${d.fmi}:${idx}`}
                  className="rounded border border-rose-500/40 bg-rose-500/10 p-2.5"
                >
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="rounded bg-rose-600 px-1.5 py-0.5 font-mono-code text-[0.6875rem] font-bold text-white">
                      {d.kind}
                    </span>
                    <span className="font-mono-code font-bold text-slate-950 dark:text-white">
                      SPN {d.spn} · FMI {d.fmi}
                    </span>
                    <span className="font-mono-code text-[0.75rem] text-slate-700 dark:text-slate-200">
                      发生次数 OC={d.oc} · SA=0x{d.sa.toString(16).toUpperCase().padStart(2, "0")} (CAN{d.channel})
                    </span>
                    <div className="ml-auto flex items-center gap-1">
                      <LampPill label="MIL" state={d.lamps.mil} activeClass="bg-amber-500 text-slate-950" />
                      <LampPill label="RED" state={d.lamps.redStop} activeClass="bg-rose-600 text-white" />
                      <LampPill label="AWL" state={d.lamps.amberWarning} activeClass="bg-amber-400 text-slate-950" />
                      <LampPill label="PROT" state={d.lamps.protect} activeClass="bg-sky-600 text-white" />
                    </div>
                  </div>
                  <div className="mt-1 text-slate-800 dark:text-slate-200">
                    FMI 释义：{d.fmiDesc}
                  </div>
                </div>
              ))}
            </div>
          )
        )}

        {subTab === "tp" && (
          multipackets.length === 0 ? (
            <div className="flex h-full flex-col items-center justify-center gap-2 text-slate-600 dark:text-slate-300">
              <Layers className="h-9 w-9 text-slate-400" />
              <div className="font-semibold">暂无已重组的多包长报文</div>
              <div className="text-[0.75rem]">支持 TP.CM (BAM / RTS-CTS) + TP.DT 自动重组（最高 1785 字节）</div>
            </div>
          ) : (
            <div className="space-y-2">
              {multipackets.map((m, idx) => (
                <div
                  key={idx}
                  className="rounded border border-violet-500/40 bg-violet-500/10 p-2.5 font-mono-code text-[0.75rem]"
                >
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="rounded bg-violet-600 px-1.5 py-0.5 text-[0.6875rem] font-bold text-white">
                      {m.transport}
                    </span>
                    <span className="font-bold text-slate-950 dark:text-white">
                      PGN {m.targetPgn} (0x{m.targetPgn.toString(16).toUpperCase().padStart(4, "0")}) ·{" "}
                      {m.pgnName}
                    </span>
                    <span className="text-slate-700 dark:text-slate-200">
                      SA=0x{m.sa.toString(16).toUpperCase().padStart(2, "0")} → DA=0x
                      {m.da.toString(16).toUpperCase().padStart(2, "0")} · {m.totalLen}B ({m.packets} 包)
                    </span>
                  </div>
                  <div className="mt-1 font-sans text-teal-800 dark:text-teal-300">{m.summary}</div>
                  <div className="mt-1 select-text break-all rounded bg-white/80 p-1.5 text-slate-900 dark:bg-[#141923] dark:text-slate-100">
                    {fmtHex(m.data)}
                  </div>
                </div>
              ))}
            </div>
          )
        )}
      </div>
    </div>
  );
}
