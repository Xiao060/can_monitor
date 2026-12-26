import { invoke } from "@tauri-apps/api/core";
import type {
  ArxmlMapResultDto,
  BaudDetectResult,
  CanOpenSnapshotDto,
  CddLoadResultDto,
  CddSummaryDto,
  ChannelSuggestionDto,
  DbcDatabase,
  DbcPickResultDto,
  DeviceEntry,
  EdsPickResultDto,
  EdsSummaryDto,
  EncodedDbcFrameDto,
  ExportLogFormat,
  ExportTraceResult,
  FirmwareImageSummaryDto,
  HwFilterConfigDto,
  IsoTpConfig,
  J1939SnapshotDto,
  LocalApiInfo,
  LogImportProgressDto,
  MergeSnapshotDto,
  OfflineLogMetaDto,
  OfflineSearchResultDto,
  OfflineSort,
  PeriodicTxTask,
  PlotSeriesDef,
  PlotSnapshotDto,
  RelayConfigDto,
  SdoResultDto,
  SecurityAlgo,
  SeedKeyProviderConfig,
  SendFrameRequest,
  SessionStatusDto,
  SolvedTimingDto,
  StartChannelsRequest,
  StatsSnapshotDto,
  TesterPresentStatusDto,
  TraceFilter,
  TraceWindowDto,
  TriggerRule,
  UdsExchangeResultDto,
  UdsFlashConfig,
  UdsFlashStatusDto,
  UdsStepDto,
  UdsStepResultDto,
} from "../types/can";

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (!isTauriRuntime()) {
    return Promise.reject(new Error("请在 Tauri 桌面应用中运行 (npm run tauri dev)"));
  }
  return invoke<T>(cmd, args);
}

