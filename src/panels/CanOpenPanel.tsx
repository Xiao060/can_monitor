import { useEffect, useRef, useState } from "react";
import {
  Cpu,
  Download,
  Network,
  RefreshCw,
  Send,
  Sparkles,
  Trash2,
  Upload,
} from "lucide-react";
import { canApi, isTauriRuntime } from "../api/canApi";
import { useWorkbench } from "../context/WorkbenchContext";
import type { CanOpenSnapshotDto, SdoResultDto } from "../types/can";

function fmtHex(bytes: number[]): string {
  return bytes.map((b) => b.toString(16).toUpperCase().padStart(2, "0")).join(" ");
}

function parseHexBytes(text: string): number[] | null {
  const cleaned = text.trim().replace(/0x/gi, "");
  if (!cleaned) return [];
  const tokens = cleaned.split(/[\s,;]+/).filter(Boolean);
  const out: number[] = [];
  for (const tok of tokens) {
    if (!/^[0-9a-fA-F]{1,2}$/.test(tok)) return null;
    out.push(parseInt(tok, 16));
  }
  return out;
}

export function CanOpenPanel() {
  const { status, setErrorMsg } = useWorkbench();
  const [subTab, setSubTab] = useState<"nodes" | "sdo" | "events">("nodes");
  const [snap, setSnap] = useState<CanOpenSnapshotDto | null>(null);
  const [channel, setChannel] = useState(0);
  const [nmtNodeId, setNmtNodeId] = useState(0);

  // SDO Read/Write form
  const [sdoNodeId, setSdoNodeId] = useState(1);
  const [sdoIndexHex, setSdoIndexHex] = useState("1008");
  const [sdoSubHex, setSdoSubHex] = useState("00");
  const [sdoWriteHex, setSdoWriteHex] = useState("0F 00");
  const [sdoBusy, setSdoBusy] = useState(false);
  const [sdoHistory, setSdoHistory] = useState<SdoResultDto[]>([]);
  const [edsToast, setEdsToast] = useState<string | null>(null);

  const edsInputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let cancelled = false;
    const poll = async () => {
      try {
        const s = await canApi.canopenGetSnapshot();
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

  const handleOpenEdsClick = async () => {
    if (isTauriRuntime()) {
      setErrorMsg(null);
      try {
        const res = await canApi.pickAndLoadEds();
        if (res) {
          setSnap(await canApi.canopenGetSnapshot());
          setEdsToast(`已导入 ${res.fileName} (${res.encoding})`);
          window.setTimeout(() => setEdsToast(null), 3000);
        }
      } catch (e) {
        setErrorMsg(String(e));
      }
      return;
    }
    edsInputRef.current?.click();
  };

  const handleLoadEdsFile = async (file: File) => {
    try {
      const text = await file.text();
      await canApi.canopenLoadEds(file.name, text);
      setSnap(await canApi.canopenGetSnapshot());
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handleLoadDemoEds = async () => {
    try {
      await canApi.canopenLoadDemoEds();
      setSnap(await canApi.canopenGetSnapshot());
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handleInjectDemo = async () => {
    try {
      if (!snap?.eds.loaded) {
        await canApi.canopenLoadDemoEds();
      }
      setSnap(await canApi.canopenInjectDemo(channel));
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handleSendNmt = async (cmd: number) => {
    setErrorMsg(null);
    try {
      await canApi.canopenSendNmt(channel, cmd, nmtNodeId);
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handleSdoRead = async () => {
    const idx = parseInt(sdoIndexHex.trim().replace(/^0x/i, ""), 16);
    const sub = parseInt(sdoSubHex.trim().replace(/^0x/i, ""), 16);
    if (Number.isNaN(idx) || Number.isNaN(sub)) {
      setErrorMsg("请输入有效的十六进制 Index / SubIndex");
      return;
    }
    setSdoBusy(true);
    setErrorMsg(null);
    try {
      const res = await canApi.canopenSdoUpload(channel, sdoNodeId, idx, sub, 600);
      setSdoHistory((prev) => [res, ...prev].slice(0, 50));
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setSdoBusy(false);
    }
  };

  const handleSdoWrite = async () => {
    const idx = parseInt(sdoIndexHex.trim().replace(/^0x/i, ""), 16);
    const sub = parseInt(sdoSubHex.trim().replace(/^0x/i, ""), 16);
    const bytes = parseHexBytes(sdoWriteHex);
    if (Number.isNaN(idx) || Number.isNaN(sub) || !bytes || bytes.length === 0) {
      setErrorMsg("请输入有效的 Index / SubIndex 与写入 Hex 字节（低字节在前）");
      return;
    }
    setSdoBusy(true);
    setErrorMsg(null);
    try {
      const res = await canApi.canopenSdoDownload(channel, sdoNodeId, idx, sub, bytes, 600);
      setSdoHistory((prev) => [res, ...prev].slice(0, 50));
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setSdoBusy(false);
    }
  };

  const nodes = snap?.nodes ?? [];
  const events = snap?.events ?? [];
  const eds = snap?.eds;

  return (
    <div className="flex h-full flex-col bg-white text-xs text-slate-900 dark:bg-[#141923] dark:text-slate-100">
      {/* Top Toolbar: Tabs + EDS + Demo */}
      <div className="flex flex-wrap items-center gap-2 border-b border-slate-300 bg-slate-100 px-3 py-1.5 dark:border-slate-700 dark:bg-[#1b2230]">
        <div className="flex items-center gap-1.5 font-semibold text-slate-900 dark:text-white">
          <Network className="h-3.5 w-3.5 text-emerald-600 dark:text-emerald-400" />
          CANopen (CiA 301/302)
        </div>

        <div className="flex overflow-hidden rounded border border-slate-300 dark:border-slate-600">
          {(
            [
              ["nodes", `节点监控 (${nodes.length})`],
              ["sdo", "SDO 读写 & EDS"],
              ["events", `报文流 (${events.length})`],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              onClick={() => setSubTab(id)}
              className={`px-2.5 py-0.5 text-[0.75rem] font-medium ${
                subTab === id
                  ? "bg-emerald-600 text-white"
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

        <input
          ref={edsInputRef}
          type="file"
          accept=".eds,.dcf,.ini,.txt"
          className="hidden"
          onChange={(e) => {
            const f = e.target.files?.[0];
            if (f) handleLoadEdsFile(f);
            e.target.value = "";
          }}
        />
        <button
          type="button"
          onClick={handleOpenEdsClick}
          className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2 py-0.5 text-[0.75rem] hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100"
          title="使用系统对话框导入 EDS/DCF（自动识别 UTF-8 / GBK）"
        >
          <Upload className="h-3 w-3" />
          导入 EDS
        </button>

        {edsToast && (
          <span className="font-medium text-emerald-700 dark:text-emerald-300">{edsToast}</span>
        )}

        <button
          type="button"
          onClick={handleLoadDemoEds}
          className="inline-flex items-center gap-1 rounded border border-teal-500/50 bg-teal-500/15 px-2 py-0.5 text-[0.75rem] text-teal-800 hover:bg-teal-500/25 dark:text-teal-300"
        >
          示例 EDS
        </button>

        <button
          type="button"
          onClick={handleInjectDemo}
          className="inline-flex items-center gap-1 rounded bg-sky-600 px-2 py-0.5 text-[0.75rem] font-medium text-white hover:bg-sky-500"
          title="注入模拟心跳、TPDO1、EMCY、SDO 报文用于演示"
        >
          <Sparkles className="h-3 w-3" />
          示例流量
        </button>

        <button
          type="button"
          onClick={() => canApi.canopenClear()}
          className="ml-auto inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2 py-0.5 text-[0.75rem] hover:bg-rose-50 hover:text-rose-700 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100"
        >
          <Trash2 className="h-3 w-3" />
          清空
        </button>
      </div>

      {/* NMT Master Control Strip */}
      <div className="flex flex-wrap items-center gap-1.5 border-b border-slate-300 bg-slate-50 px-3 py-1.5 dark:border-slate-700 dark:bg-[#171d29]">
        <span className="font-semibold text-slate-700 dark:text-slate-200">NMT 主站控制:</span>
        <label className="flex items-center gap-1 text-[0.75rem]">
          <span>Node-ID (0=全部)</span>
          <input
            type="number"
            min={0}
            max={127}
            value={nmtNodeId}
            onChange={(e) => setNmtNodeId(Math.min(127, Math.max(0, Number(e.target.value) || 0)))}
            className="w-14 rounded border border-slate-300 bg-white px-1.5 py-0.5 font-mono-code text-xs dark:border-slate-600 dark:bg-[#141923]"
          />
        </label>
        {[
          { cmd: 0x01, label: "Start (01)", cls: "bg-emerald-600 text-white hover:bg-emerald-500" },
          { cmd: 0x02, label: "Stop (02)", cls: "bg-rose-600 text-white hover:bg-rose-500" },
          { cmd: 0x80, label: "Pre-Op (80)", cls: "bg-amber-600 text-white hover:bg-amber-500" },
          { cmd: 0x81, label: "Reset Node (81)", cls: "bg-slate-700 text-white hover:bg-slate-600" },
          { cmd: 0x82, label: "Reset Comm (82)", cls: "bg-slate-700 text-white hover:bg-slate-600" },
        ].map((b) => (
          <button
            key={b.cmd}
            type="button"
            onClick={() => handleSendNmt(b.cmd)}
            className={`rounded px-2 py-0.5 text-[0.75rem] font-medium ${b.cls}`}
          >
            {b.label}
          </button>
        ))}
        <button
          type="button"
          onClick={() => canApi.canopenSendSync(channel).catch((e) => setErrorMsg(String(e)))}
          className="ml-auto inline-flex items-center gap-1 rounded border border-sky-500/50 bg-sky-500/15 px-2 py-0.5 text-[0.75rem] font-medium text-sky-800 hover:bg-sky-500/25 dark:text-sky-300"
        >
          <RefreshCw className="h-3 w-3" />
          发送 SYNC (0x080)
        </button>
      </div>

      {/* Main Content */}
      <div className="min-h-0 flex-1 overflow-auto p-3">
        {subTab === "nodes" && (
          nodes.length === 0 ? (
            <div className="flex h-full flex-col items-center justify-center gap-2 text-slate-600 dark:text-slate-300">
              <Cpu className="h-9 w-9 text-slate-400" />
              <div className="font-semibold">尚未检测到 CANopen 节点</div>
              <div className="text-[0.75rem]">
                收到任意 0x700+ID 心跳、PDO、SDO 或 EMCY 报文时会自动识别节点；也可点击上方“示例流量”预览
              </div>
            </div>
          ) : (
            <table className="w-full border-collapse font-mono-code text-[0.75rem]">
              <thead>
                <tr className="border-b border-slate-300 bg-slate-100 text-left font-sans text-slate-700 dark:border-slate-700 dark:bg-[#1b2230] dark:text-slate-200">
                  <th className="px-2 py-1.5">通道</th>
                  <th className="px-2 py-1.5">Node-ID</th>
                  <th className="px-2 py-1.5">NMT 状态</th>
                  <th className="px-2 py-1.5 text-right">心跳周期</th>
                  <th className="px-2 py-1.5 text-right">PDO 帧</th>
                  <th className="px-2 py-1.5 text-right">SDO 帧</th>
                  <th className="px-2 py-1.5 text-right">EMCY 告警</th>
                  <th className="px-2 py-1.5">最近 EMCY 详情</th>
                </tr>
              </thead>
              <tbody>
                {nodes.map((n) => (
                  <tr
                    key={`${n.channel}:${n.nodeId}`}
                    className="border-b border-slate-200 hover:bg-slate-50 dark:border-slate-800 dark:hover:bg-slate-800/60"
                  >
                    <td className="px-2 py-1.5">CAN{n.channel}</td>
                    <td className="px-2 py-1.5 font-bold text-sky-700 dark:text-sky-300">
                      Node {n.nodeId} (0x{n.nodeId.toString(16).toUpperCase().padStart(2, "0")})
                    </td>
                    <td className="px-2 py-1.5">
                      <span
                        className={`rounded px-1.5 py-0.5 text-[0.6875rem] font-semibold ${
                          n.nmtState.includes("Operational") && !n.nmtState.includes("Pre-")
                            ? "bg-emerald-500/20 text-emerald-800 dark:text-emerald-300"
                            : n.nmtState.includes("Pre-Operational")
                              ? "bg-amber-500/20 text-amber-800 dark:text-amber-300"
                              : "bg-slate-500/20 text-slate-700 dark:text-slate-300"
                        }`}
                      >
                        {n.nmtState}
                      </span>
                    </td>
                    <td className="px-2 py-1.5 text-right">
                      {n.heartbeatPeriodMs > 0 ? `${n.heartbeatPeriodMs.toFixed(1)} ms` : "-"}
                    </td>
                    <td className="px-2 py-1.5 text-right">{n.pdoCount}</td>
                    <td className="px-2 py-1.5 text-right">{n.sdoCount}</td>
                    <td className="px-2 py-1.5 text-right">
                      <span className={n.emcyCount > 0 ? "font-bold text-rose-500" : ""}>
                        {n.emcyCount}
                      </span>
                    </td>
                    <td className="px-2 py-1.5 text-rose-600 dark:text-rose-300">
                      {n.lastEmcy ?? "-"}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )
        )}

        {subTab === "sdo" && (
          <div className="grid h-full grid-cols-1 gap-3 lg:grid-cols-[1fr_1fr]">
            {/* Left: Interactive SDO Client */}
            <div className="flex flex-col gap-2">
              <div className="rounded border border-slate-300 bg-slate-50 p-2.5 dark:border-slate-700 dark:bg-[#1b2230]">
                <div className="mb-2 font-semibold text-slate-900 dark:text-white">
                  SDO 客户端（支持 Expedited 快速传输与 Segmented 分段传输）
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  <label className="flex items-center gap-1">
                    <span>Node:</span>
                    <input
                      type="number"
                      min={1}
                      max={127}
                      value={sdoNodeId}
                      onChange={(e) => setSdoNodeId(Number(e.target.value) || 1)}
                      className="w-14 rounded border border-slate-300 bg-white px-1.5 py-1 font-mono-code text-xs dark:border-slate-600 dark:bg-[#141923]"
                    />
                  </label>
                  <label className="flex items-center gap-1 font-mono-code">
                    <span className="font-sans">Idx:0x</span>
                    <input
                      value={sdoIndexHex}
                      onChange={(e) => setSdoIndexHex(e.target.value)}
                      className="w-16 rounded border border-slate-300 bg-white px-1.5 py-1 uppercase dark:border-slate-600 dark:bg-[#141923]"
                    />
                  </label>
                  <label className="flex items-center gap-1 font-mono-code">
                    <span className="font-sans">Sub:0x</span>
                    <input
                      value={sdoSubHex}
                      onChange={(e) => setSdoSubHex(e.target.value)}
                      className="w-12 rounded border border-slate-300 bg-white px-1.5 py-1 uppercase dark:border-slate-600 dark:bg-[#141923]"
                    />
                  </label>
                  <button
                    type="button"
                    disabled={sdoBusy}
                    onClick={handleSdoRead}
                    className="inline-flex items-center gap-1 rounded bg-sky-600 px-2.5 py-1 font-medium text-white hover:bg-sky-500 disabled:opacity-40"
                  >
                    <Download className="h-3 w-3" />
                    SDO 读取
                  </button>
                </div>

                <div className="mt-2 flex items-center gap-2">
                  <input
                    value={sdoWriteHex}
                    onChange={(e) => setSdoWriteHex(e.target.value)}
                    placeholder="写入数据 (Hex 小端序, 如 0F 00)"
                    className="flex-1 rounded border border-slate-300 bg-white px-2 py-1 font-mono-code text-xs uppercase dark:border-slate-600 dark:bg-[#141923]"
                  />
                  <button
                    type="button"
                    disabled={sdoBusy}
                    onClick={handleSdoWrite}
                    className="inline-flex items-center gap-1 rounded bg-amber-600 px-2.5 py-1 font-medium text-white hover:bg-amber-500 disabled:opacity-40"
                  >
                    <Send className="h-3 w-3" />
                    SDO 写入
                  </button>
                </div>
              </div>

              <div className="min-h-0 flex-1 overflow-auto rounded border border-slate-300 p-2 dark:border-slate-700">
                <div className="mb-1 text-[0.75rem] font-semibold text-slate-600 dark:text-slate-300">
                  SDO 执行记录
                </div>
                {sdoHistory.length === 0 ? (
                  <div className="py-6 text-center text-slate-500">暂无 SDO 交互记录</div>
                ) : (
                  <div className="space-y-1.5 font-mono-code text-[0.75rem]">
                    {sdoHistory.map((h, i) => (
                      <div
                        key={i}
                        className={`rounded border px-2 py-1 ${
                          h.ok
                            ? "border-emerald-500/40 bg-emerald-500/10"
                            : "border-rose-500/50 bg-rose-500/10"
                        }`}
                      >
                        <div className="flex items-center justify-between">
                          <span className="font-semibold">
                            Node {h.nodeId} · 0x{h.index.toString(16).toUpperCase().padStart(4, "0")}:
                            {h.subIndex.toString(16).toUpperCase().padStart(2, "0")}{" "}
                            {h.objectName ? `[${h.objectName}]` : ""}
                          </span>
                          <span className="text-[0.6875rem] text-slate-500">
                            {h.elapsedMs.toFixed(1)} ms
                          </span>
                        </div>
                        <div className="mt-0.5 text-slate-900 dark:text-slate-100">
                          {h.formatted}
                        </div>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </div>

            {/* Right: EDS Object Dictionary Browser */}
            <div className="flex min-h-0 flex-col rounded border border-slate-300 dark:border-slate-700">
              <div className="border-b border-slate-300 bg-slate-100 px-2.5 py-1.5 font-semibold dark:border-slate-700 dark:bg-[#1b2230]">
                {eds?.loaded
                  ? `EDS 对象字典: ${eds.productName || eds.fileName} (${eds.entries.length} 项)`
                  : "对象字典 (未加载 EDS)"}
              </div>
              <div className="min-h-0 flex-1 overflow-auto p-1.5">
                {!eds?.loaded ? (
                  <div className="py-8 text-center text-slate-500">
                    点击上方“导入 EDS”或“示例 EDS”加载对象字典，点击条目自动填入 SDO 索引
                  </div>
                ) : (
                  <div className="space-y-0.5 font-mono-code text-[0.75rem]">
                    {eds.entries.map((e) => (
                      <div
                        key={`${e.index}:${e.subIndex}`}
                        onClick={() => {
                          setSdoIndexHex(e.index.toString(16).toUpperCase().padStart(4, "0"));
                          setSdoSubHex(e.subIndex.toString(16).toUpperCase().padStart(2, "0"));
                        }}
                        className="flex cursor-pointer items-center gap-2 rounded px-2 py-1 hover:bg-sky-500/15"
                      >
                        <span className="font-bold text-teal-700 dark:text-teal-300">
                          0x{e.index.toString(16).toUpperCase().padStart(4, "0")}:
                          {e.subIndex.toString(16).toUpperCase().padStart(2, "0")}
                        </span>
                        <span className="flex-1 truncate font-sans text-slate-900 dark:text-slate-100">
                          {e.name}
                        </span>
                        <span className="text-[0.6875rem] text-slate-500">{e.dataType}</span>
                        <span className="rounded bg-slate-200 px-1 text-[0.6875rem] dark:bg-slate-700">
                          {e.accessType}
                        </span>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </div>
          </div>
        )}

        {subTab === "events" && (
          <table className="w-full border-collapse font-mono-code text-[0.75rem]">
            <thead>
              <tr className="border-b border-slate-300 bg-slate-100 text-left font-sans text-slate-700 dark:border-slate-700 dark:bg-[#1b2230] dark:text-slate-200">
                <th className="px-2 py-1">通道</th>
                <th className="px-2 py-1">COB-ID</th>
                <th className="px-2 py-1">服务</th>
                <th className="px-2 py-1">节点</th>
                <th className="px-2 py-1">解析详情</th>
                <th className="px-2 py-1">原始数据</th>
              </tr>
            </thead>
            <tbody>
              {events.map((ev, i) => (
                <tr
                  key={i}
                  className="border-b border-slate-200 hover:bg-slate-50 dark:border-slate-800 dark:hover:bg-slate-800/60"
                >
                  <td className="px-2 py-1">CAN{ev.channel}</td>
                  <td className="px-2 py-1 font-semibold">
                    0x{ev.cobId.toString(16).toUpperCase().padStart(3, "0")}
                  </td>
                  <td className="px-2 py-1">
                    <span
                      className={`rounded px-1.5 py-0 text-[0.6875rem] font-semibold ${
                        ev.service === "Emcy"
                          ? "bg-rose-500/20 text-rose-700 dark:text-rose-300"
                          : ev.service === "Heartbeat"
                            ? "bg-emerald-500/20 text-emerald-700 dark:text-emerald-300"
                            : ev.service === "SdoRx" || ev.service === "SdoTx"
                              ? "bg-sky-500/20 text-sky-700 dark:text-sky-300"
                              : "bg-slate-500/20 text-slate-700 dark:text-slate-300"
                      }`}
                    >
                      {ev.service}
                    </span>
                  </td>
                  <td className="px-2 py-1">{ev.nodeId !== null ? `N${ev.nodeId}` : "-"}</td>
                  <td className="px-2 py-1 font-sans text-slate-900 dark:text-slate-100">
                    {ev.summary}
                  </td>
                  <td className="px-2 py-1 text-slate-600 dark:text-slate-300">
                    {fmtHex(ev.data)}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
    </div>
  );
}
