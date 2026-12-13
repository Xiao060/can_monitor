import { useCallback, useEffect, useRef, useState } from "react";
import {
  DockviewReact,
  type DockviewApi,
  type DockviewReadyEvent,
  type IDockviewPanelProps,
} from "dockview";
import {
  Activity,
  AlertTriangle,
  BarChart3,
  Circle,
  Cpu,
  Database,
  Disc,
  Filter,
  Keyboard,
  LayoutGrid,
  LineChart,
  Moon,
  Network,
  Play,
  RotateCcw,
  Send,
  Square,
  Stethoscope,
  Sun,
  Trash2,
  Truck,
  X,
} from "lucide-react";
import { WorkbenchProvider, useWorkbench } from "./context/WorkbenchContext";
import { CanOpenPanel } from "./panels/CanOpenPanel";
import { DbcPanel } from "./panels/DbcPanel";
import { DevicePanel } from "./panels/DevicePanel";
import { HwFilterPanel } from "./panels/HwFilterPanel";
import { J1939Panel } from "./panels/J1939Panel";
import { PlotPanel } from "./panels/PlotPanel";
import { ReplayPanel } from "./panels/ReplayPanel";
import { StatsPanel } from "./panels/StatsPanel";
import { TracePanel } from "./panels/TracePanel";
import { TxPanel } from "./panels/TxPanel";
import { UdsPanel } from "./panels/UdsPanel";

const LAYOUT_STORAGE_KEY = "zqwl-dockview-layout-v4";

type PanelId =
  | "device"
  | "trace"
  | "tx"
  | "stats"
  | "hwFilter"
  | "dbc"
  | "plot"
  | "replay"
  | "uds"
  | "canopen"
  | "j1939";

const PANEL_TITLES: Record<PanelId, string> = {
  device: "设备与通道管理",
  trace: "CAN / CAN-FD 实时监控",
  plot: "实时曲线",
  dbc: "DBC 数据库",
  replay: "录制与回放",
  uds: "UDS 诊断",
  canopen: "CANopen",
  j1939: "SAE J1939",
  stats: "统计与总线负载",
  hwFilter: "硬件滤波器 (14组)",
  tx: "报文发送中心",
};

const panelComponents: Record<string, React.FC<IDockviewPanelProps>> = {
  device: () => <DevicePanel />,
  trace: () => <TracePanel />,
  plot: () => <PlotPanel />,
  dbc: () => <DbcPanel />,
  replay: () => <ReplayPanel />,
  uds: () => <UdsPanel />,
  canopen: () => <CanOpenPanel />,
  j1939: () => <J1939Panel />,
  tx: () => <TxPanel />,
  stats: () => <StatsPanel />,
  hwFilter: () => <HwFilterPanel />,
};

function applyDefaultLayout(api: DockviewApi) {
  api.clear();
  api.addPanel({
    id: "device",
    component: "device",
    title: PANEL_TITLES.device,
  });
  api.addPanel({
    id: "trace",
    component: "trace",
    title: PANEL_TITLES.trace,
    position: { referencePanel: "device", direction: "right" },
  });
  api.addPanel({
    id: "plot",
    component: "plot",
    title: PANEL_TITLES.plot,
    position: { referencePanel: "trace", direction: "within" },
  });
  api.addPanel({
    id: "dbc",
    component: "dbc",
    title: PANEL_TITLES.dbc,
    position: { referencePanel: "trace", direction: "within" },
  });
  api.addPanel({
    id: "replay",
    component: "replay",
    title: PANEL_TITLES.replay,
    position: { referencePanel: "trace", direction: "within" },
  });
  api.addPanel({
    id: "uds",
    component: "uds",
    title: PANEL_TITLES.uds,
    position: { referencePanel: "trace", direction: "within" },
  });
  api.addPanel({
    id: "canopen",
    component: "canopen",
    title: PANEL_TITLES.canopen,
    position: { referencePanel: "trace", direction: "within" },
  });
  api.addPanel({
    id: "j1939",
    component: "j1939",
    title: PANEL_TITLES.j1939,
    position: { referencePanel: "trace", direction: "within" },
  });
  api.addPanel({
    id: "stats",
    component: "stats",
    title: PANEL_TITLES.stats,
    position: { referencePanel: "trace", direction: "within" },
  });
  api.addPanel({
    id: "hwFilter",
    component: "hwFilter",
    title: PANEL_TITLES.hwFilter,
    position: { referencePanel: "trace", direction: "within" },
  });
  api.addPanel({
    id: "tx",
    component: "tx",
    title: PANEL_TITLES.tx,
    position: { referencePanel: "trace", direction: "below" },
  });
  const tracePanel = api.getPanel("trace");
  if (tracePanel) tracePanel.api.setActive();
  const devPanel = api.getPanel("device");
  if (devPanel) devPanel.group.api.setSize({ width: 320 });
  const txPanel = api.getPanel("tx");
  if (txPanel) txPanel.group.api.setSize({ height: 245 });
}

