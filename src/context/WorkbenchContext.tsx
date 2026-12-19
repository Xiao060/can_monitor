import React, { createContext, useCallback, useContext, useEffect, useRef, useState } from "react";
import { emit, listen } from "@tauri-apps/api/event";
import { canApi, isTauriRuntime } from "../api/canApi";
import { focusPanelAcrossWindows, type PanelId } from "../utils/panelWindows";
import type {
  CanChannelConfig,
  DbcDatabase,
  DbcPickResultDto,
  DeviceEntry,
  PeriodicTxTask,
  PlotSeriesDef,
  SessionStatusDto,
  StartChannelsRequest,
  TriggerRule,
} from "../types/can";

export const PLOT_PALETTE = [
  "#38bdf8", // sky
  "#34d399", // emerald
  "#fbbf24", // amber
  "#f472b6", // pink
  "#a78bfa", // violet
  "#fb7185", // rose
  "#22d3ee", // cyan
  "#a3e635", // lime
  "#fb923c", // orange
  "#818cf8", // indigo
];

function makeDefaultChannelConfig(channel: number): CanChannelConfig {
  return {
    channel,
    use_custom_baud: false,
    arb_baud: "Kbps500",
    data_baud: "Kbps2000",
    arb_timing: { sjw: 0, tseg1: 14, tseg2: 3, brp: 6 },
    data_timing: { sjw: 0, tseg1: 11, tseg2: 2, brp: 2 },
    filter_master_enable: false,
    term_120_ohm: false,
    reserved: [0, 0],
  };
}

export const DEFAULT_CHANNEL_CONFIGS: CanChannelConfig[] = [
  makeDefaultChannelConfig(0),
  makeDefaultChannelConfig(1),
  makeDefaultChannelConfig(2),
  makeDefaultChannelConfig(3),
];

function normalizeChannelConfigs(saved?: CanChannelConfig[]): CanChannelConfig[] {
  return [0, 1, 2, 3].map((ch) => ({
    ...makeDefaultChannelConfig(ch),
    ...(saved?.[ch] ?? {}),
    channel: ch,
  }));
}

function normalizeEnabledChannels(saved?: boolean[]): boolean[] {
  return [
    saved?.[0] ?? true,
    saved?.[1] ?? true,
    saved?.[2] ?? false,
    saved?.[3] ?? false,
  ];
}

const PREFS_STORAGE_KEY = "can-monitor-workspace-prefs-v1";

export type MenuBarSize = "compact" | "normal" | "large" | "xlarge";

export const MENU_BAR_PRESETS: Record<
  MenuBarSize,
  {
    label: string;
    topbarHeight: string;
    topbarFont: string;
    btnPy: string;
    btnPx: string;
    iconSize: string;
    tabbarPx: number;
    tabFontPx: number;
    statusHeight: string;
    statusFont: string;
  }
> = {
  compact: {
    label: "紧凑",
    topbarHeight: "2.25rem",
    topbarFont: "0.75rem",
    btnPy: "0.2rem",
    btnPx: "0.42rem",
    iconSize: "0.82rem",
    tabbarPx: 30,
    tabFontPx: 12,
    statusHeight: "1.65rem",
    statusFont: "0.7rem",
  },
  normal: {
    label: "标准",
    topbarHeight: "2.65rem",
    topbarFont: "0.82rem",
    btnPy: "0.28rem",
    btnPx: "0.52rem",
    iconSize: "0.94rem",
    tabbarPx: 36,
    tabFontPx: 13,
    statusHeight: "1.95rem",
    statusFont: "0.76rem",
  },
  large: {
    label: "高分大号",
    topbarHeight: "3.15rem",
    topbarFont: "0.92rem",
    btnPy: "0.38rem",
    btnPx: "0.65rem",
    iconSize: "1.08rem",
    tabbarPx: 44,
    tabFontPx: 15,
    statusHeight: "2.25rem",
    statusFont: "0.84rem",
  },
  xlarge: {
    label: "4K 超大",
    topbarHeight: "3.65rem",
    topbarFont: "1.02rem",
    btnPy: "0.46rem",
    btnPx: "0.78rem",
    iconSize: "1.22rem",
    tabbarPx: 52,
    tabFontPx: 17,
    statusHeight: "2.6rem",
    statusFont: "0.92rem",
  },
};

