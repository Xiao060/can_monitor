export type DeviceKind =
  | "CanFd2Ch"
  | "CanFd1Ch"
  | "Can2Ch"
  | "Can1Ch"
  | "Can4Ch"
  | "CanFd4Ch";

export type FrameDirection = "Rx" | "Tx";
export type BusState = "Normal" | "Warning" | "Passive" | "BusOff";

export type ArbBaud =
  | "Kbps1000"
  | "Kbps800"
  | "Kbps500"
  | "Kbps400"
  | "Kbps250"
  | "Kbps200"
  | "Kbps125"
  | "Kbps100"
  | "Kbps50"
  | "Kbps40"
  | "Kbps25"
  | "Kbps20"
  | "Kbps15"
  | "Kbps10"
  | "Kbps5";

export type DataBaud =
  | "Kbps5000"
  | "Kbps4000"
  | "Kbps2000"
  | "Kbps1000"
  | "Kbps800"
  | "Kbps500"
  | "Kbps400"
  | "Kbps250"
  | "Kbps200"
  | "Kbps125"
  | "Kbps100";

export const ARB_BAUD_OPTIONS: { value: ArbBaud; label: string; kbps: number }[] = [
  { value: "Kbps1000", label: "1000 kbps", kbps: 1000 },
  { value: "Kbps800", label: "800 kbps", kbps: 800 },
  { value: "Kbps500", label: "500 kbps", kbps: 500 },
  { value: "Kbps400", label: "400 kbps", kbps: 400 },
  { value: "Kbps250", label: "250 kbps", kbps: 250 },
  { value: "Kbps200", label: "200 kbps", kbps: 200 },
  { value: "Kbps125", label: "125 kbps", kbps: 125 },
  { value: "Kbps100", label: "100 kbps", kbps: 100 },
  { value: "Kbps50", label: "50 kbps", kbps: 50 },
  { value: "Kbps40", label: "40 kbps", kbps: 40 },
  { value: "Kbps25", label: "25 kbps", kbps: 25 },
  { value: "Kbps20", label: "20 kbps", kbps: 20 },
  { value: "Kbps15", label: "15 kbps", kbps: 15 },
  { value: "Kbps10", label: "10 kbps", kbps: 10 },
  { value: "Kbps5", label: "5 kbps", kbps: 5 },
];

export const DATA_BAUD_OPTIONS: { value: DataBaud; label: string; kbps: number }[] = [
  { value: "Kbps5000", label: "5000 kbps", kbps: 5000 },
  { value: "Kbps4000", label: "4000 kbps", kbps: 4000 },
  { value: "Kbps2000", label: "2000 kbps", kbps: 2000 },
  { value: "Kbps1000", label: "1000 kbps", kbps: 1000 },
  { value: "Kbps800", label: "800 kbps", kbps: 800 },
  { value: "Kbps500", label: "500 kbps", kbps: 500 },
  { value: "Kbps400", label: "400 kbps", kbps: 400 },
  { value: "Kbps250", label: "250 kbps", kbps: 250 },
  { value: "Kbps200", label: "200 kbps", kbps: 200 },
  { value: "Kbps125", label: "125 kbps", kbps: 125 },
  { value: "Kbps100", label: "100 kbps", kbps: 100 },
];

export const CANFD_VALID_LENS = [0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 20, 24, 32, 48, 64] as const;

export interface CustomTiming {
  sjw: number;
  tseg1: number;
  tseg2: number;
  brp: number;
}

export interface CanChannelConfig {
  channel: number;
  use_custom_baud: boolean;
  arb_baud: ArbBaud;
  data_baud: DataBaud;
  arb_timing: CustomTiming;
  data_timing: CustomTiming;
  filter_master_enable: boolean;
  term_120_ohm?: boolean;
  reserved: [number, number];
}

export interface DeviceEntry {
  portName: string;
  label: string;
  vid: number;
  pid: number;
  kind: DeviceKind;
  channelCount: number;
  supportsFd: boolean;
  usbSerial: string | null;
  isMock: boolean;
}

