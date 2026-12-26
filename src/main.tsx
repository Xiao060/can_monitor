import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import "./index.css";

// Suppress default WebView navigation context menu ("Back / Forward / Stop / Reload")
// across main & detached windows while preserving native copy/paste on editable inputs and selected text.
window.addEventListener("contextmenu", (ev) => {
  if (ev.defaultPrevented) return;
  const target = ev.target;
  if (target instanceof HTMLElement) {
    if (target.isContentEditable) return;
    if (target instanceof HTMLTextAreaElement) return;
    if (
      target instanceof HTMLInputElement &&
      !["checkbox", "radio", "range", "button", "submit", "reset", "file", "color"].includes(
        target.type,
      )
    ) {
      return;
    }
  }
  const selected = window.getSelection()?.toString();
  if (selected && selected.trim().length > 0) return;
  ev.preventDefault();
});

class RootErrorBoundary extends React.Component<
  { children: React.ReactNode },
  { error: Error | null }
> {
  state: { error: Error | null } = { error: null };

  static getDerivedStateFromError(error: Error) {
    return { error };
  }

  render() {
    if (this.state.error) {
      return (
        <div className="flex h-screen w-screen flex-col items-center justify-center bg-[#0d1117] p-6 font-mono text-xs text-rose-400">
          <div className="max-w-xl rounded border border-rose-500/40 bg-rose-950/30 p-4">
            <div className="mb-2 text-sm font-bold text-rose-300">前端渲染异常</div>
            <pre className="whitespace-pre-wrap break-all">{this.state.error.stack ?? String(this.state.error)}</pre>
          </div>
        </div>
      );
    }
    return this.props.children;
  }
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <RootErrorBoundary>
      <App />
    </RootErrorBoundary>
  </React.StrictMode>
);
