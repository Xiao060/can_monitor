import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { WebviewWindow } from "@tauri-apps/api/webviewWindow";
import {
  DockviewReact,
  type DockviewApi,
  type DockviewReadyEvent,
  type IDockviewPanelHeaderProps,
  type IDockviewPanelProps,
} from "dockview";
import {
  Activity,
  AlertTriangle,
  ArrowDownLeft,
  BarChart3,
  Cpu,
  Copy,
  Database,
  ExternalLink,
  Filter,
  Keyboard,
  LayoutGrid,
  LineChart,
  Minus,
  Monitor,
  Moon,
  Network,
  Pin,
  PinOff,
  Play,
  Plus,
  RotateCcw,
  Send,
  Square,
  Stethoscope,
  Sun,
  Trash2,
  Truck,
  X,
} from "lucide-react";
import { canApi, isTauriRuntime } from "./api/canApi";
import type { LocalApiInfo } from "./types/can";
import {
  MENU_BAR_PRESETS,
  WorkbenchProvider,
  useWorkbench,
  type MenuBarSize,
} from "./context/WorkbenchContext";
import { CanOpenPanel } from "./panels/CanOpenPanel";
import { DbcPanel } from "./panels/DbcPanel";
import { DevicePanel } from "./panels/DevicePanel";
import { HwFilterPanel } from "./panels/HwFilterPanel";
import { J1939Panel } from "./panels/J1939Panel";
import { PlotPanel } from "./panels/PlotPanel";
import { StatsPanel } from "./panels/StatsPanel";
import { TracePanel } from "./panels/TracePanel";
import { TxPanel } from "./panels/TxPanel";
import { UdsPanel } from "./panels/UdsPanel";
import {
  PANEL_META,
  getDetachedPanelIdFromUrl,
  isValidPanelId,
  listDetachedPanelIds,
  notifyDetachedClosed,
  openPanelWindow,
  panelWindowLabel,
  redockCurrentPanel,
  type PanelId,
} from "./utils/panelWindows";

const LAYOUT_STORAGE_KEY = "can-monitor-dockview-layout-v6";
const DEVICE_PANE_VISIBLE_KEY = "can-monitor-device-pane-visible-v1";
const DEVICE_PANE_WIDTH_KEY = "can-monitor-device-pane-width-v1";
const DEVICE_PANE_MIN_WIDTH = 260;
const DEVICE_PANE_DEFAULT_WIDTH = 330;

const panelComponents: Record<string, React.FC<IDockviewPanelProps>> = {
  trace: () => <TracePanel />,
  plot: () => <PlotPanel />,
  dbc: () => <DbcPanel />,
  uds: () => <UdsPanel />,
  canopen: () => <CanOpenPanel />,
  j1939: () => <J1939Panel />,
  tx: () => <TxPanel />,
  stats: () => <StatsPanel />,
  hwFilter: () => <HwFilterPanel />,
};

const panelBodyRenderers: Record<PanelId, React.FC> = {
  device: DevicePanel,
  trace: TracePanel,
  plot: PlotPanel,
  dbc: DbcPanel,
  uds: UdsPanel,
  canopen: CanOpenPanel,
  j1939: J1939Panel,
  tx: TxPanel,
  stats: StatsPanel,
  hwFilter: HwFilterPanel,
};

/** Custom dockview tab header with 1-click "Pop out to independent window" action */
function DockPanelTab({ api }: IDockviewPanelHeaderProps) {
  const [title, setTitle] = useState(api.title ?? api.id);

  useEffect(() => {
    const d = api.onDidTitleChange((e) => setTitle(e.title));
    return () => d.dispose();
  }, [api]);

  return (
    <div className="flex h-full items-center gap-1.5 px-2 select-none">
      <span className="truncate">{title}</span>
      <button
        type="button"
        onMouseDown={(e) => e.stopPropagation()}
        onClick={(e) => {
          e.stopPropagation();
          window.dispatchEvent(new CustomEvent("can-monitor:popout-panel", { detail: api.id }));
        }}
        className="rounded p-0.5 text-slate-400 opacity-75 transition hover:bg-sky-500/25 hover:text-sky-400 hover:opacity-100"
        title="弹出为独立窗口（支持拖拽到多屏）"
      >
        <ExternalLink className="h-3 w-3" />
      </button>
      <button
        type="button"
        onMouseDown={(e) => e.stopPropagation()}
        onClick={(e) => {
          e.stopPropagation();
          api.close();
        }}
        className="rounded p-0.5 text-slate-400 opacity-75 transition hover:bg-rose-500/25 hover:text-rose-400 hover:opacity-100"
        title="关闭此视图"
      >
        <X className="h-3 w-3" />
      </button>
    </div>
  );
}