export interface DeviceInfo {
  model: string;
  firmware: string;
}

export interface ChannelLiveStatus {
  channel: number;
  enabled: boolean;
  busState: BusState;
  arbKbps: number;
  dataKbps: number;
  txFps: number;
  rxFps: number;
  busLoadPct: number;
  tec: number;
  rec: number;
}

export interface SessionStatusDto {
  connected: boolean;
  running: boolean;
  isMock: boolean;
  portName: string | null;
  deviceInfo: DeviceInfo | null;
  hwSerial: string | null;
  channelCount: number;
  supportsFd: boolean;
  channelConfigs: CanChannelConfig[];
  channels: ChannelLiveStatus[];
  totalStored: number;
  totalRx: number;
  totalTx: number;
  droppedBytes: number;
  heartbeatCount: number;
  mockTrafficFps: number;
  lastError: string | null;
}

export interface StartChannelsRequest {
  channels: CanChannelConfig[];
  enabled: boolean[];
  saveToFlash: boolean;
}

export type DataRule =
  | { kind: "static" }
  | { kind: "incrementByte"; byteIndex: number }
  | { kind: "incrementU32Be"; offset: number }
  | { kind: "random" };

export interface SendFrameRequest {
  channel: number;
  id: number;
  isExtended: boolean;
  isRemote: boolean;
  isFd: boolean;
  isBrs: boolean;
  singleShot: boolean;
  data: number[];
  count: number;
  intervalMs: number;
  dataRule?: DataRule;
}

export interface PeriodicTxTask {
  taskId: string;
  name: string;
  enabled: boolean;
  periodMs: number;
  channel: number;
  id: number;
  isExtended: boolean;
  isRemote: boolean;
  isFd: boolean;
  isBrs: boolean;
  singleShot: boolean;
  data: number[];
  dataRule?: DataRule;
}

export interface TriggerRule {
  ruleId: string;
  name: string;
  enabled: boolean;
  rxChannel: number;
  rxId: number;
  rxIdMask: number;
  rxDataPrefix: number[];
  replyChannel: number;
  replyId: number;
  replyIsExtended: boolean;
  replyIsFd: boolean;
  replyIsBrs: boolean;
  replyData: number[];
  delayMs: number;
  hitCount: number;
}

export interface HardwareFilter {
  channel: number;
  group: number;
  enabled: boolean;
  is_extended: boolean;
  acceptance_id: number;
  mask: number;
}

export interface HwFilterConfigDto {
  channel: number;
  masterEnable: boolean;
  filters: HardwareFilter[];
}

export interface BaudDetectResult {
  channel: number;
  found: boolean;
  arbBaud: ArbBaud | null;
  arbKbps: number | null;
  rxFrames: number;
  testedKbps: number[];
}

export type FrameKindFilter =
  | "All"
  | "Can20"
  | "CanFd"
  | "BrsOnly"
  | "ExtendedOnly"
  | "RemoteOnly"
  | "ErrorOnly"
  | "DiagOnly"
  | "UdsOnly"
  | "TpOnly";

export interface TraceFilter {
  channel: number | null;
  direction: FrameDirection | null;
  frameKind?: FrameKindFilter;
  idQuery: string | null;
  idExclude?: boolean;
  dataPattern?: string | null;
  startSec?: number | null;
  endSec?: number | null;
}

export interface MergeRowDto {
  key: string;
  channel: number;
  direction: FrameDirection;
  id: number;
  len: number;
  isExtended: boolean;
  isRemote: boolean;
  isFd: boolean;
  isBrs: boolean;
  count: number;
  lastTsUs: number;
  periodUs: number;
  minPeriodUs: number;
  maxPeriodUs: number;
  data: number[];
  changedMaskLo: number;
  changedMaskHi: number;
  byteEpochs: number[];
  updateEpoch: number;
  decoded?: DecodedMessageDto | null;
}

