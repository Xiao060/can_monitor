import { useState } from "react";
import { CheckCircle2, Download, Filter, ShieldAlert, Trash2, Upload } from "lucide-react";
import { canApi } from "../api/canApi";
import { useWorkbench } from "../context/WorkbenchContext";
import type { HardwareFilter } from "../types/can";

function makeDefaultFilters(channel: number): HardwareFilter[] {
  return Array.from({ length: 14 }, (_, group) => ({
    channel,
    group,
    enabled: false,
    is_extended: false,
    acceptance_id: 0,
    mask: 0x7ff,
  }));
}

function describeFilter(f: HardwareFilter): string {
  if (!f.enabled) return "未启用";
  const bitMask = f.is_extended ? 0x1fff_ffff : 0x7ff;
  const id = f.acceptance_id & bitMask;
  const m = f.mask & bitMask;
  if (m === 0) return "全部通过";
  if (m === bitMask) {
    return `精确 0x${id.toString(16).toUpperCase()}`;
  }
  const lo = id & m;
  const hi = (id & m) | (~m & bitMask);
  return `0x${lo.toString(16).toUpperCase()} .. 0x${hi.toString(16).toUpperCase()}`;
}

export function HwFilterPanel() {
  const { status, setErrorMsg } = useWorkbench();
  const [channel, setChannel] = useState<number>(0);
  const [masterEnable, setMasterEnable] = useState<boolean>(false);
  const [filters, setFilters] = useState<HardwareFilter[]>(() => makeDefaultFilters(0));
  const [loading, setLoading] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);

  const connected = status?.connected ?? false;
  const running = status?.running ?? false;

  const handleRead = async (targetCh = channel) => {
    setLoading(true);
    setErrorMsg(null);
    setNotice(null);
    try {
      const res = await canApi.readHwFilters(targetCh);
      setMasterEnable(res.masterEnable);
      setFilters(res.filters.length === 14 ? res.filters : makeDefaultFilters(targetCh));
      setNotice(`已从设备读取 CAN${targetCh} 的 14 组硬件滤波器`);
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setLoading(false);
    }
  };

  const handleApply = async () => {
    setLoading(true);
    setErrorMsg(null);
    setNotice(null);
    try {
      const res = await canApi.applyHwFilters({
        channel,
        masterEnable,
        filters,
      });
      setMasterEnable(res.masterEnable);
      setFilters(res.filters);
      setNotice(
        `已写入 CAN${channel} 硬件滤波（总开关=${res.masterEnable ? "开" : "关"}，有效组=${res.filters.filter((f) => f.enabled).length}）`
      );
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setLoading(false);
    }
  };

  const updateRow = (idx: number, patch: Partial<HardwareFilter>) => {
    setFilters((prev) =>
      prev.map((row, i) => (i === idx ? { ...row, ...patch, channel } : row))
    );
  };

  const switchChannel = (nextCh: number) => {
    setChannel(nextCh);
    setNotice(null);
    setFilters(makeDefaultFilters(nextCh));
    if (connected && !running) {
      handleRead(nextCh);
    }
  };

  return (
    <div className="flex h-full flex-col bg-slate-100 text-xs text-slate-900 dark:bg-[#141923] dark:text-slate-100">
      {/* Top Toolbar */}
      <div className="flex flex-wrap items-center gap-2 border-b border-slate-300 bg-white px-3 py-2 dark:border-slate-700 dark:bg-[#1b2230]">
        <span className="flex items-center gap-1.5 font-semibold">
          <Filter className="h-3.5 w-3.5 text-sky-600 dark:text-sky-400" />
          14 组硬件滤波器（0x43）
        </span>

        <select
          value={channel}
          onChange={(e) => switchChannel(Number(e.target.value))}
          className="rounded border border-slate-300 bg-white px-2 py-1 font-semibold text-slate-900 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-100"
        >
          {Array.from({ length: Math.max(2, status?.channelCount ?? 2) }, (_, ch) => (
            <option key={ch} value={ch}>
              CAN{ch}
            </option>
          ))}
        </select>

        <label className="flex cursor-pointer items-center gap-1.5 rounded border border-slate-300 bg-slate-50 px-2 py-1 font-medium dark:border-slate-600 dark:bg-[#141923]">
          <input
            type="checkbox"
            checked={masterEnable}
            disabled={running}
            onChange={(e) => setMasterEnable(e.target.checked)}
            className="accent-emerald-500"
          />
          硬件滤波总使能
        </label>

        <button
          type="button"
          disabled={!connected || running || loading}
          onClick={() => handleRead(channel)}
          className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2.5 py-1 text-slate-800 hover:bg-slate-200 disabled:opacity-45 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100 dark:hover:bg-slate-700"
        >
          <Download className="h-3 w-3" />
          从设备读取
        </button>

        <button
          type="button"
          disabled={!connected || running || loading}
          onClick={handleApply}
          className="inline-flex items-center gap-1 rounded bg-sky-600 px-3 py-1 font-medium text-white hover:bg-sky-500 disabled:opacity-45"
        >
          <Upload className="h-3 w-3" />
          写入硬件
        </button>

        <button
          type="button"
          disabled={running}
          onClick={() => {
            setMasterEnable(false);
            setFilters(makeDefaultFilters(channel));
          }}
          className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2 py-1 text-slate-800 hover:bg-rose-50 hover:text-rose-700 disabled:opacity-45 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100 dark:hover:bg-rose-950/60 dark:hover:text-rose-300"
        >
          <Trash2 className="h-3 w-3" />
          重置全部
        </button>

        {running && (
          <span className="ml-auto flex items-center gap-1 text-[0.75rem] font-medium text-amber-700 dark:text-amber-300">
            <ShieldAlert className="h-3.5 w-3.5" />
            需先停止通道后再读写硬件滤波器
          </span>
        )}
      </div>

      {/* Info / Notice Strip */}
      <div className="flex items-center justify-between border-b border-slate-200 bg-slate-50 px-3 py-1.5 text-[0.75rem] text-slate-700 dark:border-slate-700/70 dark:bg-[#18202c] dark:text-slate-300">
        <span>
          掩码位规则：1 = 参与比对，0 = 屏蔽（例：STD ID=0x200 掩码=0x7F0 匹配 0x200..0x20F）。写入时自动紧凑排列启用的组，避免固件遇禁用组提前截断。
        </span>
        {notice && (
          <span className="ml-2 inline-flex shrink-0 items-center gap-1 font-medium text-emerald-700 dark:text-emerald-300">
            <CheckCircle2 className="h-3.5 w-3.5" />
            {notice}
          </span>
        )}
      </div>

      {/* 14-Group Filter Grid */}
      <div className="flex-1 overflow-auto p-2.5">
        <table className="w-full border-collapse font-mono-code text-xs">
          <thead>
            <tr className="border-b border-slate-300 bg-slate-200/70 text-left text-[0.75rem] text-slate-800 dark:border-slate-700 dark:bg-[#20293a] dark:text-slate-200">
              <th className="p-1.5">组号</th>
              <th className="p-1.5">启用</th>
              <th className="p-1.5">帧类型</th>
              <th className="p-1.5">验收 ID (Hex)</th>
              <th className="p-1.5">屏蔽掩码 (Hex)</th>
              <th className="p-1.5">匹配效果预览</th>
            </tr>
          </thead>
          <tbody>
            {filters.map((f, idx) => (
              <tr
                key={f.group}
                className={`border-b border-slate-200 dark:border-slate-700/60 ${
                  f.enabled
                    ? "bg-sky-500/10"
                    : "bg-white hover:bg-slate-50 dark:bg-[#1c2331] dark:hover:bg-slate-800/50"
                }`}
              >
                <td className="p-1.5 font-semibold text-slate-700 dark:text-slate-300">
                  #{String(f.group).padStart(2, "0")}
                </td>
                <td className="p-1.5">
                  <input
                    type="checkbox"
                    checked={f.enabled}
                    disabled={running}
                    onChange={(e) => {
                      updateRow(idx, { enabled: e.target.checked });
                      if (e.target.checked && !masterEnable) setMasterEnable(true);
                    }}
                    className="accent-sky-500"
                  />
                </td>
                <td className="p-1.5">
                  <select
                    value={f.is_extended ? "ext" : "std"}
                    disabled={running}
                    onChange={(e) => {
                      const ext = e.target.value === "ext";
                      updateRow(idx, {
                        is_extended: ext,
                        mask: ext ? 0x1fff_ffff : 0x7ff,
                      });
                    }}
                    className="rounded border border-slate-300 bg-white px-1.5 py-0.5 text-xs dark:border-slate-600 dark:bg-[#141923]"
                  >
                    <option value="std">标准帧 (11-bit)</option>
                    <option value="ext">扩展帧 (29-bit)</option>
                  </select>
                </td>
                <td className="p-1.5">
                  <div className="inline-flex items-center rounded border border-slate-300 bg-white px-1.5 py-0.5 dark:border-slate-600 dark:bg-[#141923]">
                    <span className="mr-1 text-slate-500 dark:text-slate-400">0x</span>
                    <input
                      type="text"
                      disabled={running}
                      value={f.acceptance_id.toString(16).toUpperCase()}
                      onChange={(e) => {
                        const v = Number.parseInt(e.target.value.replace(/[^0-9a-fA-F]/g, ""), 16);
                        updateRow(idx, { acceptance_id: Number.isFinite(v) ? v : 0 });
                      }}
                      className="w-24 bg-transparent uppercase text-slate-900 outline-none dark:text-slate-100"
                    />
                  </div>
                </td>
                <td className="p-1.5">
                  <div className="inline-flex items-center rounded border border-slate-300 bg-white px-1.5 py-0.5 dark:border-slate-600 dark:bg-[#141923]">
                    <span className="mr-1 text-slate-500 dark:text-slate-400">0x</span>
                    <input
                      type="text"
                      disabled={running}
                      value={f.mask.toString(16).toUpperCase()}
                      onChange={(e) => {
                        const v = Number.parseInt(e.target.value.replace(/[^0-9a-fA-F]/g, ""), 16);
                        updateRow(idx, { mask: Number.isFinite(v) ? v : 0 });
                      }}
                      className="w-24 bg-transparent uppercase text-slate-900 outline-none dark:text-slate-100"
                    />
                  </div>
                </td>
                <td className="p-1.5 text-slate-700 dark:text-slate-200">{describeFilter(f)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}