function applyDefaultLayout(api: DockviewApi, scale = 1.0) {
  api.clear();
  api.addPanel({
    id: "trace",
    component: "trace",
    title: PANEL_META.trace.title,
  });
  api.addPanel({
    id: "plot",
    component: "plot",
    title: PANEL_META.plot.title,
    position: { referencePanel: "trace", direction: "within" },
  });
  api.addPanel({
    id: "dbc",
    component: "dbc",
    title: PANEL_META.dbc.title,
    position: { referencePanel: "trace", direction: "within" },
  });
  api.addPanel({
    id: "uds",
    component: "uds",
    title: PANEL_META.uds.title,
    position: { referencePanel: "trace", direction: "within" },
  });
  api.addPanel({
    id: "canopen",
    component: "canopen",
    title: PANEL_META.canopen.title,
    position: { referencePanel: "trace", direction: "within" },
  });
  api.addPanel({
    id: "j1939",
    component: "j1939",
    title: PANEL_META.j1939.title,
    position: { referencePanel: "trace", direction: "within" },
  });
  api.addPanel({
    id: "stats",
    component: "stats",
    title: PANEL_META.stats.title,
    position: { referencePanel: "trace", direction: "within" },
  });
  api.addPanel({
    id: "hwFilter",
    component: "hwFilter",
    title: PANEL_META.hwFilter.title,
    position: { referencePanel: "trace", direction: "within" },
  });
  api.addPanel({
    id: "tx",
    component: "tx",
    title: PANEL_META.tx.title,
    position: { referencePanel: "trace", direction: "below" },
  });
  const tracePanel = api.getPanel("trace");
  if (tracePanel) tracePanel.api.setActive();
  const txPanel = api.getPanel("tx");
  if (txPanel) txPanel.group.api.setSize({ height: Math.round(255 * scale) });
}