export interface MergeSnapshotDto {
  total: number;
  currentEpoch: number;
  rows: MergeRowDto[];
}

export interface ChannelFrameBreakdown {
  channel: number;
  totalFrames: number;
  txFrames: number;
  rxFrames: number;
  can20Frames: number;
  canfdFrames: number;
  brsFrames: number;
  stdFrames: number;
  extFrames: number;
  remoteFrames: number;
  totalBytes: number;
}

export interface BusLoadSample {
  elapsedSec: number;
  can0LoadPct: number;
  can1LoadPct: number;
  can0Fps: number;
  can1Fps: number;
}

export interface ActiveIdStat {
  channel: number;
  id: number;
  isExtended: boolean;
  isFd: boolean;
  count: number;
  periodUs: number;
}

export interface StatsSnapshotDto {
  channels: ChannelLiveStatus[];
  breakdown: ChannelFrameBreakdown[];
  loadHistory: BusLoadSample[];
  topIds: ActiveIdStat[];
  droppedBytes: number;
  heartbeatCount: number;
}

export interface TraceRowDto {
  seq: number;
  timestampUs: number;
  deltaUs: number;
  channel: number;
  direction: FrameDirection;
  id: number;
  len: number;
  isExtended: boolean;
  isRemote: boolean;
  isFd: boolean;
  isBrs: boolean;
  isError?: boolean;
  isEsi?: boolean;
  utcMs?: number | null;
  tpKind?: string | null;
  tpFormatted?: string | null;
  diagType?: string | null;
  diagName?: string | null;
  diagService?: string | null;
  diagId?: string | null;
  diagSrc?: string | null;
  diagDst?: string | null;
  diagConn?: number | null;
  data: number[];
  decoded?: DecodedMessageDto | null;
}

export interface TraceWindowDto {
  total: number;
  totalUnfiltered: number;
  start: number;
  rows: TraceRowDto[];
}

export interface SolvedTimingDto {
  timing: CustomTiming;
  actualBaudHz: number;
  samplePointPct: number;
}

// ---------- Phase 3: DBC, Real-time Plot, Streaming Recorder & Replay ----------

export type SignalValueType = "Integer" | "Float32" | "Float64";

export interface DbcSignal {
  name: string;
  startBit: number;
  length: number;
  isBigEndian: boolean;
  isSigned: boolean;
  valueType: SignalValueType;
  factor: number;
  offset: number;
  min: number;
  max: number;
  unit: string;
  isMuxSwitch: boolean;
  muxValue: number | null;
  valueTable: Record<string, string>;
  comment: string | null;
}

export interface DbcMessage {
  id: number;
  isExtended: boolean;
  isFd: boolean;
  name: string;
  dlc: number;
  transmitter: string;
  signals: DbcSignal[];
  comment: string | null;
}

export type DatabaseFormat = "dbc" | "arxml";

export interface DbcDatabase {
  dbId: string;
  name: string;
  channel: number | null;
  sourceFormat?: DatabaseFormat;
  sourceFile?: string | null;
  clusterName?: string | null;
  active?: boolean;
  messages: DbcMessage[];
}

export interface ChannelClusterOptionDto {
  dbId: string;
  clusterName: string;
  messageCount: number;
  score: number;
  coverage: number;
  precision: number;
}

export interface ChannelSuggestionDto {
  channel: number;
  observedIds: number;
  bestDbId: string | null;
  bestClusterName: string | null;
  score: number;
  coverage: number;
  precision: number;
  autoRecommended: boolean;
  assignedDbId: string | null;
  candidates: ChannelClusterOptionDto[];
}

export interface ArxmlMapResultDto {
  dbcs: DbcDatabase[];
  suggestions: ChannelSuggestionDto[];
  mappedChannels: number;
}

export interface DecodedSignalDto {
  name: string;
  startBit: number;
  length: number;
  isBigEndian: boolean;
  rawValue: number;
  physicalValue: number;
  formatted: string;
  unit: string;
  enumLabel: string | null;
}