function WorkbenchShell() {
  const {
    status,
    theme,
    toggleTheme,
    busy,
    errorMsg,
    setErrorMsg,
    startChannels,
    stopChannels,
    clearTrace,
    setPaused,
    recorder,
    startRecording,
    stopRecording,
  } = useWorkbench();

  const [showHelp, setShowHelp] = useState(false);
  const dockApiRef = useRef<DockviewApi | null>(null);

  const ensurePanel = useCallback((id: PanelId, title?: string) => {
    const api = dockApiRef.current;
    if (!api) return;
    const existing = api.getPanel(id);
    if (existing) {
      existing.api.setActive();
    } else {
      api.addPanel({ id, component: id, title: title ?? PANEL_TITLES[id] });
    }
  }, []);

  useEffect(() => {
    const onFocus = (ev: Event) => {
      const id = (ev as CustomEvent<string>).detail as PanelId;
      if (id && id in PANEL_TITLES) {
        ensurePanel(id);
      }
    };
    window.addEventListener("zqwl:focus-panel", onFocus);
    return () => window.removeEventListener("zqwl:focus-panel", onFocus);
  }, [ensurePanel]);

  const onReady = useCallback((event: DockviewReadyEvent) => {
    dockApiRef.current = event.api;
    const saved = localStorage.getItem(LAYOUT_STORAGE_KEY);
    if (saved) {
      try {
        event.api.fromJSON(JSON.parse(saved));
      } catch {
        applyDefaultLayout(event.api);
      }
    } else {
      applyDefaultLayout(event.api);
    }
    event.api.onDidLayoutChange(() => {
      try {
        localStorage.setItem(LAYOUT_STORAGE_KEY, JSON.stringify(event.api.toJSON()));
      } catch {
        // Ignore quota errors
      }
    });
  }, []);

  const resetLayout = () => {
    const api = dockApiRef.current;
    if (!api) return;
    localStorage.removeItem(LAYOUT_STORAGE_KEY);
    applyDefaultLayout(api);
  };

  const connected = status?.connected ?? false;
  const running = status?.running ?? false;

  // ZCANPRO-aligned global keyboard shortcuts
  useEffect(() => {
    const isEditable = (el: EventTarget | null) => {
      if (!(el instanceof HTMLElement)) return false;
      const tag = el.tagName;
      return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || el.isContentEditable;
    };
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape" && showHelp) {
        setShowHelp(false);
        return;
      }
      if (ev.key === "F5") {
        ev.preventDefault();
        if (running) stopChannels();
        else if (connected) startChannels();
        return;
      }
      if (ev.ctrlKey && !ev.altKey) {
        const k = ev.key.toLowerCase();
        if (k === "l") {
          ev.preventDefault();
          clearTrace();
          return;
        }
        if (k === "r") {
          ev.preventDefault();
          if (recorder?.active) stopRecording();
          else startRecording(null, "asc");
          return;
        }
        const map: Record<string, PanelId> = {
          "1": "trace",
          "2": "plot",
          "3": "dbc",
          "4": "replay",
          "5": "uds",
          "6": "canopen",
          "7": "j1939",
          "8": "stats",
        };
        if (map[k]) {
          ev.preventDefault();
          ensurePanel(map[k]);
          return;
        }
      }
      if (ev.code === "Space" && !isEditable(ev.target)) {
        ev.preventDefault();
        setPaused((p) => !p);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    clearTrace,
    connected,
    ensurePanel,
    recorder?.active,
    running,
    setPaused,
    showHelp,
    startChannels,
    startRecording,
    stopChannels,
    stopRecording,
  ]);

  return (
    <div className="flex h-screen w-screen flex-col bg-slate-100 text-slate-900 dark:bg-[#141923] dark:text-slate-100">
      {/* ZCANPRO-style Top Toolbar */}
      <header className="flex h-10 shrink-0 items-center gap-2 border-b border-slate-300 bg-white px-3 text-xs dark:border-slate-700 dark:bg-[#1b2230]">
        <div className="flex items-center gap-2 pr-2 font-bold tracking-tight text-slate-900 dark:text-white">
          <span className="inline-flex h-5 w-5 items-center justify-center rounded bg-sky-600 text-[10px] text-white">
            FD
          </span>
          <span>ZQWL CAN-FD Pro</span>
          <span className="rounded bg-indigo-600/20 px-1.5 py-0.5 text-[10px] font-semibold text-indigo-800 dark:bg-indigo-500/25 dark:text-indigo-200">
            v1.0
          </span>
        </div>

        <div className="h-4 w-px bg-slate-300 dark:bg-slate-700" />

        {/* Channel Run/Stop */}
        {!running ? (
          <button
            type="button"
            disabled={!connected || busy}
            onClick={() => startChannels()}
            className="inline-flex items-center gap-1 rounded bg-emerald-600 px-2.5 py-1 font-medium text-white hover:bg-emerald-500 disabled:opacity-40"
          >
            <Play className="h-3 w-3 fill-current" />
            启动通道
          </button>
        ) : (
          <button
            type="button"
            disabled={busy}
            onClick={() => stopChannels()}
            className="inline-flex items-center gap-1 rounded bg-amber-600 px-2.5 py-1 font-medium text-white hover:bg-amber-500 disabled:opacity-40"
          >
            <Square className="h-3 w-3 fill-current" />
            停止通道
          </button>
        )}

        <button
          type="button"
          onClick={() => clearTrace()}
          className="inline-flex items-center gap-1 rounded border border-slate-300 px-2 py-1 text-slate-800 hover:bg-slate-100 dark:border-slate-600 dark:text-slate-100 dark:hover:bg-slate-700"
        >
          <Trash2 className="h-3 w-3" />
          清空
        </button>

        <button
          type="button"
          onClick={() => {
            if (recorder?.active) {
              stopRecording();
            } else {
              startRecording(null, "asc");
            }
          }}
          className={`inline-flex items-center gap-1 rounded px-2 py-1 font-medium ${
            recorder?.active
              ? "bg-rose-600 text-white hover:bg-rose-500"
              : "border border-slate-300 text-slate-800 hover:bg-slate-100 dark:border-slate-600 dark:text-slate-100 dark:hover:bg-slate-700"
          }`}
          title={
            recorder?.active
              ? `正在录制 (${recorder.framesWritten} 帧) — 点击停止`
              : "一键开始流式录制 (.asc)"
          }
        >
          <Circle
            className={`h-2.5 w-2.5 ${
              recorder?.active ? "animate-pulse fill-white text-white" : "fill-rose-500 text-rose-500"
            }`}
          />
          {recorder?.active ? `REC ${recorder.framesWritten}` : "录制"}
        </button>

        <div className="h-4 w-px bg-slate-300 dark:bg-slate-700" />

        {/* View Shortcuts */}
        <div className="flex items-center gap-0.5">
          <span className="mr-0.5 flex items-center gap-1 text-[11px] text-slate-600 dark:text-slate-300">
            <LayoutGrid className="h-3 w-3" />
            视图:
          </span>
          <button
            type="button"
            onClick={() => ensurePanel("device")}
            className="inline-flex items-center gap-1 rounded px-1.5 py-1 text-slate-800 hover:bg-slate-100 dark:text-slate-100 dark:hover:bg-slate-700"
          >
            <Cpu className="h-3 w-3 text-sky-500 dark:text-sky-400" />
            设备
          </button>
          <button
            type="button"
            onClick={() => ensurePanel("trace")}
            className="inline-flex items-center gap-1 rounded px-1.5 py-1 text-slate-800 hover:bg-slate-100 dark:text-slate-100 dark:hover:bg-slate-700"
          >
            <Activity className="h-3 w-3 text-emerald-500 dark:text-emerald-400" />
            监控
          </button>
          <button
            type="button"
            onClick={() => ensurePanel("plot")}
            className="inline-flex items-center gap-1 rounded px-1.5 py-1 text-slate-800 hover:bg-slate-100 dark:text-slate-100 dark:hover:bg-slate-700"
          >
            <LineChart className="h-3 w-3 text-pink-500 dark:text-pink-400" />
            曲线
          </button>
          <button
            type="button"
            onClick={() => ensurePanel("dbc")}
            className="inline-flex items-center gap-1 rounded px-1.5 py-1 text-slate-800 hover:bg-slate-100 dark:text-slate-100 dark:hover:bg-slate-700"
          >
            <Database className="h-3 w-3 text-teal-600 dark:text-teal-400" />
            DBC
          </button>
          <button
            type="button"
            onClick={() => ensurePanel("replay")}
            className="inline-flex items-center gap-1 rounded px-1.5 py-1 text-slate-800 hover:bg-slate-100 dark:text-slate-100 dark:hover:bg-slate-700"
          >
            <Disc className="h-3 w-3 text-rose-500 dark:text-rose-400" />
            录放
          </button>
          <button
            type="button"
            onClick={() => ensurePanel("tx")}
            className="inline-flex items-center gap-1 rounded px-1.5 py-1 text-slate-800 hover:bg-slate-100 dark:text-slate-100 dark:hover:bg-slate-700"
          >
            <Send className="h-3 w-3 text-amber-500 dark:text-amber-400" />
            发送
          </button>
          <button
            type="button"
            onClick={() => ensurePanel("stats")}
            className="inline-flex items-center gap-1 rounded px-1.5 py-1 text-slate-800 hover:bg-slate-100 dark:text-slate-100 dark:hover:bg-slate-700"
          >
            <BarChart3 className="h-3 w-3 text-violet-500 dark:text-violet-400" />
            统计
          </button>
          <button
            type="button"
            onClick={() => ensurePanel("hwFilter")}
            className="inline-flex items-center gap-1 rounded px-1.5 py-1 text-slate-800 hover:bg-slate-100 dark:text-slate-100 dark:hover:bg-slate-700"
          >
            <Filter className="h-3 w-3 text-cyan-600 dark:text-cyan-400" />
            滤波
          </button>
          <div className="mx-0.5 h-3.5 w-px bg-slate-300 dark:bg-slate-700" />
          <button
            type="button"
            onClick={() => ensurePanel("uds")}
            className="inline-flex items-center gap-1 rounded px-1.5 py-1 text-slate-800 hover:bg-slate-100 dark:text-slate-100 dark:hover:bg-slate-700"
          >
            <Stethoscope className="h-3 w-3 text-sky-600 dark:text-sky-400" />
            UDS
          </button>
          <button
            type="button"
            onClick={() => ensurePanel("canopen")}
            className="inline-flex items-center gap-1 rounded px-1.5 py-1 text-slate-800 hover:bg-slate-100 dark:text-slate-100 dark:hover:bg-slate-700"
          >
            <Network className="h-3 w-3 text-emerald-600 dark:text-emerald-400" />
            CANopen
          </button>
          <button
            type="button"
            onClick={() => ensurePanel("j1939")}
            className="inline-flex items-center gap-1 rounded px-1.5 py-1 text-slate-800 hover:bg-slate-100 dark:text-slate-100 dark:hover:bg-slate-700"
          >
            <Truck className="h-3 w-3 text-amber-600 dark:text-amber-400" />
            J1939
          </button>
        </div>

        <div className="ml-auto flex items-center gap-1.5">
          <button
            type="button"
            onClick={() => setShowHelp((v) => !v)}
            className="inline-flex items-center gap-1 rounded border border-slate-300 px-2 py-1 text-[11px] text-slate-800 hover:bg-slate-100 dark:border-slate-600 dark:text-slate-100 dark:hover:bg-slate-700"
            title="查看快捷键说明"
          >
            <Keyboard className="h-3 w-3" />
          </button>
          <button
            type="button"
            onClick={resetLayout}
            className="inline-flex items-center gap-1 rounded border border-slate-300 px-2 py-1 text-[11px] text-slate-800 hover:bg-slate-100 dark:border-slate-600 dark:text-slate-100 dark:hover:bg-slate-700"
            title="恢复默认三栏布局"
          >
            <RotateCcw className="h-3 w-3" />
            重置布局
          </button>
          <button
            type="button"
            onClick={toggleTheme}
            className="inline-flex items-center gap-1 rounded border border-slate-300 px-2 py-1 text-[11px] text-slate-800 hover:bg-slate-100 dark:border-slate-600 dark:text-slate-100 dark:hover:bg-slate-700"
            title="切换明/暗主题"
          >
            {theme === "dark" ? (
              <>
                <Sun className="h-3.5 w-3.5 text-amber-300" />
                浅色
              </>
            ) : (
              <>
                <Moon className="h-3.5 w-3.5 text-slate-700" />
                深色
              </>
            )}
          </button>
        </div>
      </header>

      {/* Error / Disconnect Banner */}
      {errorMsg && (
        <div className="flex shrink-0 items-center justify-between bg-rose-600/95 px-3 py-1.5 text-xs text-white">
          <span className="flex items-center gap-1.5">
            <AlertTriangle className="h-3.5 w-3.5" />
            {errorMsg}
          </span>
          <button
            type="button"
            onClick={() => setErrorMsg(null)}
            className="rounded p-0.5 hover:bg-white/20"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      {/* Dockable Multi-Pane Workspace */}
      <main className="min-h-0 flex-1">
        <DockviewReact
          className={theme === "dark" ? "dockview-theme-dark" : "dockview-theme-light"}
          components={panelComponents}
          onReady={onReady}
        />
      </main>

      {/* Shortcuts Modal */}
      {showHelp && (
        <div
          onClick={() => setShowHelp(false)}
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4"
        >
          <div
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-md rounded-lg border border-slate-300 bg-white p-4 text-xs shadow-xl dark:border-slate-600 dark:bg-[#1b2230]"
          >
            <div className="mb-3 flex items-center justify-between font-bold text-slate-900 dark:text-white">
              <span className="flex items-center gap-1.5">
                <Keyboard className="h-4 w-4 text-sky-500" />
                快捷键速查（对齐 ZCANPRO 习惯）
              </span>
              <button
                type="button"
                onClick={() => setShowHelp(false)}
                className="rounded p-0.5 hover:bg-slate-200 dark:hover:bg-slate-700"
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <div className="space-y-1.5 font-mono-code">
              {[
                ["F5", "启动 / 停止 CAN 通道"],
                ["Space", "暂停 / 恢复监控滚屏（非输入框状态）"],
                ["Ctrl + L", "清空当前帧缓存"],
                ["Ctrl + R", "开始 / 停止流式录制 (.asc)"],
                ["Ctrl + 1 ~ 8", "快速切换：监控 / 曲线 / DBC / 录放 / UDS / CANopen / J1939 / 统计"],
                ["Enter / Shift+Enter", "高亮搜索栏内跳转下一条 / 上一条匹配帧"],
              ].map(([k, desc]) => (
                <div
                  key={k}
                  className="flex items-center justify-between border-b border-slate-200 py-1 last:border-b-0 dark:border-slate-700"
                >
                  <kbd className="rounded border border-slate-300 bg-slate-100 px-1.5 py-0.5 text-[11px] font-semibold dark:border-slate-600 dark:bg-[#141923]">
                    {k}
                  </kbd>
                  <span className="font-sans text-slate-700 dark:text-slate-200">{desc}</span>
                </div>
              ))}
            </div>
          </div>
        </div>
      )}

      {/* Bottom Live Bus Status Bar */}
      <footer className="flex h-7 shrink-0 items-center gap-3 border-t border-slate-300 bg-white px-3 font-mono-code text-[11px] text-slate-700 dark:border-slate-700 dark:bg-[#1b2230] dark:text-slate-200">
        <span className="flex items-center gap-1.5 font-medium">
          <span
            className={`inline-block h-2 w-2 rounded-full ${
              running
                ? "bg-emerald-500 shadow-[0_0_6px_#10b981]"
                : connected
                  ? "bg-sky-500"
                  : "bg-slate-400"
            }`}
          />
          {running
            ? `运行中 · ${status?.deviceInfo?.model ?? ""}`
            : connected
              ? `已连接 · ${status?.portName ?? ""}`
              : "未连接"}
        </span>

        {status?.channels.map((c) => (
          <span
            key={c.channel}
            className="flex items-center gap-1.5 rounded border border-slate-200 bg-slate-100 px-2 py-0.5 dark:border-slate-700 dark:bg-[#141923]"
          >
            <span
              className={
                c.channel === 0
                  ? "font-semibold text-sky-700 dark:text-sky-300"
                  : "font-semibold text-emerald-700 dark:text-emerald-300"
              }
            >
              CAN{c.channel}
            </span>
            <span className={c.enabled ? "font-medium text-emerald-700 dark:text-emerald-300" : "text-slate-500 dark:text-slate-400"}>
              {c.enabled ? `${c.arbKbps}k/${c.dataKbps}k` : "OFF"}
            </span>
            {c.enabled && (
              <>
                <span className="text-slate-400 dark:text-slate-500">|</span>
                <span>
                  TX:{c.txFps} RX:{c.rxFps} fps
                </span>
                <span className="text-slate-400 dark:text-slate-500">|</span>
                <span>负载:{c.busLoadPct.toFixed(1)}%</span>
                <span className="text-slate-400 dark:text-slate-500">|</span>
                <span
                  className={
                    c.busState === "Normal"
                      ? "text-emerald-700 dark:text-emerald-300"
                      : c.busState === "BusOff"
                        ? "font-bold text-rose-600 dark:text-rose-400"
                        : "text-amber-700 dark:text-amber-300"
                  }
                >
                  {c.busState} (E:{c.tec}/{c.rec})
                </span>
              </>
            )}
          </span>
        ))}

        <div className="ml-auto flex items-center gap-3 text-slate-700 dark:text-slate-200">
          <span>
            总帧: {(status?.totalStored ?? 0).toLocaleString()} (TX:{" "}
            {(status?.totalTx ?? 0).toLocaleString()} / RX:{" "}
            {(status?.totalRx ?? 0).toLocaleString()})
          </span>
          <span>心跳: {status?.heartbeatCount ?? 0}</span>
          {(status?.droppedBytes ?? 0) > 0 && (
            <span className="font-semibold text-amber-600 dark:text-amber-300">
              失步: {status?.droppedBytes}B
            </span>
          )}
        </div>
      </footer>
    </div>
  );
}

export default function App() {
  return (
    <WorkbenchProvider>
      <WorkbenchShell />
    </WorkbenchProvider>
  );
}
