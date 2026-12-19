import { emit } from "@tauri-apps/api/event";
import { WebviewWindow } from "@tauri-apps/api/webviewWindow";
import { isTauriRuntime } from "../api/canApi";

export type PanelId =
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

export const PANEL_META: Record<
  PanelId,
  { title: string; width: number; height: number }
> = {
  device: { title: "设备与通道管理", width: 420, height: 820 },
  trace: { title: "CAN / CAN-FD 实时监控", width: 1180, height: 740 },
  plot: { title: "实时曲线", width: 1080, height: 680 },
  dbc: { title: "DBC 数据库", width: 1040, height: 700 },
  replay: { title: "录制与回放", width: 920, height: 620 },
  uds: { title: "UDS 诊断", width: 1040, height: 720 },
  canopen: { title: "CANopen", width: 1040, height: 700 },
  j1939: { title: "SAE J1939", width: 1040, height: 700 },
  stats: { title: "统计与总线负载", width: 980, height: 680 },
  hwFilter: { title: "硬件滤波器 (14组)", width: 920, height: 640 },
  tx: { title: "报文发送中心", width: 980, height: 480 },
};

export const PANEL_LABEL_PREFIX = "panel-";

export function isValidPanelId(val: string | null): val is PanelId {
  return !!val && val in PANEL_META;
}

export function panelWindowLabel(id: PanelId): string {
  return `${PANEL_LABEL_PREFIX}${id}`;
}

export function getDetachedPanelIdFromUrl(): PanelId | null {
  if (typeof window === "undefined") return null;
  const raw = new URLSearchParams(window.location.search).get("panel");
  return isValidPanelId(raw) ? raw : null;
}

export async function listDetachedPanelIds(): Promise<PanelId[]> {
  if (!isTauriRuntime()) return [];
  try {
    const wins = await WebviewWindow.getAll();
    const out: PanelId[] = [];
    for (const w of wins) {
      if (w.label.startsWith(PANEL_LABEL_PREFIX)) {
        const id = w.label.slice(PANEL_LABEL_PREFIX.length);
        if (isValidPanelId(id)) out.push(id);
      }
    }
    return out;
  } catch {
    return [];
  }
}

export async function openPanelWindow(id: PanelId): Promise<void> {
  const meta = PANEL_META[id];
  const label = panelWindowLabel(id);

  if (!isTauriRuntime()) {
    window.open(
      `?panel=${encodeURIComponent(id)}`,
      label,
      `width=${meta.width},height=${meta.height},resizable=yes`
    );
    return;
  }

  const existing = await WebviewWindow.getByLabel(label);
  if (existing) {
    await existing.unminimize().catch(() => {});
    await existing.show().catch(() => {});
    await existing.setFocus().catch(() => {});
    return;
  }

  await new Promise<void>((resolve, reject) => {
    const win = new WebviewWindow(label, {
      url: `index.html?panel=${encodeURIComponent(id)}`,
      title: `CAN Monitor — ${meta.title}`,
      width: meta.width,
      height: meta.height,
      minWidth: 360,
      minHeight: 280,
      resizable: true,
      backgroundColor: "#0d1117",
    });
    win.once("tauri://created", () => {
      emit("can-monitor:detached-changed", { panelId: id, detached: true }).catch(() => {});
      resolve();
    });
    win.once("tauri://error", (e) => {
      reject(new Error(`创建独立窗口失败: ${JSON.stringify(e.payload)}`));
    });
  });
}

export async function focusPanelAcrossWindows(id: PanelId): Promise<void> {
  if (!isTauriRuntime()) {
    window.dispatchEvent(new CustomEvent("can-monitor:focus-panel", { detail: id }));
    return;
  }
  const detached = await WebviewWindow.getByLabel(panelWindowLabel(id));
  if (detached) {
    await detached.unminimize().catch(() => {});
    await detached.show().catch(() => {});
    await detached.setFocus().catch(() => {});
    return;
  }
  await emit("can-monitor:focus-panel", { panelId: id }).catch(() => {});
  const mainWin = await WebviewWindow.getByLabel("main");
  if (mainWin) {
    await mainWin.unminimize().catch(() => {});
    await mainWin.setFocus().catch(() => {});
  }
  window.dispatchEvent(new CustomEvent("can-monitor:focus-panel", { detail: id }));
}

export async function redockCurrentPanel(id: PanelId): Promise<void> {
  if (!isTauriRuntime()) {
    window.close();
    return;
  }
  await emit("can-monitor:redock-panel", { panelId: id });
  const mainWin = await WebviewWindow.getByLabel("main");
  if (mainWin) {
    await mainWin.unminimize().catch(() => {});
    await mainWin.setFocus().catch(() => {});
  }
  const cur = WebviewWindow.getCurrent();
  try {
    await cur.close();
  } catch {
    await cur.destroy();
  }
}

export async function notifyDetachedClosed(id: PanelId): Promise<void> {
  if (!isTauriRuntime()) return;
  await emit("can-monitor:detached-changed", { panelId: id, detached: false }).catch(() => {});
}