export interface DecodedMessageDto {
  dbName: string;
  messageName: string;
  signals: DecodedSignalDto[];
}

export interface EncodedDbcFrameDto {
  id: number;
  isExtended: boolean;
  isFd: boolean;
  dlc: number;
  data: number[];
}

export interface RawBitSpec {
  startBit: number;
  length: number;
  isBigEndian: boolean;
  isSigned: boolean;
  factor: number;
  offset: number;
}

export type PlotSource =
  | { kind: "dbcSignal"; signalName: string }
  | ({ kind: "rawBits" } & RawBitSpec);

export interface PlotSeriesDef {
  seriesId: string;
  label: string;
  color: string;
  unit: string;
  channel: number | null;
  msgId: number;
  isExtended: boolean;
  source: PlotSource;
}

export interface PlotSeriesDataDto {
  def: PlotSeriesDef;
  times: number[];
  values: number[];
  count: number;
  min: number | null;
  max: number | null;
  avg: number | null;
  latest: number | null;
}

export interface PlotSnapshotDto {
  latestTimeSec: number;
  series: PlotSeriesDataDto[];
}

export type LogFormat = "blf" | "asc" | "csv" | "zlog";

export type ExportLogFormat = "asc" | "csv" | "zlog";

export type OfflineSortCol =
  | "index"
  | "time"
  | "channel"
  | "dir"
  | "id"
  | "type"
  | "dlc";

export interface OfflineSort {
  col: OfflineSortCol;
  desc: boolean;
}

export interface OfflineLogMetaDto {
  fileName: string;
  filePath: string;
  format: LogFormat;
  totalFrames: number;
  durationSec: number;
  hasUtc: boolean;
  startUtc: string | null;
  channels: number[];
  fdFrames: number;
  errFrames: number;
  rxFrames: number;
  txFrames: number;
  cddActive: boolean;
  cddName: string | null;
  cddReqId: number | null;
  cddRespId: number | null;
  diagFrames: number;
  tpFrames: number;
}

export interface CddSummaryDto {
  loaded: boolean;
  fileName: string;
  active: boolean;
  requestCanId: number | null;
  responseCanId: number | null;
  serviceCount: number;
  reassembledUdsCount: number;
  tpFrameCount: number;
}

export interface CddLoadResultDto {
  cdd: CddSummaryDto;
  offlineMeta: OfflineLogMetaDto | null;
  encoding: string;
}

export interface OfflineSearchResultDto {
  found: boolean;
  viewIndex: number | null;
  seq: number | null;
  ordinal: number;
  totalMatches: number;
}

export interface LogImportProgressDto {
  loading: boolean;
  progress: number;
  fileName: string | null;
}

// ---------- Phase 4: UDS, CANopen, SAE J1939 & Bridge Relay ----------

export interface RelayConfigDto {
  can0ToCan1: boolean;
  can1ToCan0: boolean;
  relayedCount: number;
}

export interface IsoTpConfig {
  channel: number;
  txId: number;
  rxId: number;
  isExtended: boolean;
  isFd: boolean;
  isBrs: boolean;
  txDl: number;
  padEnabled: boolean;
  padByte: number;
  blockSize: number;
  stMin: number;
  p2Ms: number;
  p2StarMs: number;
  nCrMs: number;
}

export type SecurityAlgo = "xorMask" | "addMask" | "bitNotXor" | "swapXor";

export interface DtcItemDto {
  code: string;
  rawHex: string;
  statusByte: number;
  flags: string[];
}

export interface UdsExchangeResultDto {
  ok: boolean;
  isPositive: boolean;
  reqSid: number;
  reqSidName: string;
  reqData: number[];
  respData: number[];
  nrc: number | null;
  nrcName: string | null;
  nrcDesc: string | null;
  summary: string;
  asciiPreview: string | null;
  dtcs: DtcItemDto[];
  elapsedMs: number;
  txFrames: number;
  rxFrames: number;
  error: string | null;
}

