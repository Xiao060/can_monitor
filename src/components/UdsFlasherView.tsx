import { useEffect, useMemo, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  AlertTriangle,
  CheckCircle2,
  Cpu,
  Download,
  FileCode2,
  FlaskConical,
  FolderOpen,
  KeyRound,
  Play,
  Save,
  ShieldCheck,
  Square,
  Trash2,
  Upload,
  XCircle,
  Zap,
} from "lucide-react";
import { canApi, isTauriRuntime } from "../api/canApi";
import { fmtHex, parseHexBytes } from "../data/udsServices";
import type {
  ChecksumPayloadMode,
  EraseMode,
  FirmwareImageSummaryDto,
  IsoTpConfig,
  SecurityAlgo,
  SeedKeyProviderConfig,
  UdsFlashConfig,
  UdsFlashStatusDto,
} from "../types/can";

interface UdsFlasherViewProps {
  isoCfg: IsoTpConfig;
  funcTxId: number;
  virtualEcu: boolean;
  onEnableVirtualEcu: () => Promise<void>;
  onError: (msg: string | null) => void;
}

const EMPTY_STATUS: UdsFlashStatusDto = {
  state: "idle",
  phase: "就绪",
  currentSegment: 0,
  totalSegments: 0,
  currentBlock: 0,
  totalBlocks: 0,
  bytesSent: 0,
  totalBytes: 0,
  progressPct: 0,
  speedKbps: 0,
  elapsedMs: 0,
  etaMs: null,
  error: null,
  steps: [],
};