interface SavedPrefs {
  draftConfigs?: CanChannelConfig[];
  enabledChannels?: boolean[];
  periodicTasks?: PeriodicTxTask[];
  triggerRules?: TriggerRule[];
  autoReconnect?: boolean;
  fontScale?: number;
  menuBarSize?: MenuBarSize;
}

function loadSavedPrefs(): SavedPrefs {
  try {
    const raw = localStorage.getItem(PREFS_STORAGE_KEY);
    if (!raw) return {};
    return JSON.parse(raw) as SavedPrefs;
  } catch {
    return {};
  }
}

interface WorkbenchContextValue {
  status: SessionStatusDto | null;
  devices: DeviceEntry[];
  draftConfigs: CanChannelConfig[];
  setDraftConfigs: React.Dispatch<React.SetStateAction<CanChannelConfig[]>>;
  enabledChannels: boolean[];
  setEnabledChannels: React.Dispatch<React.SetStateAction<boolean[]>>;
  saveToFlash: boolean;
  setSaveToFlash: React.Dispatch<React.SetStateAction<boolean>>;
  autoReconnect: boolean;
  setAutoReconnect: React.Dispatch<React.SetStateAction<boolean>>;
  reconnecting: boolean;
  periodicTasks: PeriodicTxTask[];
  updatePeriodicTasks: (tasks: PeriodicTxTask[]) => Promise<void>;
  triggerRules: TriggerRule[];
  updateTriggerRules: (rules: TriggerRule[]) => Promise<void>;
  refreshTriggerRules: () => Promise<void>;
  theme: "dark" | "light";
  toggleTheme: () => void;
  fontScale: number;
  setFontScale: React.Dispatch<React.SetStateAction<number>>;
  menuBarSize: MenuBarSize;
  setMenuBarSize: React.Dispatch<React.SetStateAction<MenuBarSize>>;
  resetDisplayPrefs: () => void;
  autoScroll: boolean;
  setAutoScroll: React.Dispatch<React.SetStateAction<boolean>>;
  paused: boolean;
  setPaused: React.Dispatch<React.SetStateAction<boolean>>;
  busy: boolean;
  errorMsg: string | null;
  setErrorMsg: (msg: string | null) => void;
  refreshDevices: () => Promise<DeviceEntry[]>;
  connect: (portName: string) => Promise<void>;
  disconnect: () => Promise<void>;
  startChannels: (req?: StartChannelsRequest) => Promise<void>;
  stopChannels: () => Promise<void>;
  clearTrace: () => Promise<void>;
  setMockTraffic: (fps: number) => Promise<void>;
  // Phase 3 shared state
  dbcs: DbcDatabase[];
  refreshDbcs: () => Promise<void>;
  loadDemoDbc: (channel?: number | null) => Promise<void>;
  loadDbcText: (name: string, channel: number | null, content: string) => Promise<void>;
  pickAndLoadDbc: (channel: number | null) => Promise<DbcPickResultDto | null>;
  removeDbc: (dbId: string) => Promise<void>;
  removeDbcSourceFile: (sourceFile: string) => Promise<void>;
  setDbcChannel: (dbId: string, channel: number | null) => Promise<void>;
  setDbcActive: (dbId: string, active: boolean) => Promise<void>;
  plotSeries: PlotSeriesDef[];
  refreshPlotSeries: () => Promise<void>;
  addPlotSeries: (def: PlotSeriesDef) => Promise<void>;
  removePlotSeries: (seriesId: string) => Promise<void>;
  quickAddDbcPlot: (opts: {
    msgId: number;
    isExtended: boolean;
    msgName: string;
    signalName: string;
    unit: string;
    channel?: number | null;
    offline?: boolean;
  }) => Promise<void>;
  focusPanel: (panelId: string) => void;
}