function WorkbenchShell() {
  const {
    status,
    theme,
    toggleTheme,
    fontScale,
    setFontScale,
    menuBarSize,
    setMenuBarSize,
    resetDisplayPrefs,
    busy,
    errorMsg,
    setErrorMsg,
    startChannels,
    stopChannels,
    clearTrace,
    setPaused,
  } = useWorkbench();

  const [showHelp, setShowHelp] = useState(false);
  const [showDisplay, setShowDisplay] = useState(false);
  const [showApiModal, setShowApiModal] = useState(false);
  const [localApiInfo, setLocalApiInfo] = useState<LocalApiInfo | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [detachedPanels, setDetachedPanels] = useState<Set<PanelId>>(() => new Set());
  const [showDevicePane, setShowDevicePane] = useState<boolean>(() => {
    const saved = localStorage.getItem(DEVICE_PANE_VISIBLE_KEY);
    return saved === null ? true : saved === "1";
  });
  const [devicePaneWidth, setDevicePaneWidth] = useState<number>(() => {
    const saved = Number(localStorage.getItem(DEVICE_PANE_WIDTH_KEY));
    if (Number.isFinite(saved) && saved >= DEVICE_PANE_MIN_WIDTH && saved <= 640) {
      return Math.round(saved);
    }
    return DEVICE_PANE_DEFAULT_WIDTH;
  });
  const dockApiRef = useRef<DockviewApi | null>(null);

  useEffect(() => {
    try {
      localStorage.setItem(DEVICE_PANE_VISIBLE_KEY, showDevicePane ? "1" : "0");
    } catch {
      // Ignore storage errors
    }
  }, [showDevicePane]);

  useEffect(() => {
    try {
      localStorage.setItem(DEVICE_PANE_WIDTH_KEY, String(devicePaneWidth));
    } catch {
      // Ignore storage errors
    }
  }, [devicePaneWidth]);

  const startResizeDevicePane = useCallback(
    (e: React.MouseEvent<HTMLDivElement>) => {
      e.preventDefault();
      const startX = e.clientX;
      const startWidth = devicePaneWidth;
      const maxWidth = Math.max(360, Math.min(640, Math.floor(window.innerWidth * 0.5)));
      const prevCursor = document.body.style.cursor;
      const prevUserSelect = document.body.style.userSelect;
      document.body.style.cursor = "col-resize";
      document.body.style.userSelect = "none";

      const onMove = (ev: MouseEvent) => {
        const next = Math.round(
          Math.min(maxWidth, Math.max(DEVICE_PANE_MIN_WIDTH, startWidth + (ev.clientX - startX)))
        );
        setDevicePaneWidth(next);
      };
      const onUp = () => {
        document.body.style.cursor = prevCursor;
        document.body.style.userSelect = prevUserSelect;
        window.removeEventListener("mousemove", onMove);
        window.removeEventListener("mouseup", onUp);
      };
      window.addEventListener("mousemove", onMove);
      window.addEventListener("mouseup", onUp);
    },
    [devicePaneWidth]
  );

  useEffect(() => {
    if (!isTauriRuntime()) return;
    canApi
      .getLocalApiInfo()
      .then((info) => setLocalApiInfo(info))
      .catch(() => {});
  }, []);

  const copyText = (key: string, text: string) => {
    navigator.clipboard?.writeText(text).then(() => {
      setCopiedKey(key);
      window.setTimeout(() => setCopiedKey((prev) => (prev === key ? null : prev)), 1500);
    }).catch(() => {});
  };

  const ensureDockedPanel = useCallback((id: PanelId, title?: string) => {
    if (id === "device") {
      setShowDevicePane(true);
      return;
    }
    const api = dockApiRef.current;
    if (!api) return;
    const existing = api.getPanel(id);
    if (existing) {
      existing.api.setActive();
    } else {
      api.addPanel({ id, component: id, title: title ?? PANEL_META[id].title });
    }
  }, []);

  const popoutPanel = useCallback(
    async (id: PanelId) => {
      if (id === "device") {
        setShowDevicePane(true);
        return;
      }
      try {
        await openPanelWindow(id);
        setDetachedPanels((prev) => {
          const next = new Set(prev);
          next.add(id);
          return next;
        });
        const existing = dockApiRef.current?.getPanel(id);
        if (existing) {
          existing.api.close();
        }
      } catch (e) {
        setErrorMsg(String(e));
      }
    },
    [setErrorMsg]
  );

  const ensurePanel = useCallback(
    (id: PanelId, title?: string) => {
      if (id === "device") {
        setShowDevicePane(true);
        return;
      }
      if (detachedPanels.has(id)) {
        openPanelWindow(id).catch((e) => setErrorMsg(String(e)));
        return;
      }
      ensureDockedPanel(id, title);
    },
    [detachedPanels, ensureDockedPanel, setErrorMsg]
  );

  const redockAllPanels = useCallback(async () => {
    const ids = Array.from(detachedPanels);
    for (const id of ids) {
      if (isTauriRuntime()) {
        const w = await WebviewWindow.getByLabel(panelWindowLabel(id)).catch(() => null);
        if (w) await w.close().catch(() => {});
      }
      ensureDockedPanel(id);
    }
    setDetachedPanels(new Set());
  }, [detachedPanels, ensureDockedPanel]);

  // Sync popped-out panels state + listen to popout / redock / cross-window focus events
  useEffect(() => {
    listDetachedPanelIds().then((ids) => setDetachedPanels(new Set(ids)));

    const onLocalFocus = (ev: Event) => {
      const id = (ev as CustomEvent<string>).detail;
      if (isValidPanelId(id)) ensurePanel(id);
    };
    const onLocalPopout = (ev: Event) => {
      const id = (ev as CustomEvent<string>).detail;
      if (isValidPanelId(id)) popoutPanel(id);
    };
    window.addEventListener("can-monitor:focus-panel", onLocalFocus);
    window.addEventListener("can-monitor:popout-panel", onLocalPopout);

    let unDetached: (() => void) | null = null;
    let unRedock: (() => void) | null = null;
    let unFocus: (() => void) | null = null;

    if (isTauriRuntime()) {
      listen<{ panelId: string; detached: boolean }>("can-monitor:detached-changed", (ev) => {
        const { panelId, detached } = ev.payload;
        if (!isValidPanelId(panelId)) return;
        setDetachedPanels((prev) => {
          const next = new Set(prev);
          if (detached) next.add(panelId);
          else next.delete(panelId);
          return next;
        });
      }).then((fn) => {
        unDetached = fn;
      });

      listen<{ panelId: string }>("can-monitor:redock-panel", (ev) => {
        const id = ev.payload?.panelId;
        if (!isValidPanelId(id)) return;
        setDetachedPanels((prev) => {
          const next = new Set(prev);
          next.delete(id);
          return next;
        });
        ensureDockedPanel(id);
      }).then((fn) => {
        unRedock = fn;
      });

      listen<{ panelId: string }>("can-monitor:focus-panel", (ev) => {
        const id = ev.payload?.panelId;
        if (isValidPanelId(id)) ensureDockedPanel(id);
      }).then((fn) => {
        unFocus = fn;
      });
    }

    return () => {
      window.removeEventListener("can-monitor:focus-panel", onLocalFocus);
      window.removeEventListener("can-monitor:popout-panel", onLocalPopout);
      unDetached?.();
      unRedock?.();
      unFocus?.();
    };
  }, [ensureDockedPanel, ensurePanel, popoutPanel]);

  const onReady = useCallback((event: DockviewReadyEvent) => {
    dockApiRef.current = event.api;
    const saved = localStorage.getItem(LAYOUT_STORAGE_KEY);
    if (saved) {
      try {
        event.api.fromJSON(JSON.parse(saved));
        const legacyDev = event.api.getPanel("device");
        if (legacyDev) legacyDev.api.close();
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
    localStorage.removeItem(DEVICE_PANE_VISIBLE_KEY);
    localStorage.removeItem(DEVICE_PANE_WIDTH_KEY);
    setShowDevicePane(true);
    setDevicePaneWidth(Math.round(DEVICE_PANE_DEFAULT_WIDTH * fontScale));
    applyDefaultLayout(api, fontScale);
  };

  const stepFontScale = useCallback(
    (delta: number) => {
      setFontScale((prev) => Math.round(Math.min(1.8, Math.max(0.8, prev + delta)) * 100) / 100);
    },
    [setFontScale]
  );

  const connected = status?.connected ?? false;
  const running = status?.running ?? false;

  // ZCANPRO-aligned global keyboard shortcuts + HiDPI zoom shortcuts
  useEffect(() => {
    const isEditable = (el: EventTarget | null) => {
      if (!(el instanceof HTMLElement)) return false;
      const tag = el.tagName;
      return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || el.isContentEditable;
    };
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        if (showHelp) setShowHelp(false);
        if (showDisplay) setShowDisplay(false);
        if (showApiModal) setShowApiModal(false);
        return;
      }
      if (ev.key === "F5") {
        ev.preventDefault();
        if (running) stopChannels();
        else if (connected) startChannels();
        return;
      }
      if (ev.ctrlKey && !ev.altKey) {
        if (ev.key === "=" || ev.key === "+") {
          ev.preventDefault();
          stepFontScale(0.1);
          return;
        }
        if (ev.key === "-" || ev.key === "_") {
          ev.preventDefault();
          stepFontScale(-0.1);
          return;
        }
        if (ev.key === "0") {
          ev.preventDefault();
          resetDisplayPrefs();
          return;
        }
        const k = ev.key.toLowerCase();
        if (k === "l") {
          ev.preventDefault();
          clearTrace();
          return;
        }
        const map: Record<string, PanelId> = {
          "1": "trace",
          "2": "plot",
          "3": "dbc",
          "4": "uds",
          "5": "canopen",
          "6": "j1939",
          "7": "stats",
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
    resetDisplayPrefs,
    running,
    setPaused,
    showApiModal,
    showDisplay,
    showHelp,
    startChannels,
    stepFontScale,
    stopChannels,
  ]);

  return (
    <div className="flex h-screen w-screen flex-col bg-slate-100 text-slate-900 dark:bg-[#141923] dark:text-slate-100">
      {/* ZCANPRO-style Top Toolbar (HiDPI adaptive height/font/padding) */}
      <header className="cm-topbar flex flex-wrap shrink-0 items-center gap-x-2 gap-y-1 border-b border-slate-300 bg-white px-3 py-1 dark:border-slate-700 dark:bg-[#1b2230]">
        <div className="flex items-center gap-2 pr-2 font-bold tracking-tight text-slate-900 dark:text-white">
          <span className="inline-flex h-5 w-5 items-center justify-center rounded bg-sky-600 text-[0.6875rem] text-white">
            FD
          </span>
          <span>CAN Monitor</span>
          <span className="rounded bg-indigo-600/20 px-1.5 py-0.5 text-[0.6875rem] font-semibold text-indigo-800 dark:bg-indigo-500/25 dark:text-indigo-200">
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

        <div className="h-4 w-px bg-slate-300 dark:bg-slate-700" />

        {/* View Shortcuts (Left-click: focus; Right-click or Shift+click: pop out to independent window) */}
        <div className="flex flex-wrap items-center gap-0.5">
          <span className="mr-0.5 flex items-center gap-1 text-[0.75rem] text-slate-600 dark:text-slate-300">
            <LayoutGrid className="h-3 w-3" />
            视图:
          </span>
          {(
            [
              { id: "device", label: "设备", Icon: Cpu, cls: "text-sky-500 dark:text-sky-400" },
              { id: "trace", label: "监控", Icon: Activity, cls: "text-emerald-500 dark:text-emerald-400" },
              { id: "plot", label: "曲线", Icon: LineChart, cls: "text-pink-500 dark:text-pink-400" },
              { id: "dbc", label: "DBC", Icon: Database, cls: "text-teal-600 dark:text-teal-400" },
              { id: "tx", label: "发送", Icon: Send, cls: "text-amber-500 dark:text-amber-400" },
              { id: "stats", label: "统计", Icon: BarChart3, cls: "text-violet-500 dark:text-violet-400" },
              { id: "hwFilter", label: "滤波", Icon: Filter, cls: "text-cyan-600 dark:text-cyan-400" },
              { id: "uds", label: "UDS", Icon: Stethoscope, cls: "text-sky-600 dark:text-sky-400", sep: true },
              { id: "canopen", label: "CANopen", Icon: Network, cls: "text-emerald-600 dark:text-emerald-400" },
              { id: "j1939", label: "J1939", Icon: Truck, cls: "text-amber-600 dark:text-amber-400" },
            ] as const
          ).map((item) => {
            const isDevice = item.id === "device";
            const isDetached = !isDevice && detachedPanels.has(item.id);
            const isActiveDevice = isDevice && showDevicePane;
            const Icon = item.Icon;
            return (
              <span key={item.id} className="inline-flex items-center">
                {"sep" in item && item.sep && (
                  <span className="mx-0.5 h-3.5 w-px bg-slate-300 dark:bg-slate-700" />
                )}
                <button
                  type="button"
                  onClick={(e) => {
                    if (isDevice) {
                      setShowDevicePane(true);
                    } else if (e.shiftKey) {
                      popoutPanel(item.id);
                    } else {
                      ensurePanel(item.id);
                    }
                  }}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    if (isDevice) setShowDevicePane(true);
                    else popoutPanel(item.id);
                  }}
                  title={
                    isDevice
                      ? showDevicePane
                        ? `${PANEL_META.device.title}（固定在窗口左侧，点面板右上角 × 可隐藏）`
                        : `${PANEL_META.device.title}（已隐藏 — 点击重新显示在窗口左侧）`
                      : isDetached
                        ? `${PANEL_META[item.id].title}（已在独立窗口中打开 — 点击前置聚焦）`
                        : `${PANEL_META[item.id].title}（左键切换 · 右键或 Shift+点击弹出独立窗口）`
                  }
                  className={`relative inline-flex items-center gap-1 rounded px-1.5 py-1 hover:bg-slate-100 dark:hover:bg-slate-700 ${
                    isDetached || isActiveDevice
                      ? "bg-sky-500/15 font-medium text-sky-800 dark:text-sky-300"
                      : "text-slate-800 dark:text-slate-100"
                  }`}
                >
                  <Icon className={`h-3 w-3 ${item.cls}`} />
                  {item.label}
                  {isDetached && (
                    <span
                      className="inline-block h-1.5 w-1.5 rounded-full bg-sky-500"
                      title="独立窗口运行中"
                    />
                  )}
                </button>
              </span>
            );
          })}

          {detachedPanels.size > 0 && (
            <button
              type="button"
              onClick={redockAllPanels}
              className="ml-1 inline-flex items-center gap-1 rounded border border-sky-500/50 bg-sky-500/15 px-1.5 py-0.5 text-[0.75rem] font-medium text-sky-800 hover:bg-sky-500/25 dark:text-sky-300"
              title="关闭所有外部独立窗口并将面板全部停靠回主窗口"
            >
              <ArrowDownLeft className="h-3 w-3" />
              全部归位 ({detachedPanels.size})
            </button>
          )}
        </div>

        <div className="ml-auto flex items-center gap-1.5">
          <button
            type="button"
            onClick={() => {
              setShowDisplay((v) => !v);
              setShowHelp(false);
            }}
            className={`inline-flex items-center gap-1 rounded border font-mono-code font-medium ${
              showDisplay || fontScale !== 1.0 || menuBarSize !== "normal"
                ? "border-sky-500 bg-sky-500/15 text-sky-700 dark:text-sky-300"
                : "border-slate-300 text-slate-800 hover:bg-slate-100 dark:border-slate-600 dark:text-slate-100 dark:hover:bg-slate-700"
            }`}
            title="高分屏显示设置：调节全局字体缩放与菜单/标签栏大小 (Ctrl +/-/0)"
          >
            <Monitor className="h-3.5 w-3.5" />
            <span>{Math.round(fontScale * 100)}%</span>
          </button>
          <button
            type="button"
            onClick={() => {
              setShowHelp((v) => !v);
              setShowDisplay(false);
            }}
            className="inline-flex items-center gap-1 rounded border border-slate-300 text-slate-800 hover:bg-slate-100 dark:border-slate-600 dark:text-slate-100 dark:hover:bg-slate-700"
            title="查看快捷键说明"
          >
            <Keyboard className="h-3 w-3" />
          </button>
          <button
            type="button"
            onClick={resetLayout}
            className="inline-flex items-center gap-1 rounded border border-slate-300 px-2 py-1 text-[0.75rem] text-slate-800 hover:bg-slate-100 dark:border-slate-600 dark:text-slate-100 dark:hover:bg-slate-700"
            title="恢复默认三栏布局"
          >
            <RotateCcw className="h-3 w-3" />
            重置布局
          </button>
          <button
            type="button"
            onClick={toggleTheme}
            className="inline-flex items-center gap-1 rounded border border-slate-300 px-2 py-1 text-[0.75rem] text-slate-800 hover:bg-slate-100 dark:border-slate-600 dark:text-slate-100 dark:hover:bg-slate-700"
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

      {/* Main Workspace: Fixed Left Device Pane + Right Dockable Workspace */}
      <main className="flex min-h-0 flex-1 overflow-hidden">
        {/* Fixed Left Device & Channel Management Pane (non-movable, hideable via ×) */}
        <aside
          aria-label={PANEL_META.device.title}
          style={{ width: `${devicePaneWidth}px` }}
          className={`${
            showDevicePane ? "flex" : "hidden"
          } relative h-full max-w-[50vw] shrink-0 flex-col border-r border-slate-300 bg-white dark:border-slate-700 dark:bg-[#141923]`}
        >
          <div
            style={{
              height: "var(--tabbar-height, 36px)",
              fontSize: "var(--tabbar-font-size, 13px)",
            }}
            className="flex shrink-0 items-center justify-between border-b border-slate-300 bg-[#e2e8f0] px-2.5 select-none dark:border-slate-700 dark:bg-[#1b2230]"
          >
            <span className="flex min-w-0 items-center gap-1.5 font-medium text-slate-900 dark:text-slate-100">
              <Cpu className="h-3.5 w-3.5 shrink-0 text-sky-500 dark:text-sky-400" />
              <span className="truncate">{PANEL_META.device.title}</span>
            </span>
            <button
              type="button"
              onClick={() => setShowDevicePane(false)}
              className="rounded p-0.5 text-slate-500 transition hover:bg-rose-500/20 hover:text-rose-500 dark:text-slate-400 dark:hover:text-rose-400"
              title="隐藏设备与通道管理"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
          <div className="min-h-0 flex-1 overflow-hidden">
            <DevicePanel />
          </div>
          <div
            role="separator"
            aria-orientation="vertical"
            aria-label="调整设备与通道管理宽度"
            onMouseDown={startResizeDevicePane}
            onDoubleClick={() =>
              setDevicePaneWidth(Math.round(DEVICE_PANE_DEFAULT_WIDTH * fontScale))
            }
            title="拖拽调整宽度（双击恢复默认宽度）"
            className="absolute top-0 right-0 bottom-0 z-10 w-1.5 cursor-col-resize bg-transparent transition-colors hover:bg-sky-500/60 active:bg-sky-500"
          />
        </aside>

        {/* Dockable Multi-Pane Workspace */}
        <div className="min-h-0 min-w-0 flex-1">
          <DockviewReact
            className={theme === "dark" ? "dockview-theme-dark" : "dockview-theme-light"}
            components={panelComponents}
            defaultTabComponent={DockPanelTab}
            onReady={onReady}
          />
        </div>
      </main>

      {/* HiDPI Display Settings Modal */}
      {showDisplay && (
        <div
          onClick={() => setShowDisplay(false)}
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4"
        >
          <div
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-lg rounded-lg border border-slate-300 bg-white p-4 text-xs shadow-xl dark:border-slate-600 dark:bg-[#1b2230]"
          >
            <div className="mb-3 flex items-center justify-between text-sm font-bold text-slate-900 dark:text-white">
              <span className="flex items-center gap-1.5">
                <Monitor className="h-4 w-4 text-sky-500" />
                高分屏显示设置（字体与菜单栏大小）
              </span>
              <button
                type="button"
                onClick={() => setShowDisplay(false)}
                className="rounded p-1 hover:bg-slate-200 dark:hover:bg-slate-700"
              >
                <X className="h-4 w-4" />
              </button>
            </div>

            {/* Section 1: Global Font Scale */}
            <div className="mb-4 rounded-md border border-slate-200 bg-slate-50 p-3 dark:border-slate-700 dark:bg-[#141923]">
              <div className="mb-2 flex items-center justify-between">
                <span className="font-semibold text-slate-900 dark:text-white">
                  全局字体与界面缩放
                </span>
                <span className="font-mono-code font-bold text-sky-600 dark:text-sky-300">
                  {Math.round(fontScale * 100)}% ({(16 * fontScale).toFixed(1)}px)
                </span>
              </div>
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  onClick={() => stepFontScale(-0.1)}
                  className="inline-flex items-center justify-center rounded border border-slate-300 bg-white p-1.5 hover:bg-slate-100 dark:border-slate-600 dark:bg-[#1c2331] dark:hover:bg-slate-700"
                  title="缩小 10% (Ctrl + -)"
                >
                  <Minus className="h-3.5 w-3.5" />
                </button>
                <input
                  type="range"
                  min={80}
                  max={180}
                  step={5}
                  value={Math.round(fontScale * 100)}
                  onChange={(e) => setFontScale(Number(e.target.value) / 100)}
                  className="flex-1 accent-sky-500"
                />
                <button
                  type="button"
                  onClick={() => stepFontScale(0.1)}
                  className="inline-flex items-center justify-center rounded border border-slate-300 bg-white p-1.5 hover:bg-slate-100 dark:border-slate-600 dark:bg-[#1c2331] dark:hover:bg-slate-700"
                  title="放大 10% (Ctrl + =)"
                >
                  <Plus className="h-3.5 w-3.5" />
                </button>
              </div>
              <div className="mt-2 flex flex-wrap gap-1.5">
                {[0.9, 1.0, 1.15, 1.3, 1.5, 1.75].map((sc) => (
                  <button
                    key={sc}
                    type="button"
                    onClick={() => setFontScale(sc)}
                    className={`rounded px-2 py-1 font-mono-code font-medium ${
                      Math.abs(fontScale - sc) < 0.01
                        ? "bg-sky-600 text-white"
                        : "border border-slate-300 bg-white text-slate-800 hover:bg-slate-100 dark:border-slate-600 dark:bg-[#1c2331] dark:text-slate-200 dark:hover:bg-slate-700"
                    }`}
                  >
                    {Math.round(sc * 100)}%
                  </button>
                ))}
              </div>
            </div>

            {/* Section 2: Menu Bar & Tab Bar Size */}
            <div className="mb-4 rounded-md border border-slate-200 bg-slate-50 p-3 dark:border-slate-700 dark:bg-[#141923]">
              <div className="mb-2 flex items-center justify-between">
                <span className="font-semibold text-slate-900 dark:text-white">
                  菜单栏 / 标签栏 / 状态栏尺寸
                </span>
                <span className="text-[0.75rem] text-slate-600 dark:text-slate-300">
                  独立调节顶栏、Dock 标签与底栏高度
                </span>
              </div>
              <div className="grid grid-cols-4 gap-2">
                {(Object.keys(MENU_BAR_PRESETS) as MenuBarSize[]).map((sz) => (
                  <button
                    key={sz}
                    type="button"
                    onClick={() => setMenuBarSize(sz)}
                    className={`rounded py-1.5 font-medium ${
                      menuBarSize === sz
                        ? "bg-teal-600 text-white"
                        : "border border-slate-300 bg-white text-slate-800 hover:bg-slate-100 dark:border-slate-600 dark:bg-[#1c2331] dark:text-slate-200 dark:hover:bg-slate-700"
                    }`}
                  >
                    {MENU_BAR_PRESETS[sz].label}
                  </button>
                ))}
              </div>
            </div>

            {/* Section 3: One-click Screen Profiles */}
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-slate-600 dark:text-slate-300">快捷方案:</span>
              <button
                type="button"
                onClick={() => {
                  setFontScale(1.15);
                  setMenuBarSize("large");
                }}
                className="rounded border border-sky-500/50 bg-sky-500/15 px-2.5 py-1 font-medium text-sky-800 hover:bg-sky-500/25 dark:text-sky-300"
              >
                2K 屏推荐 (115% + 大号)
              </button>
              <button
                type="button"
                onClick={() => {
                  setFontScale(1.35);
                  setMenuBarSize("xlarge");
                }}
                className="rounded border border-violet-500/50 bg-violet-500/15 px-2.5 py-1 font-medium text-violet-800 hover:bg-violet-500/25 dark:text-violet-300"
              >
                4K 屏推荐 (135% + 超大)
              </button>
              <button
                type="button"
                onClick={resetDisplayPrefs}
                className="ml-auto rounded border border-slate-300 px-2.5 py-1 text-slate-800 hover:bg-slate-100 dark:border-slate-600 dark:text-slate-200 dark:hover:bg-slate-700"
              >
                恢复默认
              </button>
            </div>
          </div>
        </div>
      )}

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
                ["Ctrl + G", "离线日志按相对秒数定位最近帧"],
                ["Ctrl + 1 ~ 7", "快速切换：监控 / 曲线 / DBC / UDS / CANopen / J1939 / 统计"],
                ["Ctrl + = / - / 0", "高分屏全局字体放大 / 缩小 / 复位 100%"],
                ["标签页↗ / 视图右键", "将任意子窗口弹出为独立多屏窗口"],
                ["Enter / Shift+Enter", "高亮搜索栏内跳转下一条 / 上一条匹配帧"],
              ].map(([k, desc]) => (
                <div
                  key={k}
                  className="flex items-center justify-between border-b border-slate-200 py-1 last:border-b-0 dark:border-slate-700"
                >
                  <kbd className="rounded border border-slate-300 bg-slate-100 px-1.5 py-0.5 text-[0.75rem] font-semibold dark:border-slate-600 dark:bg-[#141923]">
                    {k}
                  </kbd>
                  <span className="font-sans text-slate-700 dark:text-slate-200">{desc}</span>
                </div>
              ))}
            </div>
          </div>
        </div>
      )}

      {/* Local Shared API Modal */}
      {showApiModal && localApiInfo && (
        <div
          onClick={() => setShowApiModal(false)}
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4"
        >
          <div
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-lg rounded-lg border border-slate-300 bg-white p-4 text-xs shadow-xl dark:border-slate-600 dark:bg-[#1b2230]"
          >
            <div className="mb-3 flex items-center justify-between font-bold text-slate-900 dark:text-white">
              <span className="flex items-center gap-1.5">
                <Network className="h-4 w-4 text-emerald-500" />
                本机共享 API（与当前窗口共享串口，仅 127.0.0.1）
              </span>
              <button
                type="button"
                onClick={() => setShowApiModal(false)}
                className="rounded p-0.5 hover:bg-slate-200 dark:hover:bg-slate-700"
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <p className="mb-3 text-slate-600 dark:text-slate-300">
              本机 AI（<code className="font-mono-code">can_monitor_cli mcp</code>）与 CLI 命令会自动发现此接口并直接共享当前串口与 DBC，无需断开窗口。
            </p>
            <div className="space-y-2 font-mono-code">
              <div className="flex items-center justify-between gap-2 rounded border border-slate-200 bg-slate-50 px-2.5 py-1.5 dark:border-slate-700 dark:bg-[#141923]">
                <span className="truncate">URL: {localApiInfo.url}</span>
                <button
                  type="button"
                  onClick={() => copyText("url", localApiInfo.url)}
                  className="inline-flex shrink-0 items-center gap-1 rounded border border-slate-300 px-2 py-0.5 font-sans hover:bg-slate-200 dark:border-slate-600 dark:hover:bg-slate-700"
                >
                  <Copy className="h-3 w-3" />
                  {copiedKey === "url" ? "已复制" : "复制"}
                </button>
              </div>
              <div className="flex items-center justify-between gap-2 rounded border border-slate-200 bg-slate-50 px-2.5 py-1.5 dark:border-slate-700 dark:bg-[#141923]">
                <span className="truncate">Token: {localApiInfo.token}</span>
                <button
                  type="button"
                  onClick={() => copyText("token", localApiInfo.token)}
                  className="inline-flex shrink-0 items-center gap-1 rounded border border-slate-300 px-2 py-0.5 font-sans hover:bg-slate-200 dark:border-slate-600 dark:hover:bg-slate-700"
                >
                  <Copy className="h-3 w-3" />
                  {copiedKey === "token" ? "已复制" : "复制"}
                </button>
              </div>
              <div className="rounded border border-slate-200 bg-slate-50 p-2 dark:border-slate-700 dark:bg-[#141923]">
                <div className="mb-1 flex items-center justify-between font-sans text-slate-600 dark:text-slate-300">
                  <span>curl 快速测试（读取 AI 总线摘要）</span>
                  <button
                    type="button"
                    onClick={() =>
                      copyText(
                        "curl",
                        `curl -H "Authorization: Bearer ${localApiInfo.token}" "${localApiInfo.url}/api/summary?sampleLimit=10"`,
                      )
                    }
                    className="inline-flex items-center gap-1 rounded border border-slate-300 px-2 py-0.5 hover:bg-slate-200 dark:border-slate-600 dark:hover:bg-slate-700"
                  >
                    <Copy className="h-3 w-3" />
                    {copiedKey === "curl" ? "已复制" : "复制命令"}
                  </button>
                </div>
                <div className="break-all text-[0.72rem] text-slate-800 dark:text-emerald-300">
                  {`curl -H "Authorization: Bearer ${localApiInfo.token}" "${localApiInfo.url}/api/summary?sampleLimit=10"`}
                </div>
              </div>
              <div className="truncate text-[0.7rem] text-slate-500 dark:text-slate-400">
                发现文件: {localApiInfo.discoveryFile}
              </div>
            </div>
          </div>
        </div>
      )}

      {/* Bottom Live Bus Status Bar */}
      <footer className="cm-statusbar flex flex-wrap shrink-0 items-center gap-x-3 gap-y-1 border-t border-slate-300 bg-white px-3 py-0.5 font-mono-code text-slate-700 dark:border-slate-700 dark:bg-[#1b2230] dark:text-slate-200">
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

        {status?.channels.slice(0, status.channelCount ?? 2).map((c) => (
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
              {c.enabled
                ? status.supportsFd
                  ? `${c.arbKbps}k/${c.dataKbps}k`
                  : `${c.arbKbps}k`
                : "OFF"}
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
          {localApiInfo && (
            <button
              type="button"
              onClick={() => setShowApiModal(true)}
              title={`本机共享 API 运行中 (${localApiInfo.url}) — 点击查看令牌与接入示例`}
              className="inline-flex items-center gap-1 rounded border border-emerald-500/40 bg-emerald-500/10 px-1.5 py-0.5 text-[0.72rem] font-medium text-emerald-700 hover:bg-emerald-500/20 dark:text-emerald-300"
            >
              <span className="inline-block h-1.5 w-1.5 rounded-full bg-emerald-500" />
              API :{localApiInfo.port}
            </button>
          )}
        </div>
      </footer>
    </div>
  );
}

function StandalonePanelShell({ panelId }: { panelId: PanelId }) {
  const {
    status,
    errorMsg,
    setErrorMsg,
    setFontScale,
    resetDisplayPrefs,
  } = useWorkbench();

  const [alwaysOnTop, setAlwaysOnTop] = useState(false);
  const PanelBody = panelBodyRenderers[panelId];
  const meta = PANEL_META[panelId];
  const running = status?.running ?? false;
  const connected = status?.connected ?? false;

  // Browser fallback cleanup on unload (Tauri native close is handled by Rust WindowEvent::Destroyed)
  useEffect(() => {
    if (isTauriRuntime()) return;
    const onUnload = () => {
      notifyDetachedClosed(panelId).catch(() => {});
    };
    window.addEventListener("beforeunload", onUnload);
    return () => window.removeEventListener("beforeunload", onUnload);
  }, [panelId]);

  // Support Ctrl + = / - / 0 HiDPI zoom inside standalone windows too
  useEffect(() => {
    const onKey = (ev: KeyboardEvent) => {
      if (!ev.ctrlKey || ev.altKey) return;
      if (ev.key === "=" || ev.key === "+") {
        ev.preventDefault();
        setFontScale((prev) => Math.round(Math.min(1.8, prev + 0.1) * 100) / 100);
      } else if (ev.key === "-" || ev.key === "_") {
        ev.preventDefault();
        setFontScale((prev) => Math.round(Math.max(0.8, prev - 0.1) * 100) / 100);
      } else if (ev.key === "0") {
        ev.preventDefault();
        resetDisplayPrefs();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [resetDisplayPrefs, setFontScale]);

  const toggleAlwaysOnTop = async () => {
    if (!isTauriRuntime()) return;
    const next = !alwaysOnTop;
    try {
      await WebviewWindow.getCurrent().setAlwaysOnTop(next);
      setAlwaysOnTop(next);
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  return (
    <div className="flex h-screen w-screen flex-col bg-slate-100 text-slate-900 dark:bg-[#141923] dark:text-slate-100">
      <header className="cm-topbar flex flex-wrap shrink-0 items-center gap-2 border-b border-slate-300 bg-white px-3 py-1 dark:border-slate-700 dark:bg-[#1b2230]">
        <span className="inline-flex items-center gap-1.5 font-bold text-slate-900 dark:text-white">
          <span className="rounded bg-sky-600/20 px-1.5 py-0.5 text-[0.6875rem] font-semibold text-sky-800 dark:bg-sky-500/25 dark:text-sky-200">
            独立窗口
          </span>
          <span>{meta.title}</span>
        </span>

        <span className="flex items-center gap-1.5 font-mono-code text-[0.75rem] text-slate-600 dark:text-slate-300">
          <span
            className={`inline-block h-2 w-2 rounded-full ${
              running ? "bg-emerald-500" : connected ? "bg-sky-500" : "bg-slate-400"
            }`}
          />
          {running
            ? `运行中 · ${status?.totalStored.toLocaleString() ?? 0} 帧`
            : connected
              ? "已连接"
              : "未连接"}
        </span>

        <div className="ml-auto flex items-center gap-1.5">
          {isTauriRuntime() && (
            <button
              type="button"
              onClick={toggleAlwaysOnTop}
              className={`inline-flex items-center gap-1 rounded border font-medium ${
                alwaysOnTop
                  ? "border-amber-500 bg-amber-500/20 text-amber-800 dark:text-amber-300"
                  : "border-slate-300 text-slate-800 hover:bg-slate-100 dark:border-slate-600 dark:text-slate-100 dark:hover:bg-slate-700"
              }`}
              title="切换此窗口始终置顶"
            >
              {alwaysOnTop ? <PinOff className="h-3 w-3" /> : <Pin className="h-3 w-3" />}
              {alwaysOnTop ? "取消置顶" : "置顶"}
            </button>
          )}
          <button
            type="button"
            onClick={() => redockCurrentPanel(panelId).catch((e) => setErrorMsg(String(e)))}
            className="inline-flex items-center gap-1 rounded bg-sky-600 font-medium text-white hover:bg-sky-500"
            title="关闭此独立窗口并停靠回主工作台"
          >
            <ArrowDownLeft className="h-3 w-3" />
            停靠回主窗口
          </button>
        </div>
      </header>

      {errorMsg && (
        <div className="flex shrink-0 items-center justify-between bg-rose-600/95 px-3 py-1 text-xs text-white">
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

      <main className="min-h-0 flex-1">
        <PanelBody />
      </main>
    </div>
  );
}

export default function App() {
  const detachedId = useMemo(() => getDetachedPanelIdFromUrl(), []);
  return (
    <WorkbenchProvider>
      {detachedId ? <StandalonePanelShell panelId={detachedId} /> : <WorkbenchShell />}
    </WorkbenchProvider>
  );
}
