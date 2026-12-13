import { useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  Circle,
  FileUp,
  FolderOpen,
  Pause,
  Play,
  Repeat,
  RotateCcw,
  SkipForward,
  Square,
} from "lucide-react";
import { canApi, isTauriRuntime } from "../api/canApi";
import { useWorkbench } from "../context/WorkbenchContext";
import type { LogFormat, ReplayStatusDto } from "../types/can";

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

export function ReplayPanel() {
  const { status, recorder, startRecording, stopRecording, setErrorMsg } = useWorkbench();

  // Recorder UI state
  const [recFormat, setRecFormat] = useState<LogFormat>("asc");
  const [recPath, setRecPath] = useState("");
  const [lastRecordedPath, setLastRecordedPath] = useState<string | null>(null);

  // Replay UI state
  const [replay, setReplay] = useState<ReplayStatusDto | null>(null);
  const [loadPath, setLoadPath] = useState("");
  const [speed, setSpeed] = useState(1.0);
  const [loopEnabled, setLoopEnabled] = useState(false);
  const [sendToBus, setSendToBus] = useState(false);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (recorder?.path) {
      setLastRecordedPath(recorder.path);
    }
  }, [recorder?.path]);

  // Poll replay progress
  useEffect(() => {
    if (!isTauriRuntime()) return;
    let cancelled = false;
    const poll = async () => {
      try {
        const st = await canApi.replayGetStatus();
        if (!cancelled) setReplay(st);
      } catch {
        // Ignore
      }
    };
    poll();
    const timer = window.setInterval(poll, replay?.playing ? 100 : 500);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [replay?.playing]);

  const handleToggleRecord = async () => {
    if (recorder?.active) {
      const st = await stopRecording();
      if (st?.path) {
        setLastRecordedPath(st.path);
        setLoadPath(st.path);
      }
    } else {
      await startRecording(recPath.trim() ? recPath.trim() : null, recFormat);
    }
  };

  const handlePickRecordPath = async () => {
    if (!isTauriRuntime()) return;
    try {
      const p = await canApi.pickRecordSavePath(recFormat);
      if (p) setRecPath(p);
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handleOpenReplayDialog = async () => {
    if (isTauriRuntime()) {
      setErrorMsg(null);
      try {
        const st = await canApi.pickAndLoadReplay();
        if (st) {
          setReplay(st);
          if (st.path) setLoadPath(st.path);
        }
      } catch (e) {
        setErrorMsg(String(e));
      }
      return;
    }
    fileInputRef.current?.click();
  };

  const handleLoadFromPath = async (targetPath: string) => {
    if (!targetPath.trim()) return;
    setErrorMsg(null);
    try {
      const st = await canApi.replayLoadFile(targetPath.trim());
      setReplay(st);
      setLoadPath(targetPath.trim());
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handleLoadLocalFile = async (file: File) => {
    setErrorMsg(null);
    try {
      const text = await file.text();
      const st = await canApi.replayLoadText(file.name, text);
      setReplay(st);
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const syncOptions = async (nextSpeed: number, nextLoop: boolean, nextBus: boolean) => {
    setSpeed(nextSpeed);
    setLoopEnabled(nextLoop);
    setSendToBus(nextBus);
    try {
      const st = await canApi.replaySetOptions(nextSpeed, nextLoop, nextBus);
      setReplay(st);
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handlePlayPause = async () => {
    setErrorMsg(null);
    try {
      if (replay?.playing) {
        setReplay(await canApi.replayPause());
      } else {
        await canApi.replaySetOptions(speed, loopEnabled, sendToBus);
        setReplay(await canApi.replayStart());
      }
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handleStop = async () => {
    try {
      setReplay(await canApi.replayStop());
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handleStep = async () => {
    setErrorMsg(null);
    try {
      await canApi.replaySetOptions(speed, loopEnabled, sendToBus);
      setReplay(await canApi.replayStep());
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handleSeek = async (idx: number) => {
    try {
      setReplay(await canApi.replaySeek(idx));
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const progressPct =
    replay && replay.totalFrames > 0
      ? Math.min(100, (replay.currentIndex / replay.totalFrames) * 100)
      : 0;

  return (
    <div className="flex h-full flex-col gap-3 overflow-auto bg-white p-3 text-xs text-slate-900 dark:bg-[#141923] dark:text-slate-100">
      {/* Section 1: Streaming Recorder */}
      <section className="rounded-lg border border-slate-300 bg-slate-50 p-3 dark:border-slate-700 dark:bg-[#1b2230]">
        <div className="mb-2 flex items-center justify-between">
          <div className="flex items-center gap-2 font-semibold text-slate-900 dark:text-white">
            <Circle
              className={`h-3.5 w-3.5 ${
                recorder?.active
                  ? "animate-pulse fill-rose-500 text-rose-500"
                  : "text-slate-400"
              }`}
            />
            流式无阻塞录制（独立 I/O 线程写入）
          </div>
          <span className="text-[0.75rem] text-slate-600 dark:text-slate-300">
            支持 Vector .asc / .csv / 高速二进制 .zlog
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <select
            value={recFormat}
            disabled={recorder?.active}
            onChange={(e) => setRecFormat(e.target.value as LogFormat)}
            className="rounded border border-slate-300 bg-white px-2 py-1 text-xs disabled:opacity-50 dark:border-slate-600 dark:bg-[#141923]"
          >
            <option value="asc">Vector ASCII (.asc)</option>
            <option value="csv">通用表格 (.csv)</option>
            <option value="zlog">高性能二进制 (.zlog)</option>
          </select>

          <input
            type="text"
            disabled={recorder?.active}
            placeholder={`输出路径（留空自动生成 recordings/capture_*.${recFormat}）`}
            value={recPath}
            onChange={(e) => setRecPath(e.target.value)}
            className="min-w-[220px] flex-1 rounded border border-slate-300 bg-white px-2.5 py-1 font-mono-code text-xs outline-none focus:border-sky-500 disabled:opacity-50 dark:border-slate-600 dark:bg-[#141923]"
          />

          <button
            type="button"
            disabled={recorder?.active}
            onClick={handlePickRecordPath}
            className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2.5 py-1 text-xs font-medium text-slate-800 hover:bg-slate-200 disabled:opacity-50 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100"
            title="弹出系统保存对话框选择录制文件路径"
          >
            <FolderOpen className="h-3.5 w-3.5" />
            浏览...
          </button>

          <button
            type="button"
            onClick={handleToggleRecord}
            className={`inline-flex items-center gap-1.5 rounded px-3 py-1 text-xs font-semibold text-white ${
              recorder?.active
                ? "bg-rose-600 hover:bg-rose-500"
                : "bg-emerald-600 hover:bg-emerald-500"
            }`}
          >
            {recorder?.active ? (
              <>
                <Square className="h-3 w-3 fill-current" />
                停止录制
              </>
            ) : (
              <>
                <Circle className="h-3 w-3 fill-current" />
                开始录制
              </>
            )}
          </button>
        </div>

        {/* Recorder Live Stats */}
        <div className="mt-2.5 flex flex-wrap items-center gap-3 rounded border border-slate-300/80 bg-white px-2.5 py-1.5 font-mono-code text-[0.75rem] dark:border-slate-700 dark:bg-[#141923]">
          <span>
            状态:{" "}
            <strong
              className={
                recorder?.active
                  ? "text-rose-600 dark:text-rose-400"
                  : "text-slate-600 dark:text-slate-300"
              }
            >
              {recorder?.active ? "REC 录制中" : "空闲"}
            </strong>
          </span>
          <span>
            已写帧: <strong>{(recorder?.framesWritten ?? 0).toLocaleString()}</strong>
          </span>
          <span>
            体积: <strong>{formatBytes(recorder?.bytesWritten ?? 0)}</strong>
          </span>
          <span
            className={
              (recorder?.droppedFrames ?? 0) > 0
                ? "font-bold text-amber-600 dark:text-amber-300"
                : "text-emerald-700 dark:text-emerald-300"
            }
          >
            丢帧: {recorder?.droppedFrames ?? 0}
          </span>
          {lastRecordedPath && (
            <span className="truncate text-slate-600 dark:text-slate-300">
              文件: {lastRecordedPath}
            </span>
          )}
          {!recorder?.active && lastRecordedPath && (
            <button
              type="button"
              onClick={() => handleLoadFromPath(lastRecordedPath)}
              className="ml-auto rounded bg-sky-600 px-2 py-0.5 font-sans text-[0.75rem] font-medium text-white hover:bg-sky-500"
            >
              载入到下方回放
            </button>
          )}
        </div>
      </section>

      {/* Section 2: Offline / Physical Bus Replay */}
      <section className="flex flex-1 flex-col rounded-lg border border-slate-300 bg-slate-50 p-3 dark:border-slate-700 dark:bg-[#1b2230]">
        <div className="mb-2 flex items-center justify-between">
          <div className="flex items-center gap-2 font-semibold text-slate-900 dark:text-white">
            <Play className="h-3.5 w-3.5 text-sky-600 dark:text-sky-400" />
            日志回放引擎（离线注入监控/曲线 或 物理总线重放）
          </div>
          {replay?.loaded && (
            <span className="rounded bg-sky-500/20 px-2 py-0.5 font-mono-code text-[0.75rem] font-semibold text-sky-800 dark:text-sky-300">
              {replay.format?.toUpperCase()} · {replay.totalFrames.toLocaleString()} 帧 ·{" "}
              {replay.durationSec.toFixed(2)}s
            </span>
          )}
        </div>

        {/* File Load Controls */}
        <div className="flex flex-wrap items-center gap-2">
          <input
            ref={fileInputRef}
            type="file"
            accept=".asc,.csv,.txt"
            className="hidden"
            onChange={(e) => {
              const f = e.target.files?.[0];
              if (f) handleLoadLocalFile(f);
              e.target.value = "";
            }}
          />
          <button
            type="button"
            onClick={handleOpenReplayDialog}
            className="inline-flex items-center gap-1 rounded bg-sky-600 px-2.5 py-1 text-xs font-medium text-white hover:bg-sky-500"
            title="使用系统文件对话框直接打开 .asc / .csv / 二进制 .zlog 日志"
          >
            <FileUp className="h-3.5 w-3.5" />
            打开日志 (.asc / .csv / .zlog)
          </button>

          <input
            type="text"
            placeholder="或输入本地日志路径（支持 .asc / .csv / .zlog）"
            value={loadPath}
            onChange={(e) => setLoadPath(e.target.value)}
            className="min-w-[220px] flex-1 rounded border border-slate-300 bg-white px-2.5 py-1 font-mono-code text-xs outline-none focus:border-sky-500 dark:border-slate-600 dark:bg-[#141923]"
          />

          <button
            type="button"
            onClick={() => handleLoadFromPath(loadPath)}
            disabled={!loadPath.trim()}
            className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2.5 py-1 text-xs font-medium text-slate-800 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100"
          >
            <FolderOpen className="h-3.5 w-3.5" />
            按路径加载
          </button>
        </div>

        {/* Mode + Speed Options */}
        <div className="mt-3 flex flex-wrap items-center gap-3">
          <div className="flex overflow-hidden rounded border border-slate-300 dark:border-slate-600">
            <button
              type="button"
              onClick={() => syncOptions(speed, loopEnabled, false)}
              className={`px-2.5 py-1 text-[0.75rem] font-medium ${
                !sendToBus
                  ? "bg-teal-600 text-white"
                  : "bg-white text-slate-800 hover:bg-slate-200 dark:bg-[#253044] dark:text-slate-200"
              }`}
            >
              离线注入（监控 + 曲线）
            </button>
            <button
              type="button"
              onClick={() => syncOptions(speed, loopEnabled, true)}
              className={`px-2.5 py-1 text-[0.75rem] font-medium ${
                sendToBus
                  ? "bg-amber-600 text-white"
                  : "bg-white text-slate-800 hover:bg-slate-200 dark:bg-[#253044] dark:text-slate-200"
              }`}
            >
              重放至物理 CAN 总线
            </button>
          </div>

          <label className="flex items-center gap-1.5">
            <span className="text-slate-700 dark:text-slate-200">倍速:</span>
            <select
              value={speed}
              onChange={(e) => syncOptions(Number(e.target.value), loopEnabled, sendToBus)}
              className="rounded border border-slate-300 bg-white px-2 py-1 font-mono-code text-xs dark:border-slate-600 dark:bg-[#141923]"
            >
              <option value={0.1}>0.1x 慢放</option>
              <option value={0.25}>0.25x</option>
              <option value={0.5}>0.5x</option>
              <option value={1}>1.0x 原速</option>
              <option value={2}>2.0x</option>
              <option value={5}>5.0x</option>
              <option value={10}>10.0x</option>
              <option value={0}>0x 极速全量导入</option>
            </select>
          </label>

          <label className="flex cursor-pointer items-center gap-1.5">
            <input
              type="checkbox"
              checked={loopEnabled}
              onChange={(e) => syncOptions(speed, e.target.checked, sendToBus)}
              className="accent-sky-500"
            />
            <Repeat className="h-3.5 w-3.5 text-slate-600 dark:text-slate-300" />
            循环回放
          </label>
        </div>

        {sendToBus && (
          <div className="mt-2 flex items-center gap-2 rounded border border-amber-500/50 bg-amber-500/15 px-2.5 py-1.5 text-[0.75rem] text-amber-800 dark:text-amber-200">
            <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
            物理总线重放模式将向已启动的实机/Mock 通道真实发帧；
            {!status?.running && " 当前通道尚未启动，请先启动通道。"}
          </div>
        )}

        {/* Transport & Progress Bar */}
        <div className="mt-3 rounded border border-slate-300 bg-white p-3 dark:border-slate-700 dark:bg-[#141923]">
          <div className="mb-2 flex items-center justify-between font-mono-code text-[0.75rem]">
            <span className="truncate text-slate-700 dark:text-slate-300">
              {replay?.path ?? "未加载日志文件"}
            </span>
            <span className="font-semibold text-sky-700 dark:text-sky-300">
              {(replay?.currentIndex ?? 0).toLocaleString()} /{" "}
              {(replay?.totalFrames ?? 0).toLocaleString()} ({progressPct.toFixed(1)}%)
            </span>
          </div>

          <input
            type="range"
            min={0}
            max={Math.max(1, replay?.totalFrames ?? 1)}
            value={replay?.currentIndex ?? 0}
            disabled={!replay?.loaded}
            onChange={(e) => handleSeek(Number(e.target.value))}
            className="w-full accent-sky-500 disabled:opacity-40"
          />

          <div className="mt-2.5 flex items-center gap-2">
            <button
              type="button"
              disabled={!replay?.loaded || (sendToBus && !status?.running)}
              onClick={handlePlayPause}
              className={`inline-flex items-center gap-1.5 rounded px-3 py-1 text-xs font-semibold text-white disabled:opacity-40 ${
                replay?.playing
                  ? "bg-amber-600 hover:bg-amber-500"
                  : "bg-emerald-600 hover:bg-emerald-500"
              }`}
            >
              {replay?.playing ? (
                <>
                  <Pause className="h-3.5 w-3.5" />
                  暂停
                </>
              ) : (
                <>
                  <Play className="h-3.5 w-3.5 fill-current" />
                  开始回放
                </>
              )}
            </button>

            <button
              type="button"
              disabled={!replay?.loaded || replay?.playing}
              onClick={handleStep}
              className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2.5 py-1 text-xs text-slate-800 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100"
              title="逐帧步进 1 帧"
            >
              <SkipForward className="h-3.5 w-3.5" />
              单步 +1
            </button>

            <button
              type="button"
              disabled={!replay?.loaded}
              onClick={handleStop}
              className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2.5 py-1 text-xs text-slate-800 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-600 dark:bg-[#253044] dark:text-slate-100"
            >
              <RotateCcw className="h-3.5 w-3.5" />
              复位起点
            </button>

            {replay?.lastError && (
              <span className="ml-auto text-[0.75rem] font-medium text-rose-600 dark:text-rose-400">
                {replay.lastError}
              </span>
            )}
          </div>
        </div>
      </section>
    </div>
  );
}