const WorkbenchContext = createContext<WorkbenchContextValue | null>(null);

export function WorkbenchProvider({ children }: { children: React.ReactNode }) {
  const initialPrefs = useRef<SavedPrefs | null>(null);
  if (initialPrefs.current === null) {
    initialPrefs.current = loadSavedPrefs();
  }

  const [status, setStatus] = useState<SessionStatusDto | null>(null);
  const [devices, setDevices] = useState<DeviceEntry[]>([]);
  const [draftConfigs, setDraftConfigs] = useState<CanChannelConfig[]>(
    () => normalizeChannelConfigs(initialPrefs.current?.draftConfigs)
  );
  const [enabledChannels, setEnabledChannels] = useState<boolean[]>(
    () => normalizeEnabledChannels(initialPrefs.current?.enabledChannels)
  );
  const [saveToFlash, setSaveToFlash] = useState(false);
  const [autoReconnect, setAutoReconnect] = useState(
    () => initialPrefs.current?.autoReconnect ?? true
  );
  const [reconnecting, setReconnecting] = useState(false);
  const [periodicTasks, setPeriodicTasks] = useState<PeriodicTxTask[]>(
    () => initialPrefs.current?.periodicTasks ?? []
  );
  const [triggerRules, setTriggerRules] = useState<TriggerRule[]>(
    () => initialPrefs.current?.triggerRules ?? []
  );

  // Track last connected real device for USB hotplug auto-reconnect
  const lastRealDeviceRef = useRef<{ portName: string; wasRunning: boolean } | null>(null);
  const manualDisconnectRef = useRef(false);
  const applyingRemoteDisplayRef = useRef(false);
  const windowInstanceIdRef = useRef(Math.random().toString(36).slice(2));
  const [theme, setTheme] = useState<"dark" | "light">(() =>
    localStorage.getItem("can-monitor-theme") === "light" ? "light" : "dark"
  );
  const [fontScale, setFontScale] = useState<number>(() => {
    const v = initialPrefs.current?.fontScale;
    return typeof v === "number" && v >= 0.8 && v <= 1.8 ? v : 1.0;
  });
  const [menuBarSize, setMenuBarSize] = useState<MenuBarSize>(() => {
    const v = initialPrefs.current?.menuBarSize;
    return v && v in MENU_BAR_PRESETS ? v : "normal";
  });
  const [autoScroll, setAutoScroll] = useState(true);
  const [paused, setPaused] = useState(false);
  const [busy, setBusy] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [dbcs, setDbcs] = useState<DbcDatabase[]>([]);
  const [plotSeries, setPlotSeries] = useState<PlotSeriesDef[]>([]);

  useEffect(() => {
    const html = document.documentElement;
    if (theme === "dark") {
      html.classList.add("dark");
    } else {
      html.classList.remove("dark");
    }
    localStorage.setItem("can-monitor-theme", theme);
  }, [theme]);

  // Apply font scale & menu bar sizing CSS variables onto :root and sync across windows
  useEffect(() => {
    const clamped = Math.min(1.8, Math.max(0.8, fontScale));
    const root = document.documentElement;
    const preset = MENU_BAR_PRESETS[menuBarSize];
    root.style.setProperty("--app-root-font-size", `${(16 * clamped).toFixed(2)}px`);
    root.style.setProperty("--topbar-height", preset.topbarHeight);
    root.style.setProperty("--topbar-font-size", preset.topbarFont);
    root.style.setProperty("--topbar-btn-py", preset.btnPy);
    root.style.setProperty("--topbar-btn-px", preset.btnPx);
    root.style.setProperty("--topbar-icon-size", preset.iconSize);
    root.style.setProperty("--tabbar-height", `${Math.round(preset.tabbarPx * clamped)}px`);
    root.style.setProperty("--tabbar-font-size", `${Math.round(preset.tabFontPx * clamped)}px`);
    root.style.setProperty("--statusbar-height", preset.statusHeight);
    root.style.setProperty("--statusbar-font-size", preset.statusFont);
    root.style.setProperty("--trace-row-height", `${Math.round(26 * clamped)}px`);

    if (applyingRemoteDisplayRef.current) {
      applyingRemoteDisplayRef.current = false;
      return;
    }
    if (isTauriRuntime()) {
      emit("can-monitor:display-sync", {
        sender: windowInstanceIdRef.current,
        theme,
        fontScale: clamped,
        menuBarSize,
      }).catch(() => {});
    }
  }, [theme, fontScale, menuBarSize]);

  const resetDisplayPrefs = useCallback(() => {
    setFontScale(1.0);
    setMenuBarSize("normal");
  }, []);

  const toggleTheme = useCallback(() => {
    setTheme((prev) => (prev === "dark" ? "light" : "dark"));
  }, []);

  const refreshDevices = useCallback(async () => {
    if (!isTauriRuntime()) return [];
    try {
      const list = await canApi.scanDevices();
      setDevices(list);
      return list;
    } catch (e) {
      setErrorMsg(String(e));
      return [];
    }
  }, []);

  const connect = useCallback(async (portName: string) => {
    manualDisconnectRef.current = false;
    setReconnecting(false);
    setBusy(true);
    setErrorMsg(null);
    try {
      const st = await canApi.connectDevice(portName);
      setStatus(st);
      if (st.channelConfigs.length >= 2) {
        setDraftConfigs((prev) =>
          normalizeChannelConfigs(
            [0, 1, 2, 3].map((ch) => st.channelConfigs[ch] ?? prev[ch])
          )
        );
      }
      if (!st.isMock && st.portName) {
        lastRealDeviceRef.current = { portName: st.portName, wasRunning: false };
      } else {
        lastRealDeviceRef.current = null;
      }
      // Restore saved periodic tasks & trigger rules onto newly connected session
      if (periodicTasks.length > 0) {
        canApi.setPeriodicTasks(periodicTasks).catch(() => {});
      }
      if (triggerRules.length > 0) {
        canApi.setTriggerRules(triggerRules).catch(() => {});
      }
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setBusy(false);
    }
  }, [periodicTasks, triggerRules]);

  const disconnect = useCallback(async () => {
    manualDisconnectRef.current = true;
    lastRealDeviceRef.current = null;
    setReconnecting(false);
    setBusy(true);
    setErrorMsg(null);
    try {
      const st = await canApi.disconnectDevice();
      setStatus(st);
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setBusy(false);
    }
  }, []);

  const startChannels = useCallback(
    async (overrideReq?: StartChannelsRequest) => {
      setBusy(true);
      setErrorMsg(null);
      try {
        const req: StartChannelsRequest = overrideReq ?? {
          channels: draftConfigs,
          enabled: enabledChannels,
          saveToFlash,
        };
        const st = await canApi.configureAndStart(req);
        setStatus(st);
        if (lastRealDeviceRef.current) {
          lastRealDeviceRef.current.wasRunning = true;
        }
      } catch (e) {
        setErrorMsg(String(e));
      } finally {
        setBusy(false);
      }
    },
    [draftConfigs, enabledChannels, saveToFlash]
  );

  const stopChannels = useCallback(async () => {
    setBusy(true);
    setErrorMsg(null);
    try {
      const st = await canApi.stopChannels();
      setStatus(st);
      if (lastRealDeviceRef.current) {
        lastRealDeviceRef.current.wasRunning = false;
      }
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setBusy(false);
    }
  }, []);

  const clearTrace = useCallback(async () => {
    if (!isTauriRuntime()) return;
    try {
      const st = await canApi.clearTrace();
      setStatus(st);
    } catch (e) {
      setErrorMsg(String(e));
    }
  }, []);

  const setMockTraffic = useCallback(async (fps: number) => {
    try {
      const st = await canApi.setMockTraffic(fps);
      setStatus(st);
    } catch (e) {
      setErrorMsg(String(e));
    }
  }, []);

  const updatePeriodicTasks = useCallback(async (tasks: PeriodicTxTask[]) => {
    setPeriodicTasks(tasks);
    if (!isTauriRuntime()) return;
    try {
      await canApi.setPeriodicTasks(tasks);
    } catch (e) {
      setErrorMsg(String(e));
    }
  }, []);

  const updateTriggerRules = useCallback(async (rules: TriggerRule[]) => {
    setTriggerRules(rules);
    if (!isTauriRuntime()) return;
    try {
      const synced = await canApi.setTriggerRules(rules);
      setTriggerRules(synced);
    } catch (e) {
      setErrorMsg(String(e));
    }
  }, []);

  const refreshTriggerRules = useCallback(async () => {
    if (!isTauriRuntime()) return;
    try {
      const list = await canApi.getTriggerRules();
      setTriggerRules(list);
    } catch {
      // Ignore transient poll error
    }
  }, []);

  const focusPanel = useCallback((panelId: string) => {
    focusPanelAcrossWindows(panelId as PanelId).catch(() => {});
  }, []);

  const refreshDbcs = useCallback(async () => {
    if (!isTauriRuntime()) return;
    try {
      setDbcs(await canApi.listDbcs());
    } catch (e) {
      setErrorMsg(String(e));
    }
  }, []);

  const broadcastDataSync = useCallback((kind: "dbc" | "plot") => {
    if (isTauriRuntime()) {
      emit("can-monitor:data-sync", { sender: windowInstanceIdRef.current, kind }).catch(() => {});
    }
  }, []);

  const loadDemoDbc = useCallback(
    async (channel: number | null = null) => {
      setErrorMsg(null);
      try {
        setDbcs(await canApi.loadDemoDbc(channel));
        broadcastDataSync("dbc");
      } catch (e) {
        setErrorMsg(String(e));
      }
    },
    [broadcastDataSync]
  );

  const loadDbcText = useCallback(
    async (name: string, channel: number | null, content: string) => {
      setErrorMsg(null);
      try {
        setDbcs(await canApi.loadDbcText(name, channel, content));
        broadcastDataSync("dbc");
      } catch (e) {
        setErrorMsg(String(e));
      }
    },
    [broadcastDataSync]
  );

  const pickAndLoadDbc = useCallback(
    async (channel: number | null) => {
      setErrorMsg(null);
      try {
        const res = await canApi.pickAndLoadDbc(channel);
        if (!res) return null;
        setDbcs(res.dbcs);
        broadcastDataSync("dbc");
        return res;
      } catch (e) {
        setErrorMsg(String(e));
        return null;
      }
    },
    [broadcastDataSync]
  );

  const removeDbc = useCallback(
    async (dbId: string) => {
      try {
        setDbcs(await canApi.removeDbc(dbId));
        broadcastDataSync("dbc");
      } catch (e) {
        setErrorMsg(String(e));
      }
    },
    [broadcastDataSync]
  );

  const removeDbcSourceFile = useCallback(
    async (sourceFile: string) => {
      try {
        setDbcs(await canApi.removeDbcSourceFile(sourceFile));
        broadcastDataSync("dbc");
      } catch (e) {
        setErrorMsg(String(e));
      }
    },
    [broadcastDataSync]
  );

  const setDbcChannel = useCallback(
    async (dbId: string, channel: number | null) => {
      try {
        setDbcs(await canApi.setDbcChannel(dbId, channel));
        broadcastDataSync("dbc");
      } catch (e) {
        setErrorMsg(String(e));
      }
    },
    [broadcastDataSync]
  );

  const setDbcActive = useCallback(
    async (dbId: string, active: boolean) => {
      try {
        setDbcs(await canApi.setDbcActive(dbId, active));
        broadcastDataSync("dbc");
      } catch (e) {
        setErrorMsg(String(e));
      }
    },
    [broadcastDataSync]
  );

  const refreshPlotSeries = useCallback(async () => {
    if (!isTauriRuntime()) return;
    try {
      setPlotSeries(await canApi.listPlotSeries());
    } catch {
      // Ignore
    }
  }, []);

  const addPlotSeries = useCallback(
    async (def: PlotSeriesDef) => {
      setErrorMsg(null);
      try {
        setPlotSeries(await canApi.addPlotSeries(def));
        broadcastDataSync("plot");
      } catch (e) {
        setErrorMsg(String(e));
      }
    },
    [broadcastDataSync]
  );

  const removePlotSeries = useCallback(
    async (seriesId: string) => {
      try {
        setPlotSeries(await canApi.removePlotSeries(seriesId));
        broadcastDataSync("plot");
      } catch (e) {
        setErrorMsg(String(e));
      }
    },
    [broadcastDataSync]
  );

  // Listen to cross-window display & data updates from sibling Tauri windows
  useEffect(() => {
    if (!isTauriRuntime()) return;
    let unlistenDisplay: (() => void) | null = null;
    let unlistenData: (() => void) | null = null;
    let unlistenDbcsChanged: (() => void) | null = null;
    listen<{
      sender: string;
      theme: "dark" | "light";
      fontScale: number;
      menuBarSize: MenuBarSize;
    }>("can-monitor:display-sync", (ev) => {
      const p = ev.payload;
      if (!p || p.sender === windowInstanceIdRef.current) return;
      applyingRemoteDisplayRef.current = true;
      setTheme(p.theme);
      setFontScale(p.fontScale);
      setMenuBarSize(p.menuBarSize);
    }).then((fn) => {
      unlistenDisplay = fn;
    });

    listen<{ sender: string; kind: "dbc" | "plot" }>("can-monitor:data-sync", (ev) => {
      const p = ev.payload;
      if (!p || p.sender === windowInstanceIdRef.current) return;
      if (p.kind === "dbc") refreshDbcs();
      else if (p.kind === "plot") refreshPlotSeries();
    }).then((fn) => {
      unlistenData = fn;
    });

    listen<boolean>("can-monitor:dbcs-changed", () => {
      refreshDbcs();
    }).then((fn) => {
      unlistenDbcsChanged = fn;
    });

    return () => {
      unlistenDisplay?.();
      unlistenData?.();
      unlistenDbcsChanged?.();
    };
  }, [refreshDbcs, refreshPlotSeries]);

  const quickAddDbcPlot = useCallback(
    async (opts: {
      msgId: number;
      isExtended: boolean;
      msgName: string;
      signalName: string;
      unit: string;
      channel?: number | null;
      offline?: boolean;
    }) => {
      const seriesId = `dbc:${opts.msgId.toString(16)}:${opts.signalName}`;
      const color = PLOT_PALETTE[plotSeries.length % PLOT_PALETTE.length];
      const def: PlotSeriesDef = {
        seriesId,
        label: `${opts.msgName}.${opts.signalName}`,
        color,
        unit: opts.unit,
        channel: opts.channel ?? null,
        msgId: opts.msgId,
        isExtended: opts.isExtended,
        source: { kind: "dbcSignal", signalName: opts.signalName },
      };
      if (opts.offline) {
        try {
          const list = await canApi.plotOfflineSeries(def);
          setPlotSeries(list);
        } catch (e) {
          setErrorMsg(String(e));
        }
      } else {
        await addPlotSeries(def);
      }
    },
    [addPlotSeries, plotSeries.length]
  );

  // Persist workspace preferences cleanly
  useEffect(() => {
    try {
      const prefs: SavedPrefs = {
        draftConfigs,
        enabledChannels,
        periodicTasks,
        triggerRules,
        autoReconnect,
        fontScale,
        menuBarSize,
      };
      localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify(prefs));
    } catch {
      // Ignore storage quota errors
    }
  }, [draftConfigs, enabledChannels, periodicTasks, triggerRules, autoReconnect, fontScale, menuBarSize]);

  // USB hotplug auto-reconnect loop after unexpected disconnect
  useEffect(() => {
    if (!isTauriRuntime() || !autoReconnect || manualDisconnectRef.current) {
      setReconnecting(false);
      return;
    }
    const target = lastRealDeviceRef.current;
    if (!target || status?.connected) {
      setReconnecting(false);
      return;
    }
    setReconnecting(true);
    let active = true;
    const timer = window.setInterval(async () => {
      if (!active) return;
      try {
        const list = await canApi.scanDevices();
        setDevices(list);
        const match =
          list.find((d) => !d.isMock && d.portName === target.portName) ??
          list.find((d) => !d.isMock);
        if (match && active) {
          const st = await canApi.connectDevice(match.portName);
          setStatus(st);
          if (st.connected) {
            lastRealDeviceRef.current = { portName: match.portName, wasRunning: target.wasRunning };
            setReconnecting(false);
            setErrorMsg(null);
            if (target.wasRunning) {
              const started = await canApi.configureAndStart({
                channels: draftConfigs,
                enabled: enabledChannels,
                saveToFlash: false,
              });
              setStatus(started);
            }
          }
        }
      } catch {
        // Keep waiting until device finishes re-enumerating
      }
    }, 1500);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, [autoReconnect, status?.connected, draftConfigs, enabledChannels]);

  // Initial scan on mount
  useEffect(() => {
    if (!isTauriRuntime()) return;
    refreshDevices();
    refreshDbcs();
    refreshPlotSeries();
    canApi.getStatus().then(setStatus).catch(() => {});
  }, [refreshDevices, refreshDbcs, refreshPlotSeries]);

  // Poll status smoothly (250ms while running, 1000ms idle)
  useEffect(() => {
    if (!isTauriRuntime()) return;
    const intervalMs = status?.running ? 250 : 1000;
    const timer = window.setInterval(async () => {
      try {
        const st = await canApi.getStatus();
        setStatus(st);
        if (st.lastError) {
          setErrorMsg(st.lastError);
        }
      } catch {
        // Ignore transient poll errors during shutdown
      }
    }, intervalMs);
    return () => window.clearInterval(timer);
  }, [status?.running]);

  return (
    <WorkbenchContext.Provider
      value={{
        status,
        devices,
        draftConfigs,
        setDraftConfigs,
        enabledChannels,
        setEnabledChannels,
        saveToFlash,
        setSaveToFlash,
        autoReconnect,
        setAutoReconnect,
        reconnecting,
        periodicTasks,
        updatePeriodicTasks,
        triggerRules,
        updateTriggerRules,
        refreshTriggerRules,
        theme,
        toggleTheme,
        fontScale,
        setFontScale,
        menuBarSize,
        setMenuBarSize,
        resetDisplayPrefs,
        autoScroll,
        setAutoScroll,
        paused,
        setPaused,
        busy,
        errorMsg,
        setErrorMsg,
        refreshDevices,
        connect,
        disconnect,
        startChannels,
        stopChannels,
        clearTrace,
        setMockTraffic,
        dbcs,
        refreshDbcs,
        loadDemoDbc,
        loadDbcText,
        pickAndLoadDbc,
        removeDbc,
        removeDbcSourceFile,
        setDbcChannel,
        setDbcActive,
        plotSeries,
        refreshPlotSeries,
        addPlotSeries,
        removePlotSeries,
        quickAddDbcPlot,
        focusPanel,
      }}
    >
      {children}
    </WorkbenchContext.Provider>
  );
}

export function useWorkbench(): WorkbenchContextValue {
  const ctx = useContext(WorkbenchContext);
  if (!ctx) throw new Error("useWorkbench must be used inside WorkbenchProvider");
  return ctx;
}