function formatBytes(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${bytes} B`;
}

function formatDurationMs(ms: number | null): string {
  if (ms === null || !Number.isFinite(ms)) return "--";
  if (ms < 1000) return `${Math.round(ms)} ms`;
  return `${(ms / 1000).toFixed(1)} s`;
}

function parseHexU16(raw: string, fallback: number): number {
  const n = parseInt(raw.trim().replace(/^0x/i, ""), 16);
  return Number.isNaN(n) ? fallback : n & 0xffff;
}

function parseHexU8(raw: string, fallback: number): number {
  const n = parseInt(raw.trim().replace(/^0x/i, ""), 16);
  return Number.isNaN(n) ? fallback : n & 0xff;
}

function parseHexU32(raw: string, fallback: number): number {
  const n = parseInt(raw.trim().replace(/^0x/i, ""), 16);
  return Number.isNaN(n) ? fallback : n >>> 0;
}

interface FlashProfileState {
  binBaseAddrHex: string;
  enterExtendedSession: boolean;
  checkPreconditions: boolean;
  preconditionRidHex: string;
  disableDtc: boolean;
  disableDtcFunctional: boolean;
  disableComm: boolean;
  disableCommFunctional: boolean;
  disableCommTypeHex: string;
  keepTesterPresent: boolean;
  testerPresentIntervalMs: number;
  enterProgrammingSession: boolean;
  programmingDelayMs: number;
  securityUnlock: boolean;
  securityLevelHex: string;
  seedKeyKind: "builtin" | "nativeLib" | "externalCommand";
  builtinAlgo: SecurityAlgo;
  builtinMaskHex: string;
  nativeLibPath: string;
  nativeVariant: string;
  nativeOptions: string;
  externalCommand: string;
  writeFingerprint: boolean;
  fingerprintDidHex: string;
  fingerprintMode: "ascii" | "hex";
  fingerprintValue: string;
  dataFormatIdHex: string;
  alfidHex: string;
  maxBlockOverride: number;
  maxBlockIncludesHeader: boolean;
  eraseEnabled: boolean;
  eraseRidHex: string;
  eraseMode: EraseMode;
  eraseIncludeAlfid: boolean;
  eraseCustomHex: string;
  verifyChecksumEnabled: boolean;
  verifyChecksumRidHex: string;
  verifyChecksumMode: ChecksumPayloadMode;
  verifyChecksumCustomHex: string;
  checkDependenciesEnabled: boolean;
  checkDependenciesRidHex: string;
  ecuResetEnabled: boolean;
  ecuResetSubHex: string;
  ecuResetDelayMs: number;
  restoreCommAndDtc: boolean;
  clearDtcAfterFlash: boolean;
}

const DEFAULT_PROFILE: FlashProfileState = {
  binBaseAddrHex: "08008000",
  enterExtendedSession: true,
  checkPreconditions: false,
  preconditionRidHex: "0203",
  disableDtc: true,
  disableDtcFunctional: false,
  disableComm: true,
  disableCommFunctional: false,
  disableCommTypeHex: "01",
  keepTesterPresent: true,
  testerPresentIntervalMs: 2000,
  enterProgrammingSession: true,
  programmingDelayMs: 50,
  securityUnlock: true,
  securityLevelHex: "01",
  seedKeyKind: "builtin",
  builtinAlgo: "xorMask",
  builtinMaskHex: "A55AC33C",
  nativeLibPath: "",
  nativeVariant: "",
  nativeOptions: "",
  externalCommand: "python3 seed_key.py",
  writeFingerprint: true,
  fingerprintDidHex: "F184",
  fingerprintMode: "ascii",
  fingerprintValue: "20261224CANMON",
  dataFormatIdHex: "00",
  alfidHex: "44",
  maxBlockOverride: 0,
  maxBlockIncludesHeader: true,
  eraseEnabled: true,
  eraseRidHex: "FF00",
  eraseMode: "perSegment",
  eraseIncludeAlfid: true,
  eraseCustomHex: "",
  verifyChecksumEnabled: true,
  verifyChecksumRidHex: "0202",
  verifyChecksumMode: "crc32Be",
  verifyChecksumCustomHex: "",
  checkDependenciesEnabled: true,
  checkDependenciesRidHex: "FF01",
  ecuResetEnabled: true,
  ecuResetSubHex: "01",
  ecuResetDelayMs: 200,
  restoreCommAndDtc: false,
  clearDtcAfterFlash: false,
};

export function UdsFlasherView({
  isoCfg,
  funcTxId,
  virtualEcu,
  onEnableVirtualEcu,
  onError,
}: UdsFlasherViewProps) {
  const [profile, setProfile] = useState<FlashProfileState>(DEFAULT_PROFILE);
  const [appImg, setAppImg] = useState<FirmwareImageSummaryDto | null>(null);
  const [driverImg, setDriverImg] = useState<FirmwareImageSummaryDto | null>(null);
  const [selectedSegs, setSelectedSegs] = useState<Set<number>>(() => new Set());
  const [flashStatus, setFlashStatus] = useState<UdsFlashStatusDto>(EMPTY_STATUS);

  // Seed-Key quick tester
  const [testSeedHex, setTestSeedHex] = useState("11 22 33 44");
  const [testKeyResult, setTestKeyResult] = useState<string | null>(null);
  const [testingKey, setTestingKey] = useState(false);

  const isRunning = flashStatus.state === "running";

  // Sync existing flash status + subscribe to live backend progress events
  useEffect(() => {
    if (!isTauriRuntime()) return;
    canApi.udsFlashGetStatus().then(setFlashStatus).catch(() => {});

    let unlisten: (() => void) | null = null;
    listen<UdsFlashStatusDto>("can-monitor:uds-flash-progress", (ev) => {
      setFlashStatus(ev.payload);
    }).then((fn) => {
      unlisten = fn;
    });

    return () => {
      unlisten?.();
    };
  }, []);

  // Poll gently while running as fallback across standalone windows
  useEffect(() => {
    if (!isTauriRuntime() || !isRunning) return;
    const t = window.setInterval(() => {
      canApi.udsFlashGetStatus().then(setFlashStatus).catch(() => {});
    }, 250);
    return () => window.clearInterval(t);
  }, [isRunning]);

  const updateProfile = <K extends keyof FlashProfileState>(
    key: K,
    val: FlashProfileState[K],
  ) => {
    setProfile((prev) => ({ ...prev, [key]: val }));
  };

  const applyLoadedAppImage = (img: FirmwareImageSummaryDto) => {
    setAppImg(img);
    setSelectedSegs(new Set(img.segments.map((s) => s.index)));
    // Auto-populate VBF metadata (DFI / Erase mode)
    if (img.format === "vbf") {
      setProfile((prev) => ({
        ...prev,
        dataFormatIdHex: img.dataFormatId.toString(16).toUpperCase().padStart(2, "0"),
        eraseMode: img.vbfEraseRanges.length > 0 ? "vbfRanges" : prev.eraseMode,
      }));
    }
  };

  const handlePickAppFirmware = async () => {
    onError(null);
    try {
      const baseAddr = parseHexU32(profile.binBaseAddrHex, 0x08008000);
      const img = await canApi.udsFlashPickFirmware(baseAddr);
      if (img) applyLoadedAppImage(img);
    } catch (e) {
      onError(String(e));
    }
  };

  const handleLoadDemoFirmware = async () => {
    onError(null);
    try {
      const img = await canApi.udsFlashLoadDemoFirmware();
      applyLoadedAppImage(img);
      if (!virtualEcu) {
        await onEnableVirtualEcu();
      }
    } catch (e) {
      onError(String(e));
    }
  };

  const handlePickDriverFirmware = async () => {
    onError(null);
    try {
      const img = await canApi.udsFlashPickFirmware(0x20000000);
      if (img) setDriverImg(img);
    } catch (e) {
      onError(String(e));
    }
  };

  const handlePickSeedKeyLib = async () => {
    onError(null);
    try {
      const path = await canApi.udsFlashPickSeedKeyLib();
      if (path) {
        setProfile((prev) => ({
          ...prev,
          seedKeyKind: "nativeLib",
          nativeLibPath: path,
        }));
      }
    } catch (e) {
      onError(String(e));
    }
  };

  const buildSeedKeyProvider = (): SeedKeyProviderConfig => {
    if (profile.seedKeyKind === "nativeLib") {
      return {
        kind: "nativeLib",
        libPath: profile.nativeLibPath.trim(),
        variant: profile.nativeVariant.trim(),
        options: profile.nativeOptions.trim(),
      };
    }
    if (profile.seedKeyKind === "externalCommand") {
      return {
        kind: "externalCommand",
        command: profile.externalCommand.trim(),
      };
    }
    return {
      kind: "builtin",
      algo: profile.builtinAlgo,
      mask: parseHexU32(profile.builtinMaskHex, 0xa55ac33c),
    };
  };

  const handleTestSeedKey = async () => {
    onError(null);
    const seed = parseHexBytes(testSeedHex);
    if (!seed || seed.length === 0) {
      onError("请输入有效的十六进制测试 Seed（如 11 22 33 44）");
      return;
    }
    setTestingKey(true);
    setTestKeyResult(null);
    try {
      const lvl = parseHexU8(profile.securityLevelHex, 0x01);
      const key = await canApi.udsFlashTestSeedKey(buildSeedKeyProvider(), seed, lvl);
      setTestKeyResult(fmtHex(key));
    } catch (e) {
      onError(String(e));
    } finally {
      setTestingKey(false);
    }
  };

  const handleSaveProfile = async () => {
    onError(null);
    try {
      await canApi.saveJsonDialog(
        "uds_flash_profile.json",
        JSON.stringify(profile, null, 2),
      );
    } catch (e) {
      onError(String(e));
    }
  };

  const handleLoadProfile = async () => {
    onError(null);
    try {
      const raw = await canApi.openJsonDialog();
      if (!raw) return;
      const parsed = JSON.parse(raw) as Partial<FlashProfileState>;
      setProfile((prev) => ({ ...prev, ...parsed }));
    } catch (e) {
      onError(`加载刷写方案 JSON 失败: ${String(e)}`);
    }
  };

  const handleStartFlash = async () => {
    onError(null);
    if (!appImg) {
      onError("请先加载目标应用固件（或点击「示例固件」配合模拟 ECU 测试）");
      return;
    }
    const segList = Array.from(selectedSegs).sort((a, b) => a - b);
    if (segList.length === 0) {
      onError("请至少勾选一个固件内存段");
      return;
    }

    let fingerprintData: number[] = [];
    if (profile.writeFingerprint) {
      if (profile.fingerprintMode === "ascii") {
        fingerprintData = Array.from(new TextEncoder().encode(profile.fingerprintValue));
      } else {
        const parsed = parseHexBytes(profile.fingerprintValue);
        if (!parsed) {
          onError("刷写指纹 Hex 格式无效");
          return;
        }
        fingerprintData = parsed;
      }
    }

    const eraseCustom = profile.eraseCustomHex.trim()
      ? (parseHexBytes(profile.eraseCustomHex) ?? [])
      : [];
    const chkCustom = profile.verifyChecksumCustomHex.trim()
      ? (parseHexBytes(profile.verifyChecksumCustomHex) ?? [])
      : [];

    const cfg: UdsFlashConfig = {
      channel: isoCfg.channel,
      txId: isoCfg.txId,
      funcTxId,
      rxId: isoCfg.rxId,
      isExtended: isoCfg.isExtended,
      isFd: isoCfg.isFd,
      isBrs: isoCfg.isBrs,
      txDl: isoCfg.txDl,
      padEnabled: isoCfg.padEnabled,
      padByte: isoCfg.padByte,
      blockSize: isoCfg.blockSize,
      stMin: isoCfg.stMin,
      p2Ms: Math.max(isoCfg.p2Ms, 200),
      p2StarMs: Math.max(isoCfg.p2StarMs, 2000),
      nCrMs: isoCfg.nCrMs,

      driverImageId: driverImg?.imageId ?? null,
      appImageId: appImg.imageId,
      selectedSegments: segList,

      enterExtendedSession: profile.enterExtendedSession,
      checkPreconditions: profile.checkPreconditions,
      preconditionRid: parseHexU16(profile.preconditionRidHex, 0x0203),
      disableDtc: profile.disableDtc,
      disableDtcFunctional: profile.disableDtcFunctional,
      disableComm: profile.disableComm,
      disableCommFunctional: profile.disableCommFunctional,
      disableCommType: parseHexU8(profile.disableCommTypeHex, 0x01),
      keepTesterPresent: profile.keepTesterPresent,
      testerPresentIntervalMs: profile.testerPresentIntervalMs,

      enterProgrammingSession: profile.enterProgrammingSession,
      programmingDelayMs: profile.programmingDelayMs,
      securityUnlock: profile.securityUnlock,
      securityLevel: parseHexU8(profile.securityLevelHex, 0x01),
      seedKey: buildSeedKeyProvider(),
      writeFingerprint: profile.writeFingerprint,
      fingerprintDid: parseHexU16(profile.fingerprintDidHex, 0xf184),
      fingerprintData,

      dataFormatId: parseHexU8(profile.dataFormatIdHex, 0x00),
      addrLenFormatId: parseHexU8(profile.alfidHex, 0x44),
      maxBlockPayloadOverride: profile.maxBlockOverride,
      maxBlockIncludesHeader: profile.maxBlockIncludesHeader,
      eraseEnabled: profile.eraseEnabled,
      eraseRid: parseHexU16(profile.eraseRidHex, 0xff00),
      eraseMode: profile.eraseMode,
      eraseIncludeAlfid: profile.eraseIncludeAlfid,
      eraseCustomPayload: eraseCustom,
      verifyChecksumEnabled: profile.verifyChecksumEnabled,
      verifyChecksumRid: parseHexU16(profile.verifyChecksumRidHex, 0x0202),
      verifyChecksumMode: profile.verifyChecksumMode,
      verifyChecksumCustomPayload: chkCustom,
      checkDependenciesEnabled: profile.checkDependenciesEnabled,
      checkDependenciesRid: parseHexU16(profile.checkDependenciesRidHex, 0xff01),

      ecuResetEnabled: profile.ecuResetEnabled,
      ecuResetSub: parseHexU8(profile.ecuResetSubHex, 0x01),
      ecuResetDelayMs: profile.ecuResetDelayMs,
      restoreCommAndDtc: profile.restoreCommAndDtc,
      clearDtcAfterFlash: profile.clearDtcAfterFlash,
    };

    try {
      const st = await canApi.udsFlashStart(cfg);
      setFlashStatus(st);
    } catch (e) {
      onError(String(e));
    }
  };

  const handleCancelFlash = async () => {
    try {
      const st = await canApi.udsFlashCancel();
      setFlashStatus(st);
    } catch (e) {
      onError(String(e));
    }
  };

  const selectedBytes = useMemo(() => {
    if (!appImg) return 0;
    const appSum = appImg.segments
      .filter((s) => selectedSegs.has(s.index))
      .reduce((acc, s) => acc + s.length, 0);
    return appSum + (driverImg?.totalBytes ?? 0);
  }, [appImg, driverImg, selectedSegs]);

  const toggleSegment = (idx: number) => {
    setSelectedSegs((prev) => {
      const next = new Set(prev);
      if (next.has(idx)) next.delete(idx);
      else next.add(idx);
      return next;
    });
  };

  const stateBadge = (() => {
    switch (flashStatus.state) {
      case "running":
        return {
          text: "刷写中...",
          cls: "bg-sky-600 text-white",
          bar: "bg-sky-500",
        };
      case "succeeded":
        return {
          text: "刷写成功",
          cls: "bg-emerald-600 text-white",
          bar: "bg-emerald-500",
        };
      case "failed":
        return {
          text: "刷写失败",
          cls: "bg-rose-600 text-white",
          bar: "bg-rose-500",
        };
      case "cancelled":
        return {
          text: "已中止",
          cls: "bg-amber-600 text-white",
          bar: "bg-amber-500",
        };
      default:
        return {
          text: "就绪",
          cls: "bg-slate-500/20 text-slate-700 dark:text-slate-300",
          bar: "bg-sky-500",
        };
    }
  })();

  return (
    <div className="flex min-h-0 flex-1 overflow-hidden">
      {/* Left Configuration Column */}
      <div className="flex w-[56%] min-w-[440px] flex-col gap-2.5 overflow-y-auto border-r border-slate-300 bg-slate-50/60 p-3 dark:border-slate-700 dark:bg-[#141923]">
        {/* Card 1: Firmware Images (App + Optional Flash Driver) */}
        <section className="rounded-md border border-slate-300 bg-white p-2.5 dark:border-slate-700 dark:bg-[#1b2230]">
          <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
            <span className="flex items-center gap-1.5 font-semibold text-slate-900 dark:text-white">
              <FileCode2 className="h-3.5 w-3.5 text-sky-500" />
              1. 固件镜像（Intel HEX / S19 / VBF / BIN）
            </span>
            <div className="flex flex-wrap items-center gap-1.5">
              <label className="flex items-center gap-1 font-mono-code text-[0.72rem] text-slate-600 dark:text-slate-300">
                <span className="font-sans">BIN基址:0x</span>
                <input
                  value={profile.binBaseAddrHex}
                  disabled={isRunning}
                  onChange={(e) => updateProfile("binBaseAddrHex", e.target.value)}
                  className="w-20 rounded border border-slate-300 bg-white px-1.5 py-0.5 uppercase dark:border-slate-600 dark:bg-[#141923]"
                />
              </label>
              <button
                type="button"
                disabled={isRunning}
                onClick={handlePickAppFirmware}
                className="inline-flex items-center gap-1 rounded bg-sky-600 px-2.5 py-1 font-medium text-white hover:bg-sky-500 disabled:opacity-40"
              >
                <FolderOpen className="h-3 w-3" />
                选择应用固件
              </button>
              <button
                type="button"
                disabled={isRunning}
                onClick={handleLoadDemoFirmware}
                className="inline-flex items-center gap-1 rounded border border-teal-500/60 bg-teal-500/15 px-2 py-1 font-medium text-teal-800 hover:bg-teal-500/25 disabled:opacity-40 dark:text-teal-200"
                title="加载内置 12 KB 双段示例 HEX 并自动开启模拟 ECU，一键演练完整刷写"
              >
                <FlaskConical className="h-3 w-3" />
                示例固件 (模拟演练)
              </button>
            </div>
          </div>

          {appImg ? (
            <div className="space-y-2">
              <div className="flex flex-wrap items-center justify-between gap-2 rounded border border-slate-200 bg-slate-50 px-2.5 py-1.5 text-[0.75rem] dark:border-slate-700 dark:bg-[#141923]">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="rounded bg-sky-500/20 px-1.5 py-0.5 font-semibold text-sky-800 dark:text-sky-200">
                    {appImg.formatLabel}
                  </span>
                  <span className="font-mono-code font-semibold text-slate-900 dark:text-white">
                    {appImg.fileName}
                  </span>
                  <span className="font-mono-code text-slate-600 dark:text-slate-300">
                    {formatBytes(appImg.totalBytes)} · {appImg.segments.length} 段 · CRC32=
                    {appImg.totalCrc32Hex}
                  </span>
                  {appImg.swPartNumber && (
                    <span className="text-slate-500 dark:text-slate-400">
                      PN: {appImg.swPartNumber}
                    </span>
                  )}
                  {appImg.entryPointHex && (
                    <span className="font-mono-code text-slate-500 dark:text-slate-400">
                      Entry: {appImg.entryPointHex}
                    </span>
                  )}
                </div>
                <button
                  type="button"
                  disabled={isRunning}
                  onClick={() => {
                    canApi.udsFlashRemoveFirmware(appImg.imageId).catch(() => {});
                    setAppImg(null);
                    setSelectedSegs(new Set());
                  }}
                  className="rounded p-1 text-slate-500 hover:bg-rose-500/20 hover:text-rose-500 disabled:opacity-40"
                  title="移除当前固件"
                >
                  <Trash2 className="h-3.5 w-3.5" />
                </button>
              </div>

              {/* Segment Checklist Table */}
              <div className="max-h-36 overflow-y-auto rounded border border-slate-200 dark:border-slate-700">
                <table className="w-full border-collapse font-mono-code text-[0.72rem]">
                  <thead className="sticky top-0 bg-slate-100 text-left font-sans text-slate-600 dark:bg-[#171d29] dark:text-slate-300">
                    <tr>
                      <th className="w-8 px-2 py-1">选</th>
                      <th className="px-2 py-1">段号</th>
                      <th className="px-2 py-1">起始地址</th>
                      <th className="px-2 py-1">大小</th>
                      <th className="px-2 py-1">CRC-32</th>
                      <th className="px-2 py-1">CRC-16</th>
                    </tr>
                  </thead>
                  <tbody>
                    {appImg.segments.map((seg) => (
                      <tr
                        key={seg.index}
                        className="border-t border-slate-200 hover:bg-slate-50 dark:border-slate-800 dark:hover:bg-[#202838]"
                      >
                        <td className="px-2 py-1">
                          <input
                            type="checkbox"
                            disabled={isRunning}
                            checked={selectedSegs.has(seg.index)}
                            onChange={() => toggleSegment(seg.index)}
                          />
                        </td>
                        <td className="px-2 py-1">#{seg.index + 1}</td>
                        <td className="px-2 py-1 text-sky-700 dark:text-sky-300">
                          {seg.addressHex}
                        </td>
                        <td className="px-2 py-1">
                          {seg.length.toLocaleString()} B ({formatBytes(seg.length)})
                        </td>
                        <td className="px-2 py-1">{seg.crc32Hex}</td>
                        <td className="px-2 py-1 text-slate-500 dark:text-slate-400">
                          {seg.crc16Hex}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>
          ) : (
            <div className="rounded border border-dashed border-slate-300 py-4 text-center text-slate-500 dark:border-slate-600 dark:text-slate-400">
              尚未加载固件。支持 Intel HEX、Motorola S19/S28/S37、VBF 与 Raw BIN。
            </div>
          )}

          {/* Optional Flash Driver Row */}
          <div className="mt-2 flex flex-wrap items-center justify-between gap-2 border-t border-slate-200 pt-2 text-[0.75rem] dark:border-slate-700">
            <div className="flex items-center gap-1.5 text-slate-700 dark:text-slate-300">
              <Cpu className="h-3.5 w-3.5 text-amber-500" />
              <span>Flash Driver（可选，先下载至 RAM，不擦除 Flash）:</span>
              {driverImg ? (
                <span className="font-mono-code font-medium text-amber-700 dark:text-amber-300">
                  {driverImg.fileName} ({formatBytes(driverImg.totalBytes)})
                </span>
              ) : (
                <span className="text-slate-400">未配置</span>
              )}
            </div>
            <div className="flex items-center gap-1.5">
              <button
                type="button"
                disabled={isRunning}
                onClick={handlePickDriverFirmware}
                className="rounded border border-slate-300 bg-white px-2 py-0.5 hover:bg-slate-100 disabled:opacity-40 dark:border-slate-600 dark:bg-[#253044]"
              >
                选择 Driver
              </button>
              {driverImg && (
                <button
                  type="button"
                  disabled={isRunning}
                  onClick={() => {
                    canApi.udsFlashRemoveFirmware(driverImg.imageId).catch(() => {});
                    setDriverImg(null);
                  }}
                  className="rounded border border-rose-400/50 px-1.5 py-0.5 text-rose-600 hover:bg-rose-500/15 disabled:opacity-40 dark:text-rose-300"
                >
                  清除
                </button>
              )}
            </div>
          </div>
        </section>

        {/* Card 2: Security Access 0x27 Seed-Key Plugin */}
        <section className="rounded-md border border-slate-300 bg-white p-2.5 dark:border-slate-700 dark:bg-[#1b2230]">
          <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
            <label className="flex cursor-pointer items-center gap-1.5 font-semibold text-slate-900 dark:text-white">
              <input
                type="checkbox"
                disabled={isRunning}
                checked={profile.securityUnlock}
                onChange={(e) => updateProfile("securityUnlock", e.target.checked)}
                className="accent-amber-500"
              />
              <KeyRound className="h-3.5 w-3.5 text-amber-500" />
              2. 安全访问解锁 (0x27 Seed-Key 插件)
            </label>
            <label className="flex items-center gap-1 font-mono-code text-[0.75rem]">
              <span className="font-sans text-slate-600 dark:text-slate-300">请求级别 0x</span>
              <input
                value={profile.securityLevelHex}
                disabled={isRunning || !profile.securityUnlock}
                onChange={(e) => updateProfile("securityLevelHex", e.target.value)}
                className="w-12 rounded border border-slate-300 bg-white px-1.5 py-0.5 uppercase dark:border-slate-600 dark:bg-[#141923]"
                title="奇数 RequestSeed 子功能，如 01、03、11"
              />
            </label>
          </div>

          {profile.securityUnlock && (
            <div className="space-y-2">
              <div className="flex flex-wrap gap-1.5">
                {(
                  [
                    { id: "builtin", label: "内置掩码算法" },
                    { id: "nativeLib", label: "标准 GenerateKeyEx (.dll / .so)" },
                    { id: "externalCommand", label: "外部脚本 (Python / CLI)" },
                  ] as const
                ).map((opt) => (
                  <button
                    key={opt.id}
                    type="button"
                    disabled={isRunning}
                    onClick={() => updateProfile("seedKeyKind", opt.id)}
                    className={`rounded px-2.5 py-1 text-[0.75rem] font-medium ${
                      profile.seedKeyKind === opt.id
                        ? "bg-amber-600 text-white"
                        : "border border-slate-300 bg-slate-50 text-slate-700 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#141923] dark:text-slate-200"
                    }`}
                  >
                    {opt.label}
                  </button>
                ))}
              </div>

              {profile.seedKeyKind === "builtin" && (
                <div className="flex flex-wrap items-center gap-2">
                  <select
                    value={profile.builtinAlgo}
                    disabled={isRunning}
                    onChange={(e) =>
                      updateProfile("builtinAlgo", e.target.value as SecurityAlgo)
                    }
                    className="rounded border border-slate-300 bg-white px-2 py-1 text-xs dark:border-slate-600 dark:bg-[#141923]"
                  >
                    <option value="xorMask">XOR 掩码（默认匹配模拟 ECU）</option>
                    <option value="addMask">ADD 加法掩码</option>
                    <option value="bitNotXor">按位取反 + XOR</option>
                    <option value="swapXor">高低半字节交换 + XOR</option>
                  </select>
                  <label className="flex items-center gap-1 font-mono-code">
                    <span className="font-sans text-slate-600 dark:text-slate-300">Mask:0x</span>
                    <input
                      value={profile.builtinMaskHex}
                      disabled={isRunning}
                      onChange={(e) => updateProfile("builtinMaskHex", e.target.value)}
                      className="w-24 rounded border border-slate-300 bg-white px-2 py-1 uppercase dark:border-slate-600 dark:bg-[#141923]"
                    />
                  </label>
                </div>
              )}

              {profile.seedKeyKind === "nativeLib" && (
                <div className="space-y-1.5">
                  <div className="flex items-center gap-1.5">
                    <input
                      value={profile.nativeLibPath}
                      disabled={isRunning}
                      onChange={(e) => updateProfile("nativeLibPath", e.target.value)}
                      placeholder="选择导出了 GenerateKeyEx / GenerateKeyExOpt 的 .dll 或 .so 路径"
                      className="min-w-0 flex-1 rounded border border-slate-300 bg-white px-2 py-1 font-mono-code text-xs dark:border-slate-600 dark:bg-[#141923]"
                    />
                    <button
                      type="button"
                      disabled={isRunning}
                      onClick={handlePickSeedKeyLib}
                      className="inline-flex shrink-0 items-center gap-1 rounded border border-slate-300 bg-slate-50 px-2 py-1 hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044]"
                    >
                      <FolderOpen className="h-3 w-3" />
                      浏览
                    </button>
                  </div>
                  <div className="grid grid-cols-2 gap-2">
                    <input
                      value={profile.nativeVariant}
                      disabled={isRunning}
                      onChange={(e) => updateProfile("nativeVariant", e.target.value)}
                      placeholder="Variant（可选，如 ECU_Var1）"
                      className="rounded border border-slate-300 bg-white px-2 py-1 font-mono-code text-xs dark:border-slate-600 dark:bg-[#141923]"
                    />
                    <input
                      value={profile.nativeOptions}
                      disabled={isRunning}
                      onChange={(e) => updateProfile("nativeOptions", e.target.value)}
                      placeholder="Options（可选，用于 GenerateKeyExOpt）"
                      className="rounded border border-slate-300 bg-white px-2 py-1 font-mono-code text-xs dark:border-slate-600 dark:bg-[#141923]"
                    />
                  </div>
                </div>
              )}

              {profile.seedKeyKind === "externalCommand" && (
                <div className="space-y-1">
                  <input
                    value={profile.externalCommand}
                    disabled={isRunning}
                    onChange={(e) => updateProfile("externalCommand", e.target.value)}
                    placeholder='例如: python3 /path/to/keygen.py（自动传入 <level_hex> <seed_hex> 与环境变量 SEED_HEX）'
                    className="w-full rounded border border-slate-300 bg-white px-2 py-1 font-mono-code text-xs dark:border-slate-600 dark:bg-[#141923]"
                  />
                  <div className="text-[0.7rem] text-slate-500 dark:text-slate-400">
                    脚本标准输出最后一行返回十六进制 Key 字节即可（如 <code className="font-mono-code">B4 78 F0 78</code> 或 <code className="font-mono-code">B478F078</code>）。
                  </div>
                </div>
              )}

              {/* Live Seed->Key Self-Test */}
              <div className="flex flex-wrap items-center gap-2 rounded border border-slate-200 bg-slate-50 px-2 py-1.5 dark:border-slate-700 dark:bg-[#141923]">
                <span className="text-[0.72rem] text-slate-600 dark:text-slate-300">
                  算法自测 Seed:
                </span>
                <input
                  value={testSeedHex}
                  onChange={(e) => setTestSeedHex(e.target.value)}
                  className="w-36 rounded border border-slate-300 bg-white px-2 py-0.5 font-mono-code text-xs uppercase dark:border-slate-600 dark:bg-[#1b2230]"
                />
                <button
                  type="button"
                  disabled={testingKey}
                  onClick={handleTestSeedKey}
                  className="inline-flex items-center gap-1 rounded bg-slate-700 px-2 py-0.5 text-[0.72rem] font-medium text-white hover:bg-slate-600 disabled:opacity-40"
                >
                  <ShieldCheck className="h-3 w-3" />
                  测试算 Key
                </button>
                {testKeyResult && (
                  <span className="font-mono-code text-[0.75rem] font-semibold text-emerald-700 dark:text-emerald-300">
                    Key = {testKeyResult}
                  </span>
                )}
              </div>
            </div>
          )}
        </section>

        {/* Card 3: 4-Phase ISO 14229 Flash Workflow Parameters */}
        <section className="space-y-2.5 rounded-md border border-slate-300 bg-white p-2.5 dark:border-slate-700 dark:bg-[#1b2230]">
          <div className="flex items-center justify-between">
            <span className="flex items-center gap-1.5 font-semibold text-slate-900 dark:text-white">
              <Zap className="h-3.5 w-3.5 text-emerald-500" />
              3. 刷写状态机参数配置（ISO 14229）
            </span>
            <span className="font-mono-code text-[0.7rem] text-slate-500 dark:text-slate-400">
              物理 0x{isoCfg.txId.toString(16).toUpperCase()} / 功能 0x
              {funcTxId.toString(16).toUpperCase()} → 响应 0x
              {isoCfg.rxId.toString(16).toUpperCase()}
            </span>
          </div>

          {/* Phase 1 */}
          <div className="rounded border border-slate-200 bg-slate-50/80 p-2 dark:border-slate-700 dark:bg-[#141923]">
            <div className="mb-1.5 font-semibold text-slate-800 dark:text-slate-200">
              阶段 1 · 预编程准备
            </div>
            <div className="flex flex-wrap items-center gap-x-4 gap-y-1.5 text-[0.75rem]">
              <label className="flex cursor-pointer items-center gap-1">
                <input
                  type="checkbox"
                  disabled={isRunning}
                  checked={profile.enterExtendedSession}
                  onChange={(e) => updateProfile("enterExtendedSession", e.target.checked)}
                />
                扩展会话 (10 03)
              </label>

              <label className="flex cursor-pointer items-center gap-1">
                <input
                  type="checkbox"
                  disabled={isRunning}
                  checked={profile.checkPreconditions}
                  onChange={(e) => updateProfile("checkPreconditions", e.target.checked)}
                />
                检查条件 31 01
                <input
                  value={profile.preconditionRidHex}
                  disabled={isRunning || !profile.checkPreconditions}
                  onChange={(e) => updateProfile("preconditionRidHex", e.target.value)}
                  className="w-12 rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code uppercase dark:border-slate-600 dark:bg-[#1b2230]"
                />
              </label>

              <label className="flex cursor-pointer items-center gap-1">
                <input
                  type="checkbox"
                  disabled={isRunning}
                  checked={profile.disableDtc}
                  onChange={(e) => updateProfile("disableDtc", e.target.checked)}
                />
                关 DTC (85 02)
              </label>
              {profile.disableDtc && (
                <label className="flex cursor-pointer items-center gap-1 text-[0.72rem] text-amber-700 dark:text-amber-300">
                  <input
                    type="checkbox"
                    disabled={isRunning}
                    checked={profile.disableDtcFunctional}
                    onChange={(e) => updateProfile("disableDtcFunctional", e.target.checked)}
                  />
                  功能寻址
                </label>
              )}

              <label className="flex cursor-pointer items-center gap-1">
                <input
                  type="checkbox"
                  disabled={isRunning}
                  checked={profile.disableComm}
                  onChange={(e) => updateProfile("disableComm", e.target.checked)}
                />
                关通信 (28 03)
              </label>
              {profile.disableComm && (
                <>
                  <input
                    value={profile.disableCommTypeHex}
                    disabled={isRunning}
                    onChange={(e) => updateProfile("disableCommTypeHex", e.target.value)}
                    className="w-9 rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code uppercase dark:border-slate-600 dark:bg-[#1b2230]"
                    title="communicationType（01=常规报文，03=常规+网络管理）"
                  />
                  <label className="flex cursor-pointer items-center gap-1 text-[0.72rem] text-amber-700 dark:text-amber-300">
                    <input
                      type="checkbox"
                      disabled={isRunning}
                      checked={profile.disableCommFunctional}
                      onChange={(e) => updateProfile("disableCommFunctional", e.target.checked)}
                    />
                    功能寻址
                  </label>
                </>
              )}

              <label className="flex cursor-pointer items-center gap-1">
                <input
                  type="checkbox"
                  disabled={isRunning}
                  checked={profile.keepTesterPresent}
                  onChange={(e) => updateProfile("keepTesterPresent", e.target.checked)}
                />
                后台 3E 80 保活
                <input
                  type="number"
                  min={300}
                  max={10000}
                  disabled={isRunning || !profile.keepTesterPresent}
                  value={profile.testerPresentIntervalMs}
                  onChange={(e) =>
                    updateProfile("testerPresentIntervalMs", Number(e.target.value) || 2000)
                  }
                  className="w-16 rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code dark:border-slate-600 dark:bg-[#1b2230]"
                />
                ms
              </label>
            </div>
          </div>

          {/* Phase 2 */}
          <div className="rounded border border-slate-200 bg-slate-50/80 p-2 dark:border-slate-700 dark:bg-[#141923]">
            <div className="mb-1.5 font-semibold text-slate-800 dark:text-slate-200">
              阶段 2 · 编程会话与刷写指纹
            </div>
            <div className="flex flex-wrap items-center gap-x-4 gap-y-1.5 text-[0.75rem]">
              <label className="flex cursor-pointer items-center gap-1">
                <input
                  type="checkbox"
                  disabled={isRunning}
                  checked={profile.enterProgrammingSession}
                  onChange={(e) => updateProfile("enterProgrammingSession", e.target.checked)}
                />
                进入编程会话 (10 02) · 延时
                <input
                  type="number"
                  min={0}
                  max={5000}
                  disabled={isRunning || !profile.enterProgrammingSession}
                  value={profile.programmingDelayMs}
                  onChange={(e) =>
                    updateProfile("programmingDelayMs", Number(e.target.value) || 0)
                  }
                  className="w-14 rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code dark:border-slate-600 dark:bg-[#1b2230]"
                />
                ms
              </label>

              <label className="flex cursor-pointer items-center gap-1">
                <input
                  type="checkbox"
                  disabled={isRunning}
                  checked={profile.writeFingerprint}
                  onChange={(e) => updateProfile("writeFingerprint", e.target.checked)}
                />
                写指纹 2E
                <input
                  value={profile.fingerprintDidHex}
                  disabled={isRunning || !profile.writeFingerprint}
                  onChange={(e) => updateProfile("fingerprintDidHex", e.target.value)}
                  className="w-14 rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code uppercase dark:border-slate-600 dark:bg-[#1b2230]"
                />
              </label>
              {profile.writeFingerprint && (
                <div className="flex items-center gap-1">
                  <select
                    value={profile.fingerprintMode}
                    disabled={isRunning}
                    onChange={(e) =>
                      updateProfile("fingerprintMode", e.target.value as "ascii" | "hex")
                    }
                    className="rounded border border-slate-300 bg-white px-1 py-0.5 text-[0.72rem] dark:border-slate-600 dark:bg-[#1b2230]"
                  >
                    <option value="ascii">ASCII</option>
                    <option value="hex">HEX</option>
                  </select>
                  <input
                    value={profile.fingerprintValue}
                    disabled={isRunning}
                    onChange={(e) => updateProfile("fingerprintValue", e.target.value)}
                    className="w-36 rounded border border-slate-300 bg-white px-1.5 py-0.5 font-mono-code text-xs dark:border-slate-600 dark:bg-[#1b2230]"
                  />
                </div>
              )}
            </div>
          </div>

          {/* Phase 3 */}
          <div className="space-y-1.5 rounded border border-slate-200 bg-slate-50/80 p-2 text-[0.75rem] dark:border-slate-700 dark:bg-[#141923]">
            <div className="font-semibold text-slate-800 dark:text-slate-200">
              阶段 3 · 擦除、分块下载 (0x34 / 0x36 / 0x37) 与校验
            </div>

            <div className="flex flex-wrap items-center gap-x-4 gap-y-1.5">
              <label className="flex items-center gap-1 font-mono-code">
                <span className="font-sans">DFI:0x</span>
                <input
                  value={profile.dataFormatIdHex}
                  disabled={isRunning}
                  onChange={(e) => updateProfile("dataFormatIdHex", e.target.value)}
                  className="w-10 rounded border border-slate-300 bg-white px-1 py-0.5 uppercase dark:border-slate-600 dark:bg-[#1b2230]"
                />
              </label>
              <label className="flex items-center gap-1 font-mono-code">
                <span className="font-sans">ALFID:0x</span>
                <input
                  value={profile.alfidHex}
                  disabled={isRunning}
                  onChange={(e) => updateProfile("alfidHex", e.target.value)}
                  className="w-10 rounded border border-slate-300 bg-white px-1 py-0.5 uppercase dark:border-slate-600 dark:bg-[#1b2230]"
                  title="addressAndLengthFormatIdentifier，默认 44 = 4B地址 + 4B长度"
                />
              </label>
              <label className="flex items-center gap-1">
                <span>单块上限(0=跟随ECU):</span>
                <input
                  type="number"
                  min={0}
                  max={65533}
                  disabled={isRunning}
                  value={profile.maxBlockOverride}
                  onChange={(e) =>
                    updateProfile("maxBlockOverride", Number(e.target.value) || 0)
                  }
                  className="w-16 rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code dark:border-slate-600 dark:bg-[#1b2230]"
                />
                B
              </label>
              <label className="flex cursor-pointer items-center gap-1">
                <input
                  type="checkbox"
                  disabled={isRunning}
                  checked={profile.maxBlockIncludesHeader}
                  onChange={(e) => updateProfile("maxBlockIncludesHeader", e.target.checked)}
                />
                0x74 长度含 2B 头 (ISO 14229)
              </label>
            </div>

            <div className="flex flex-wrap items-center gap-x-3 gap-y-1.5 border-t border-slate-200 pt-1.5 dark:border-slate-700">
              <label className="flex cursor-pointer items-center gap-1">
                <input
                  type="checkbox"
                  disabled={isRunning}
                  checked={profile.eraseEnabled}
                  onChange={(e) => updateProfile("eraseEnabled", e.target.checked)}
                />
                擦除 31 01
                <input
                  value={profile.eraseRidHex}
                  disabled={isRunning || !profile.eraseEnabled}
                  onChange={(e) => updateProfile("eraseRidHex", e.target.value)}
                  className="w-12 rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code uppercase dark:border-slate-600 dark:bg-[#1b2230]"
                />
              </label>
              {profile.eraseEnabled && (
                <>
                  <select
                    value={profile.eraseMode}
                    disabled={isRunning}
                    onChange={(e) => updateProfile("eraseMode", e.target.value as EraseMode)}
                    className="rounded border border-slate-300 bg-white px-1.5 py-0.5 text-[0.72rem] dark:border-slate-600 dark:bg-[#1b2230]"
                  >
                    <option value="perSegment">按内存段逐段擦除</option>
                    <option value="vbfRanges">按 VBF erase 列表擦除</option>
                    <option value="onceCustom">一次性自定义参数擦除</option>
                  </select>
                  {profile.eraseMode !== "onceCustom" ? (
                    <label className="flex cursor-pointer items-center gap-1">
                      <input
                        type="checkbox"
                        disabled={isRunning}
                        checked={profile.eraseIncludeAlfid}
                        onChange={(e) => updateProfile("eraseIncludeAlfid", e.target.checked)}
                      />
                      带 ALFID 字节
                    </label>
                  ) : (
                    <input
                      value={profile.eraseCustomHex}
                      disabled={isRunning}
                      onChange={(e) => updateProfile("eraseCustomHex", e.target.value)}
                      placeholder="自定义擦除参数 Hex"
                      className="w-40 rounded border border-slate-300 bg-white px-1.5 py-0.5 font-mono-code uppercase dark:border-slate-600 dark:bg-[#1b2230]"
                    />
                  )}
                </>
              )}
            </div>

            <div className="flex flex-wrap items-center gap-x-3 gap-y-1.5 border-t border-slate-200 pt-1.5 dark:border-slate-700">
              <label className="flex cursor-pointer items-center gap-1">
                <input
                  type="checkbox"
                  disabled={isRunning}
                  checked={profile.verifyChecksumEnabled}
                  onChange={(e) => updateProfile("verifyChecksumEnabled", e.target.checked)}
                />
                段校验 31 01
                <input
                  value={profile.verifyChecksumRidHex}
                  disabled={isRunning || !profile.verifyChecksumEnabled}
                  onChange={(e) => updateProfile("verifyChecksumRidHex", e.target.value)}
                  className="w-12 rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code uppercase dark:border-slate-600 dark:bg-[#1b2230]"
                />
              </label>
              {profile.verifyChecksumEnabled && (
                <>
                  <select
                    value={profile.verifyChecksumMode}
                    disabled={isRunning}
                    onChange={(e) =>
                      updateProfile("verifyChecksumMode", e.target.value as ChecksumPayloadMode)
                    }
                    className="rounded border border-slate-300 bg-white px-1.5 py-0.5 text-[0.72rem] dark:border-slate-600 dark:bg-[#1b2230]"
                  >
                    <option value="crc32Be">附加段 CRC32 (大端)</option>
                    <option value="crc32Le">附加段 CRC32 (小端)</option>
                    <option value="crc16Be">附加段 CRC16-CCITT (大端)</option>
                    <option value="customHex">自定义校验 Hex</option>
                    <option value="none">不附加校验字节</option>
                  </select>
                  {profile.verifyChecksumMode === "customHex" && (
                    <input
                      value={profile.verifyChecksumCustomHex}
                      disabled={isRunning}
                      onChange={(e) => updateProfile("verifyChecksumCustomHex", e.target.value)}
                      placeholder="校验/签名 Hex"
                      className="w-36 rounded border border-slate-300 bg-white px-1.5 py-0.5 font-mono-code uppercase dark:border-slate-600 dark:bg-[#1b2230]"
                    />
                  )}
                </>
              )}

              <label className="flex cursor-pointer items-center gap-1">
                <input
                  type="checkbox"
                  disabled={isRunning}
                  checked={profile.checkDependenciesEnabled}
                  onChange={(e) => updateProfile("checkDependenciesEnabled", e.target.checked)}
                />
                依赖检查 31 01
                <input
                  value={profile.checkDependenciesRidHex}
                  disabled={isRunning || !profile.checkDependenciesEnabled}
                  onChange={(e) => updateProfile("checkDependenciesRidHex", e.target.value)}
                  className="w-12 rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code uppercase dark:border-slate-600 dark:bg-[#1b2230]"
                />
              </label>
            </div>
          </div>

          {/* Phase 4 */}
          <div className="rounded border border-slate-200 bg-slate-50/80 p-2 dark:border-slate-700 dark:bg-[#141923]">
            <div className="mb-1.5 font-semibold text-slate-800 dark:text-slate-200">
              阶段 4 · 后编程复位与恢复
            </div>
            <div className="flex flex-wrap items-center gap-x-4 gap-y-1.5 text-[0.75rem]">
              <label className="flex cursor-pointer items-center gap-1">
                <input
                  type="checkbox"
                  disabled={isRunning}
                  checked={profile.ecuResetEnabled}
                  onChange={(e) => updateProfile("ecuResetEnabled", e.target.checked)}
                />
                ECU 复位 11
                <input
                  value={profile.ecuResetSubHex}
                  disabled={isRunning || !profile.ecuResetEnabled}
                  onChange={(e) => updateProfile("ecuResetSubHex", e.target.value)}
                  className="w-9 rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code uppercase dark:border-slate-600 dark:bg-[#1b2230]"
                />
                · 延时
                <input
                  type="number"
                  min={0}
                  max={5000}
                  disabled={isRunning || !profile.ecuResetEnabled}
                  value={profile.ecuResetDelayMs}
                  onChange={(e) =>
                    updateProfile("ecuResetDelayMs", Number(e.target.value) || 0)
                  }
                  className="w-14 rounded border border-slate-300 bg-white px-1 py-0.5 font-mono-code dark:border-slate-600 dark:bg-[#1b2230]"
                />
                ms
              </label>
              <label className="flex cursor-pointer items-center gap-1">
                <input
                  type="checkbox"
                  disabled={isRunning}
                  checked={profile.restoreCommAndDtc}
                  onChange={(e) => updateProfile("restoreCommAndDtc", e.target.checked)}
                />
                恢复通信与 DTC (28 00 / 85 01)
              </label>
              <label className="flex cursor-pointer items-center gap-1">
                <input
                  type="checkbox"
                  disabled={isRunning}
                  checked={profile.clearDtcAfterFlash}
                  onChange={(e) => updateProfile("clearDtcAfterFlash", e.target.checked)}
                />
                清故障码 (14 FF FF FF)
              </label>
            </div>
          </div>
        </section>
      </div>

      {/* Right Execution & Telemetry Column */}
      <div className="flex min-w-0 flex-1 flex-col bg-white dark:bg-[#141923]">
        {/* Action Bar */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-300 bg-slate-100 px-3 py-2 dark:border-slate-700 dark:bg-[#1b2230]">
          <div className="flex items-center gap-2">
            {!isRunning ? (
              <button
                type="button"
                disabled={!appImg || selectedSegs.size === 0}
                onClick={handleStartFlash}
                className="inline-flex items-center gap-1.5 rounded bg-emerald-600 px-3.5 py-1.5 font-semibold text-white shadow-sm hover:bg-emerald-500 disabled:opacity-40"
              >
                <Play className="h-3.5 w-3.5 fill-current" />
                开始刷写 ({formatBytes(selectedBytes)})
              </button>
            ) : (
              <button
                type="button"
                onClick={handleCancelFlash}
                className="inline-flex items-center gap-1.5 rounded bg-rose-600 px-3.5 py-1.5 font-semibold text-white shadow-sm hover:bg-rose-500"
              >
                <Square className="h-3.5 w-3.5 fill-current" />
                中止刷写
              </button>
            )}
            <span className={`rounded px-2 py-0.5 text-[0.75rem] font-semibold ${stateBadge.cls}`}>
              {stateBadge.text}
            </span>
          </div>

          <div className="flex items-center gap-1.5">
            <button
              type="button"
              disabled={isRunning}
              onClick={handleLoadProfile}
              className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2 py-1 text-[0.75rem] hover:bg-slate-200 disabled:opacity-40 dark:border-slate-600 dark:bg-[#253044]"
              title="导入已保存的 OEM 刷写配置方案 JSON"
            >
              <Upload className="h-3 w-3" />
              导入方案
            </button>
            <button
              type="button"
              onClick={handleSaveProfile}
              className="inline-flex items-center gap-1 rounded border border-slate-300 bg-white px-2 py-1 text-[0.75rem] hover:bg-slate-200 dark:border-slate-600 dark:bg-[#253044]"
              title="保存当前刷写参数为 JSON 方案"
            >
              <Save className="h-3 w-3" />
              保存方案
            </button>
          </div>
        </div>

        {/* Progress Telemetry Card */}
        <div className="border-b border-slate-300 bg-slate-50/70 p-3 dark:border-slate-700 dark:bg-[#171d29]">
          <div className="mb-1.5 flex items-center justify-between text-xs">
            <span className="truncate font-semibold text-slate-900 dark:text-white">
              {flashStatus.phase}
            </span>
            <span className="font-mono-code font-bold text-sky-700 dark:text-sky-300">
              {flashStatus.progressPct.toFixed(1)}%
            </span>
          </div>
          <div className="mb-2.5 h-2.5 w-full overflow-hidden rounded-full bg-slate-200 dark:bg-slate-700">
            <div
              className={`h-full transition-all duration-150 ${stateBadge.bar}`}
              style={{ width: `${Math.min(100, Math.max(0, flashStatus.progressPct))}%` }}
            />
          </div>

          <div className="grid grid-cols-4 gap-2 font-mono-code text-[0.72rem]">
            <div className="rounded border border-slate-200 bg-white px-2 py-1.5 dark:border-slate-700 dark:bg-[#1b2230]">
              <div className="font-sans text-[0.68rem] text-slate-500 dark:text-slate-400">
                已传 / 总字节
              </div>
              <div className="font-semibold text-slate-900 dark:text-white">
                {formatBytes(flashStatus.bytesSent)} / {formatBytes(flashStatus.totalBytes)}
              </div>
            </div>
            <div className="rounded border border-slate-200 bg-white px-2 py-1.5 dark:border-slate-700 dark:bg-[#1b2230]">
              <div className="font-sans text-[0.68rem] text-slate-500 dark:text-slate-400">
                段 / 块进度
              </div>
              <div className="font-semibold text-slate-900 dark:text-white">
                段 {flashStatus.currentSegment}/{flashStatus.totalSegments} · 块{" "}
                {flashStatus.currentBlock}/{flashStatus.totalBlocks}
              </div>
            </div>
            <div className="rounded border border-slate-200 bg-white px-2 py-1.5 dark:border-slate-700 dark:bg-[#1b2230]">
              <div className="font-sans text-[0.68rem] text-slate-500 dark:text-slate-400">
                有效速率
              </div>
              <div className="font-semibold text-emerald-700 dark:text-emerald-300">
                {flashStatus.speedKbps.toFixed(1)} KB/s
              </div>
            </div>
            <div className="rounded border border-slate-200 bg-white px-2 py-1.5 dark:border-slate-700 dark:bg-[#1b2230]">
              <div className="font-sans text-[0.68rem] text-slate-500 dark:text-slate-400">
                耗时 / 预计剩余
              </div>
              <div className="font-semibold text-slate-900 dark:text-white">
                {formatDurationMs(flashStatus.elapsedMs)} / {formatDurationMs(flashStatus.etaMs)}
              </div>
            </div>
          </div>

          {flashStatus.error && (
            <div className="mt-2 flex items-start gap-1.5 rounded border border-rose-500/40 bg-rose-500/10 px-2.5 py-1.5 text-[0.75rem] text-rose-700 dark:text-rose-300">
              <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
              <span className="break-all">{flashStatus.error}</span>
            </div>
          )}
        </div>

        {/* Step-by-Step Execution Log */}
        <div className="flex items-center justify-between border-b border-slate-200 bg-slate-50 px-3 py-1 text-[0.75rem] dark:border-slate-700 dark:bg-[#1b2230]">
          <span className="flex items-center gap-1.5 font-semibold text-slate-800 dark:text-slate-200">
            <Download className="h-3.5 w-3.5 text-sky-500" />
            刷写执行日志 ({flashStatus.steps.length} 步)
          </span>
          {!isRunning && flashStatus.steps.length > 0 && (
            <button
              type="button"
              onClick={() => setFlashStatus(EMPTY_STATUS)}
              className="text-[0.72rem] text-slate-500 hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-200"
            >
              清空日志
            </button>
          )}
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto p-2">
          {flashStatus.steps.length === 0 ? (
            <div className="py-10 text-center text-slate-500 dark:text-slate-400">
              配置固件与刷写参数后点击「开始刷写」，此处将实时记录每个 UDS 步骤、耗时与 ECU 响应。
            </div>
          ) : (
            <div className="space-y-1.5">
              {flashStatus.steps.map((step) => (
                <div
                  key={step.index}
                  className={`rounded border px-2.5 py-1.5 text-[0.75rem] ${
                    step.ok
                      ? "border-slate-200 bg-white dark:border-slate-700 dark:bg-[#1b2230]"
                      : "border-rose-500/50 bg-rose-500/10"
                  }`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex min-w-0 items-center gap-1.5">
                      {step.ok ? (
                        <CheckCircle2 className="h-3.5 w-3.5 shrink-0 text-emerald-500" />
                      ) : (
                        <XCircle className="h-3.5 w-3.5 shrink-0 text-rose-500" />
                      )}
                      <span className="rounded bg-slate-200/80 px-1 py-0.5 text-[0.68rem] font-medium text-slate-700 dark:bg-slate-700 dark:text-slate-200">
                        {step.phase}
                      </span>
                      <span className="truncate font-semibold text-slate-900 dark:text-white">
                        #{step.index} {step.name}
                      </span>
                    </div>
                    <span className="shrink-0 font-mono-code text-[0.7rem] text-slate-500 dark:text-slate-400">
                      +{step.timestampMs}ms ({step.elapsedMs.toFixed(1)}ms)
                    </span>
                  </div>
                  <div className="mt-1 grid grid-cols-2 gap-2 font-mono-code text-[0.7rem] text-slate-600 dark:text-slate-300">
                    <div className="truncate" title={step.reqPreview}>
                      TX: {step.reqPreview}
                    </div>
                    <div className="truncate" title={step.respPreview}>
                      RX: {step.respPreview}
                    </div>
                  </div>
                  <div
                    className={`mt-0.5 text-[0.72rem] ${
                      step.ok
                        ? "text-slate-600 dark:text-slate-300"
                        : "font-medium text-rose-700 dark:text-rose-300"
                    }`}
                  >
                    {step.detail}
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