export interface UdsStepDto {
  name: string;
  payload: number[];
  delayAfterMs: number;
}

export interface UdsStepResultDto {
  name: string;
  result: UdsExchangeResultDto;
}

export interface TesterPresentStatusDto {
  active: boolean;
  intervalMs: number;
  sentCount: number;
}

export type FirmwareFormat = "intelHex" | "sRecord" | "vbf" | "bin";

export interface EraseRangeDto {
  address: number;
  length: number;
}

export interface FirmwareSegmentDto {
  index: number;
  address: number;
  addressHex: string;
  length: number;
  crc32Hex: string;
  crc16Hex: string;
  sum32Hex: string;
}

export interface FirmwareImageSummaryDto {
  imageId: string;
  fileName: string;
  filePath: string | null;
  format: FirmwareFormat;
  formatLabel: string;
  totalBytes: number;
  totalCrc32Hex: string;
  entryPointHex: string | null;
  dataFormatId: number;
  swPartNumber: string | null;
  swVersion: string | null;
  ecuAddressHex: string | null;
  vbfEraseRanges: EraseRangeDto[];
  segments: FirmwareSegmentDto[];
}

export type SeedKeyProviderConfig =
  | { kind: "builtin"; algo: SecurityAlgo; mask: number }
  | { kind: "nativeLib"; libPath: string; variant: string; options: string }
  | { kind: "externalCommand"; command: string };

export type EraseMode = "perSegment" | "vbfRanges" | "onceCustom";
export type ChecksumPayloadMode = "crc32Be" | "crc32Le" | "crc16Be" | "customHex" | "none";

export interface UdsFlashConfig {
  channel: number;
  txId: number;
  funcTxId: number;
  rxId: number;
  isExtended: boolean;
  isFd: boolean;
  isBrs: boolean;
  txDl: number;
  padEnabled: boolean;
  padByte: number;
  blockSize: number;
  stMin: number;
  p2Ms: number;
  p2StarMs: number;
  nCrMs: number;

  driverImageId: string | null;
  appImageId: string;
  selectedSegments: number[];

  enterExtendedSession: boolean;
  checkPreconditions: boolean;
  preconditionRid: number;
  disableDtc: boolean;
  disableDtcFunctional: boolean;
  disableComm: boolean;
  disableCommFunctional: boolean;
  disableCommType: number;
  keepTesterPresent: boolean;
  testerPresentIntervalMs: number;

  enterProgrammingSession: boolean;
  programmingDelayMs: number;
  securityUnlock: boolean;
  securityLevel: number;
  seedKey: SeedKeyProviderConfig;
  writeFingerprint: boolean;
  fingerprintDid: number;
  fingerprintData: number[];

  dataFormatId: number;
  addrLenFormatId: number;
  maxBlockPayloadOverride: number;
  maxBlockIncludesHeader: boolean;
  eraseEnabled: boolean;
  eraseRid: number;
  eraseMode: EraseMode;
  eraseIncludeAlfid: boolean;
  eraseCustomPayload: number[];
  verifyChecksumEnabled: boolean;
  verifyChecksumRid: number;
  verifyChecksumMode: ChecksumPayloadMode;
  verifyChecksumCustomPayload: number[];
  checkDependenciesEnabled: boolean;
  checkDependenciesRid: number;

  ecuResetEnabled: boolean;
  ecuResetSub: number;
  ecuResetDelayMs: number;
  restoreCommAndDtc: boolean;
  clearDtcAfterFlash: boolean;
}

export type FlashRunState = "idle" | "running" | "succeeded" | "failed" | "cancelled";

export interface FlashStepLogDto {
  index: number;
  timestampMs: number;
  phase: string;
  name: string;
  reqPreview: string;
  respPreview: string;
  ok: boolean;
  elapsedMs: number;
  detail: string;
}