export const canApi = {
  scanDevices: () => call<DeviceEntry[]>("scan_devices"),
  connectDevice: (portName: string) =>
    call<SessionStatusDto>("connect_device", { portName }),
  disconnectDevice: () => call<SessionStatusDto>("disconnect_device"),
  configureAndStart: (req: StartChannelsRequest) =>
    call<SessionStatusDto>("configure_and_start", { req }),
  stopChannels: () => call<SessionStatusDto>("stop_channels"),
  getStatus: () => call<SessionStatusDto>("get_status"),
  getStats: () => call<StatsSnapshotDto>("get_stats"),
  sendFrame: (req: SendFrameRequest) => call<void>("send_frame", { req }),
  setPeriodicTasks: (tasks: PeriodicTxTask[]) =>
    call<void>("set_periodic_tasks", { tasks }),
  setTriggerRules: (rules: TriggerRule[]) =>
    call<TriggerRule[]>("set_trigger_rules", { rules }),
  getTriggerRules: () => call<TriggerRule[]>("get_trigger_rules"),
  readHwFilters: (channel: number) =>
    call<HwFilterConfigDto>("read_hw_filters", { channel }),
  applyHwFilters: (cfg: HwFilterConfigDto) =>
    call<HwFilterConfigDto>("apply_hw_filters", { cfg }),
  detectBaudrate: (channel: number, timeoutPerStepMs = 350) =>
    call<BaudDetectResult>("detect_baudrate", { channel, timeoutPerStepMs }),
  setMockTraffic: (fps: number) =>
    call<SessionStatusDto>("set_mock_traffic", { fps }),
  clearTrace: () => call<SessionStatusDto>("clear_trace"),
  getTraceWindow: (start: number, count: number, filter: TraceFilter) =>
    call<TraceWindowDto>("get_trace_window", { start, count, filter }),
  getMergeRows: (filter: TraceFilter) =>
    call<MergeSnapshotDto>("get_merge_rows", { filter }),
  calcCustomTiming: (targetBaudHz: number, samplePointPct: number) =>
    call<SolvedTimingDto>("calc_custom_timing", { targetBaudHz, samplePointPct }),

  // Phase 3: DBC & AUTOSAR ARXML
  loadDbcText: (name: string, channel: number | null, content: string) =>
    call<DbcDatabase[]>("load_dbc_text", { name, channel, content }),
  loadDemoDbc: (channel: number | null = null) =>
    call<DbcDatabase[]>("load_demo_dbc", { channel }),
  listDbcs: () => call<DbcDatabase[]>("list_dbcs"),
  removeDbc: (dbId: string) => call<DbcDatabase[]>("remove_dbc", { dbId }),
  removeDbcSourceFile: (sourceFile: string) =>
    call<DbcDatabase[]>("remove_dbc_source_file", { sourceFile }),
  setDbcChannel: (dbId: string, channel: number | null) =>
    call<DbcDatabase[]>("set_dbc_channel", { dbId, channel }),
  setDbcActive: (dbId: string, active: boolean) =>
    call<DbcDatabase[]>("set_dbc_active", { dbId, active }),
  getArxmlChannelSuggestions: (source?: "live" | "offline") =>
    call<ChannelSuggestionDto[]>("get_arxml_channel_suggestions", { source: source ?? null }),
  autoMapArxmlChannels: (source?: "live" | "offline") =>
    call<ArxmlMapResultDto>("auto_map_arxml_channels", { source: source ?? null }),
  applyArxmlChannelMap: (mappings: Record<number, string>, source?: "live" | "offline") =>
    call<ArxmlMapResultDto>("apply_arxml_channel_map", {
      mappings,
      source: source ?? null,
    }),
  encodeDbcMessage: (
    dbId: string,
    id: number,
    isExtended: boolean,
    values: Record<string, number>
  ) => call<EncodedDbcFrameDto>("encode_dbc_message", { dbId, id, isExtended, values }),

  // Phase 3: Real-time Signal Plot
  addPlotSeries: (def: PlotSeriesDef) =>
    call<PlotSeriesDef[]>("add_plot_series", { def }),
  removePlotSeries: (seriesId: string) =>
    call<PlotSeriesDef[]>("remove_plot_series", { seriesId }),
  listPlotSeries: () => call<PlotSeriesDef[]>("list_plot_series"),
  clearPlotData: () => call<void>("clear_plot_data"),
  getPlotSnapshot: (windowSec: number, maxPoints = 1200) =>
    call<PlotSnapshotDto>("get_plot_snapshot", { windowSec, maxPoints }),
  exportPlotCsv: () => call<string>("export_plot_csv"),

  // Offline Log Viewer (BLF / ASC / CSV / ZLOG)
  importLogDialog: () => call<OfflineLogMetaDto | null>("import_log_dialog"),
  importLogFile: (path: string) => call<OfflineLogMetaDto>("import_log_file", { path }),
  cancelLogImport: () => call<void>("cancel_log_import"),
  getLogImportProgress: () => call<LogImportProgressDto>("get_log_import_progress"),
  getOfflineLogMeta: () => call<OfflineLogMetaDto | null>("get_offline_log_meta"),
  closeOfflineLog: () => call<void>("close_offline_log"),
  getOfflineTraceWindow: (
    start: number,
    count: number,
    filter: TraceFilter,
    sort: OfflineSort
  ) => call<TraceWindowDto>("get_offline_trace_window", { start, count, filter, sort }),
  getOfflineMergeRows: (filter: TraceFilter) =>
    call<MergeSnapshotDto>("get_offline_merge_rows", { filter }),
  searchOfflineTrace: (
    query: string,
    fromPos: number,
    forward: boolean,
    filter: TraceFilter,
    sort: OfflineSort
  ) =>
    call<OfflineSearchResultDto>("search_offline_trace", {
      query,
      fromPos,
      forward,
      filter,
      sort,
    }),
  jumpOfflineTime: (targetSec: number, filter: TraceFilter, sort: OfflineSort) =>
    call<OfflineSearchResultDto>("jump_offline_time", { targetSec, filter, sort }),
  plotOfflineSeries: (def: PlotSeriesDef) =>
    call<PlotSeriesDef[]>("plot_offline_series", { def }),

  // Phase 4: CAN0 <-> CAN1 Bridge Relay
  getRelayConfig: () => call<RelayConfigDto>("get_relay_config"),
  setRelayConfig: (can0ToCan1: boolean, can1ToCan0: boolean) =>
    call<RelayConfigDto>("set_relay_config", { can0ToCan1, can1ToCan0 }),

  // Phase 4: UDS Diagnostics
  udsSetVirtualEcu: (cfg: IsoTpConfig, enabled: boolean) =>
    call<boolean>("uds_set_virtual_ecu", { cfg, enabled }),
  udsGetVirtualEcu: () => call<boolean>("uds_get_virtual_ecu"),
  udsExchange: (cfg: IsoTpConfig, payload: number[]) =>
    call<UdsExchangeResultDto>("uds_exchange", { cfg, payload }),
  udsRunSequence: (cfg: IsoTpConfig, steps: UdsStepDto[]) =>
    call<UdsStepResultDto[]>("uds_run_sequence", { cfg, steps }),
  udsComputeKey: (seed: number[], algo: SecurityAlgo, mask: number) =>
    call<number[]>("uds_compute_key", { seed, algo, mask }),
  udsSetTesterPresent: (cfg: IsoTpConfig, enabled: boolean, intervalMs: number) =>
    call<TesterPresentStatusDto>("uds_set_tester_present", { cfg, enabled, intervalMs }),
  udsGetTesterPresent: () => call<TesterPresentStatusDto>("uds_get_tester_present"),

  // UDS Bootloader Flasher
  udsFlashPickFirmware: (binBaseAddress = 0x08008000) =>
    call<FirmwareImageSummaryDto | null>("uds_flash_pick_firmware", { binBaseAddress }),
  udsFlashLoadDemoFirmware: () =>
    call<FirmwareImageSummaryDto>("uds_flash_load_demo_firmware"),
  udsFlashListFirmwares: () => call<FirmwareImageSummaryDto[]>("uds_flash_list_firmwares"),
  udsFlashRemoveFirmware: (imageId: string) =>
    call<void>("uds_flash_remove_firmware", { imageId }),
  udsFlashPickSeedKeyLib: () => call<string | null>("uds_flash_pick_seed_key_lib"),
  udsFlashTestSeedKey: (
    provider: SeedKeyProviderConfig,
    seed: number[],
    securityLevel: number
  ) => call<number[]>("uds_flash_test_seed_key", { provider, seed, securityLevel }),
  udsFlashStart: (cfg: UdsFlashConfig) => call<UdsFlashStatusDto>("uds_flash_start", { cfg }),
  udsFlashCancel: () => call<UdsFlashStatusDto>("uds_flash_cancel"),
  udsFlashGetStatus: () => call<UdsFlashStatusDto>("uds_flash_get_status"),

  // Phase 4: CANopen
  canopenGetSnapshot: () => call<CanOpenSnapshotDto>("canopen_get_snapshot"),
  canopenClear: () => call<void>("canopen_clear"),
  canopenLoadEds: (name: string, content: string) =>
    call<EdsSummaryDto>("canopen_load_eds", { name, content }),
  canopenLoadDemoEds: () => call<EdsSummaryDto>("canopen_load_demo_eds"),
  canopenSendNmt: (channel: number, cmd: number, nodeId: number) =>
    call<void>("canopen_send_nmt", { channel, cmd, nodeId }),
  canopenSendSync: (channel: number) => call<void>("canopen_send_sync", { channel }),
  canopenSdoUpload: (
    channel: number,
    nodeId: number,
    index: number,
    subIndex: number,
    timeoutMs = 500
  ) => call<SdoResultDto>("canopen_sdo_upload", { channel, nodeId, index, subIndex, timeoutMs }),
  canopenSdoDownload: (
    channel: number,
    nodeId: number,
    index: number,
    subIndex: number,
    data: number[],
    timeoutMs = 500
  ) =>
    call<SdoResultDto>("canopen_sdo_download", {
      channel,
      nodeId,
      index,
      subIndex,
      data,
      timeoutMs,
    }),
  canopenInjectDemo: (channel: number) =>
    call<CanOpenSnapshotDto>("canopen_inject_demo", { channel }),

  // Phase 4: SAE J1939
  j1939GetSnapshot: () => call<J1939SnapshotDto>("j1939_get_snapshot"),
  j1939Clear: () => call<void>("j1939_clear"),
  j1939RequestPgn: (channel: number, targetPgn: number, sa: number, da: number) =>
    call<void>("j1939_request_pgn", { channel, targetPgn, sa, da }),
  j1939SendBam: (channel: number, targetPgn: number, sa: number, payload: number[]) =>
    call<number>("j1939_send_bam", { channel, targetPgn, sa, payload }),
  j1939InjectDemo: (channel: number) =>
    call<J1939SnapshotDto>("j1939_inject_demo", { channel }),

  // Native File Dialogs & GBK/UTF-8 Smart Decoding
  pickAndLoadDbc: (channel: number | null) =>
    call<DbcPickResultDto | null>("pick_and_load_dbc", { channel }),
  pickAndLoadCdd: () => call<CddLoadResultDto | null>("pick_and_load_cdd"),
  configurePassiveUds: (reqId: number, respId: number) =>
    call<CddLoadResultDto>("configure_passive_uds", { reqId, respId }),
  getCddSummary: () => call<CddSummaryDto | null>("get_cdd_summary"),
  clearCdd: () => call<OfflineLogMetaDto | null>("clear_cdd"),
  pickAndLoadEds: () => call<EdsPickResultDto | null>("pick_and_load_eds"),
  exportTraceDialog: (
    format: ExportLogFormat,
    filter: TraceFilter | null,
    includeDbc: boolean,
    source: "live" | "offline" = "live"
  ) =>
    call<ExportTraceResult | null>("export_trace_dialog", {
      format,
      filter,
      includeDbc,
      source,
    }),
  savePlotCsvDialog: () => call<string | null>("save_plot_csv_dialog"),
  savePngDialog: (dataUrl: string) =>
    call<string | null>("save_png_dialog", { dataUrl }),
  saveJsonDialog: (defaultName: string, jsonContent: string) =>
    call<string | null>("save_json_dialog", { defaultName, jsonContent }),
  openJsonDialog: () => call<string | null>("open_json_dialog"),
  getLocalApiInfo: () => call<LocalApiInfo | null>("get_local_api_info"),
};