export interface UdsFlashStatusDto {
  state: FlashRunState;
  phase: string;
  currentSegment: number;
  totalSegments: number;
  currentBlock: number;
  totalBlocks: number;
  bytesSent: number;
  totalBytes: number;
  progressPct: number;
  speedKbps: number;
  elapsedMs: number;
  etaMs: number | null;
  error: string | null;
  steps: FlashStepLogDto[];
}

export type CanOpenService =
  | "Nmt"
  | "Sync"
  | "Emcy"
  | "Time"
  | "Tpdo1"
  | "Rpdo1"
  | "Tpdo2"
  | "Rpdo2"
  | "Tpdo3"
  | "Rpdo3"
  | "Tpdo4"
  | "Rpdo4"
  | "SdoTx"
  | "SdoRx"
  | "Heartbeat"
  | "Unknown";

export interface EdsEntryDto {
  index: number;
  subIndex: number;
  name: string;
  dataType: string;
  accessType: string;
  defaultValue: string;
}

export interface EdsSummaryDto {
  loaded: boolean;
  fileName: string;
  productName: string;
  vendorName: string;
  entries: EdsEntryDto[];
}

export interface CanOpenNodeDto {
  nodeId: number;
  channel: number;
  nmtState: string;
  lastSeenUs: number;
  heartbeatPeriodMs: number;
  heartbeatCount: number;
  emcyCount: number;
  lastEmcy: string | null;
  pdoCount: number;
  sdoCount: number;
}

export interface CanOpenEventDto {
  timestampUs: number;
  channel: number;
  direction: FrameDirection;
  cobId: number;
  service: CanOpenService;
  nodeId: number | null;
  summary: string;
  data: number[];
}

export interface CanOpenSnapshotDto {
  nodes: CanOpenNodeDto[];
  events: CanOpenEventDto[];
  eds: EdsSummaryDto;
}

export interface SdoResultDto {
  ok: boolean;
  nodeId: number;
  index: number;
  subIndex: number;
  objectName: string | null;
  data: number[];
  formatted: string;
  abortCode: number | null;
  abortDesc: string | null;
  elapsedMs: number;
  error: string | null;
}

export interface J1939PgnRowDto {
  channel: number;
  pgn: number;
  pgnName: string;
  priority: number;
  sa: number;
  da: number | null;
  isMultipacket: boolean;
  len: number;
  count: number;
  periodMs: number;
  lastTsUs: number;
  summary: string;
  data: number[];
}

export interface J1939LampStatusDto {
  mil: number;
  redStop: number;
  amberWarning: number;
  protect: number;
}

export interface J1939DtcDto {
  channel: number;
  sa: number;
  kind: string;
  spn: number;
  fmi: number;
  fmiDesc: string;
  oc: number;
  lamps: J1939LampStatusDto;
  lastTsUs: number;
}

export interface J1939ReassembledDto {
  timestampUs: number;
  channel: number;
  transport: string;
  sa: number;
  da: number;
  targetPgn: number;
  pgnName: string;
  totalLen: number;
  packets: number;
  data: number[];
  summary: string;
}

export interface J1939SnapshotDto {
  pgns: J1939PgnRowDto[];
  dtcs: J1939DtcDto[];
  multipackets: J1939ReassembledDto[];
}

export interface DbcPickResultDto {
  dbcs: DbcDatabase[];
  fileName: string;
  encoding: string;
  format: DatabaseFormat;
  clusterCount: number;
  autoMappedChannels: number;
  warnings: string[];
}

export interface EdsPickResultDto {
  eds: EdsSummaryDto;
  fileName: string;
  encoding: string;
}

export interface ExportTraceResult {
  path: string;
  format: LogFormat;
  framesWritten: number;
  bytesWritten: number;
}

export interface LocalApiInfo {
  url: string;
  host: string;
  port: number;
  token: string;
  pid: number;
  version: string;
  discoveryFile: string;
}
