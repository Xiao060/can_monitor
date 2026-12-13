export type UdsGroupId = "diag" | "data" | "dtc" | "io" | "routine" | "transfer";

export interface UdsGroupMeta {
  id: UdsGroupId;
  label: string;
  enLabel: string;
}

export const UDS_GROUPS: UdsGroupMeta[] = [
  { id: "diag", label: "诊断与通信管理", enLabel: "Diagnostic & Comm Mgmt" },
  { id: "data", label: "数据传输", enLabel: "Data Transmission" },
  { id: "dtc", label: "故障码管理 (DTC)", enLabel: "Stored Data (DTC)" },
  { id: "io", label: "输入输出控制", enLabel: "InputOutput Control" },
  { id: "routine", label: "例行程序控制", enLabel: "Routine Control" },
  { id: "transfer", label: "上传下载与文件", enLabel: "Upload / Download / File" },
];

export interface UdsSelectOption {
  value: string; // Hex string e.g. "01" or "FF FF FF"
  label: string;
}

export type UdsFieldKind =
  | "select"
  | "hex"
  | "hexOrAscii"
  | "text"
  | "statusMask"
  | "alfid"
  | "uint8";

export interface UdsFieldDef {
  key: string;
  label: string;
  kind: UdsFieldKind;
  defaultValue: string;
  placeholder?: string;
  hint?: string;
  /** Fixed byte width for `hex` fields (pads/validates when set); omit for variable length. */
  fixedBytes?: number;
  optional?: boolean;
  options?: UdsSelectOption[];
  presets?: UdsSelectOption[];
  /** Show field only when current sub-function (masked & 0x7F) matches one of these values. */
  showWhenSub?: number[];
}

export interface UdsServiceDef {
  sid: number;
  sidHex: string;
  group: UdsGroupId;
  enName: string;
  zhName: string;
  desc: string;
  supportsSuppress?: boolean;
  recommendFunctional?: boolean;
  subFunctionLabel?: string;
  subFunctions?: UdsSelectOption[];
  fields: UdsFieldDef[];
  buildPdu: (
    values: Record<string, string>,
    subHex: string,
    suppressPos: boolean,
  ) => { bytes: number[]; error?: string };
}

export const COMMON_DID_PRESETS: UdsSelectOption[] = [
  { value: "F1 90", label: "F190 VIN 车辆识别码" },
  { value: "F1 87", label: "F187 备件号 (SparePartNumber)" },
  { value: "F1 95", label: "F195 供应商软件版本" },
  { value: "F1 89", label: "F189 ECU 软件版本号" },
  { value: "F1 86", label: "F186 当前激活诊断会话" },
  { value: "F1 8A", label: "F18A 系统供应商标识" },
  { value: "F1 8B", label: "F18B ECU 制造日期" },
  { value: "F1 8C", label: "F18C ECU 序列号" },
  { value: "F1 91", label: "F191 ECU 硬件号" },
  { value: "F1 93", label: "F193 供应商硬件版本" },
  { value: "F1 97", label: "F197 系统名称" },
  { value: "F1 80", label: "F180 Bootloader 软件标识" },
  { value: "F1 99", label: "F199 编程日期" },
];

export const COMMON_ROUTINE_PRESETS: UdsSelectOption[] = [
  { value: "FF 00", label: "FF00 擦除内存 (EraseMemory)" },
  { value: "FF 01", label: "FF01 检查编程依赖 (CheckDependencies)" },
  { value: "02 02", label: "0202 检查内存/CRC (CheckMemory)" },
  { value: "02 03", label: "0203 检查编程预条件 (CheckPreconditions)" },
];

export const DTC_STATUS_BITS: { mask: number; label: string; short: string }[] = [
  { mask: 0x01, label: "bit0 TestFailed (当前测试失败)", short: "TF" },
  { mask: 0x02, label: "bit1 TestFailedThisOperationCycle", short: "TFTOC" },
  { mask: 0x04, label: "bit2 PendingDTC (待定故障)", short: "PDTC" },
  { mask: 0x08, label: "bit3 ConfirmedDTC (已确认故障)", short: "CDTC" },
  { mask: 0x10, label: "bit4 TestNotCompletedSinceLastClear", short: "TNCSLC" },
  { mask: 0x20, label: "bit5 TestFailedSinceLastClear", short: "TFSLC" },
  { mask: 0x40, label: "bit6 TestNotCompletedThisOperationCycle", short: "TNCTOC" },
  { mask: 0x80, label: "bit7 WarningIndicatorRequested (MIL)", short: "WIR" },
];

export function parseHexBytes(text: string): number[] | null {
  const cleaned = text.trim().replace(/0x/gi, "");
  if (!cleaned) return [];
  const compact = cleaned.replace(/[\s,;]+/g, "");
  if (cleaned.includes(" ") || cleaned.includes(",") || cleaned.includes(";")) {
    const tokens = cleaned.split(/[\s,;]+/).filter(Boolean);
    const out: number[] = [];
    for (const tok of tokens) {
      if (!/^[0-9a-fA-F]{1,2}$/.test(tok)) return null;
      out.push(parseInt(tok, 16));
    }
    return out;
  }
  if (!/^[0-9a-fA-F]+$/.test(compact)) return null;
  const padded = compact.length % 2 === 1 ? "0" + compact : compact;
  const out: number[] = [];
  for (let i = 0; i < padded.length; i += 2) {
    out.push(parseInt(padded.slice(i, i + 2), 16));
  }
  return out;
}

export function fmtHex(bytes: number[]): string {
  return bytes.map((b) => b.toString(16).toUpperCase().padStart(2, "0")).join(" ");
}

function parseFixedHex(raw: string, width: number, label: string): { bytes?: number[]; error?: string } {
  const parsed = parseHexBytes(raw);
  if (!parsed || parsed.length === 0) {
    return { error: `请输入有效的 ${label} (${width} 字节 Hex)` };
  }
  if (parsed.length > width) {
    return { error: `${label} 超过 ${width} 字节限制` };
  }
  const padded = new Array<number>(width - parsed.length).fill(0).concat(parsed);
  return { bytes: padded };
}

function parseVarHex(raw: string, optional: boolean, label: string): { bytes?: number[]; error?: string } {
  if (!raw.trim()) {
    return optional ? { bytes: [] } : { error: `请输入 ${label} (Hex)` };
  }
  const parsed = parseHexBytes(raw);
  if (!parsed) return { error: `${label} Hex 格式无效` };
  return { bytes: parsed };
}

function parseHexOrAscii(raw: string, mode: string, optional: boolean, label: string): { bytes?: number[]; error?: string } {
  if (!raw) {
    return optional ? { bytes: [] } : { error: `请输入 ${label}` };
  }
  if (mode === "ascii") {
    return { bytes: Array.from(new TextEncoder().encode(raw)) };
  }
  return parseVarHex(raw, optional, label);
}

function parseSubByte(subHex: string, suppressPos: boolean): { byte?: number; error?: string } {
  const parsed = parseHexBytes(subHex);
  if (!parsed || parsed.length !== 1) return { error: "子功能必须是 1 字节 Hex" };
  return { byte: (parsed[0] & 0x7f) | (suppressPos ? 0x80 : 0) };
}

function parseAlfid(raw: string): { alfid: number; addrLen: number; sizeLen: number } | null {
  const parsed = parseHexBytes(raw);
  if (!parsed || parsed.length !== 1) return null;
  const alfid = parsed[0];
  const addrLen = alfid & 0x0f;
  const sizeLen = (alfid >> 4) & 0x0f;
  if (addrLen < 1 || addrLen > 4 || sizeLen < 1 || sizeLen > 4) return null;
  return { alfid, addrLen, sizeLen };
}

function buildAddrLenBlock(
  values: Record<string, string>,
): { bytes?: number[]; alfidInfo?: { alfid: number; addrLen: number; sizeLen: number }; error?: string } {
  const info = parseAlfid(values.alfid ?? "44");
  if (!info) return { error: "ALFID 必须为 1 字节，高/低半字节均需在 1..4 之间（如 44、24）" };
  const addr = parseFixedHex(values.memoryAddress ?? "", info.addrLen, "内存地址");
  if (addr.error) return { error: addr.error };
  const size = parseFixedHex(values.memorySize ?? "", info.sizeLen, "内存长度");
  if (size.error) return { error: size.error };
  return {
    bytes: [info.alfid, ...addr.bytes!, ...size.bytes!],
    alfidInfo: info,
  };
}

/**
 * Complete ISO 14229-1 (2013 & 2020) 27-Service Catalog (matching ZCANPRO's UDS service tree).
 */
export const UDS_SERVICES: UdsServiceDef[] = [
  // ==================== Group 1: Diagnostic & Communication Management (11) ====================
  {
    sid: 0x10,
    sidHex: "10",
    group: "diag",
    enName: "DiagnosticSessionControl",
    zhName: "诊断会话控制",
    desc: "切换 ECU 诊断会话（默认/编程/扩展/安全系统或自定义会话）",
    supportsSuppress: true,
    recommendFunctional: true,
    subFunctionLabel: "目标会话 (SessionType)",
    subFunctions: [
      { value: "01", label: "0x01 DefaultSession (默认会话)" },
      { value: "02", label: "0x02 ProgrammingSession (编程会话)" },
      { value: "03", label: "0x03 ExtendedDiagnosticSession (扩展诊断会话)" },
      { value: "04", label: "0x04 SafetySystemDiagnosticSession (安全系统会话)" },
      { value: "40", label: "0x40 OEM 自定义会话" },
      { value: "60", label: "0x60 供应商自定义会话" },
    ],
    fields: [],
    buildPdu: (_v, subHex, sup) => {
      const s = parseSubByte(subHex, sup);
      return s.error ? { bytes: [], error: s.error } : { bytes: [0x10, s.byte!] };
    },
  },
  {
    sid: 0x11,
    sidHex: "11",
    group: "diag",
    enName: "ECUReset",
    zhName: "ECU 复位",
    desc: "请求 ECU 执行硬复位、上下电复位、软复位或快速掉电控制",
    supportsSuppress: true,
    recommendFunctional: true,
    subFunctionLabel: "复位类型 (ResetType)",
    subFunctions: [
      { value: "01", label: "0x01 hardReset (硬件复位)" },
      { value: "02", label: "0x02 keyOffOnReset (钥匙开关复位)" },
      { value: "03", label: "0x03 softReset (软件复位)" },
      { value: "04", label: "0x04 enableRapidPowerShutDown (使能快速掉电)" },
      { value: "05", label: "0x05 disableRapidPowerShutDown (禁用快速掉电)" },
    ],
    fields: [],
    buildPdu: (_v, subHex, sup) => {
      const s = parseSubByte(subHex, sup);
      return s.error ? { bytes: [], error: s.error } : { bytes: [0x11, s.byte!] };
    },
  },
  {
    sid: 0x27,
    sidHex: "27",
    group: "diag",
    enName: "SecurityAccess",
    zhName: "安全访问 (Seed-Key)",
    desc: "奇数子功能请求种子 (RequestSeed)，偶数子功能发送密钥 (SendKey)；支持下方自动算 Key 解锁",
    supportsSuppress: true,
    subFunctionLabel: "安全级别 (SecurityAccessType)",
    subFunctions: [
      { value: "01", label: "0x01 Level 1 RequestSeed (请求种子)" },
      { value: "02", label: "0x02 Level 1 SendKey (发送密钥)" },
      { value: "03", label: "0x03 Level 2 RequestSeed" },
      { value: "04", label: "0x04 Level 2 SendKey" },
      { value: "05", label: "0x05 Level 3 RequestSeed" },
      { value: "06", label: "0x06 Level 3 SendKey" },
      { value: "11", label: "0x11 Level 0x11 RequestSeed (刷写常用)" },
      { value: "12", label: "0x12 Level 0x12 SendKey" },
    ],
    fields: [
      {
        key: "keyOrData",
        label: "SecurityKey / AccessDataRecord (Hex)",
        kind: "hex",
        defaultValue: "",
        optional: true,
        placeholder: "RequestSeed 通常留空；SendKey 填计算出的密钥字节（如 B7 6E 95 44）",
      },
    ],
    buildPdu: (v, subHex, sup) => {
      const s = parseSubByte(subHex, sup);
      if (s.error) return { bytes: [], error: s.error };
      const extra = parseVarHex(v.keyOrData ?? "", true, "SecurityKey/Data");
      if (extra.error) return { bytes: [], error: extra.error };
      return { bytes: [0x27, s.byte!, ...extra.bytes!] };
    },
  },
  {
    sid: 0x28,
    sidHex: "28",
    group: "diag",
    enName: "CommunicationControl",
    zhName: "通信控制",
    desc: "控制 ECU 应用报文 / 网络管理报文的收发使能（刷写前常发 28 03 01 关闭非诊断通信）",
    supportsSuppress: true,
    recommendFunctional: true,
    subFunctionLabel: "控制类型 (ControlType)",
    subFunctions: [
      { value: "00", label: "0x00 enableRxAndTx (使能收发)" },
      { value: "01", label: "0x01 enableRxAndDisableTx (使能接收、禁止发送)" },
      { value: "02", label: "0x02 disableRxAndEnableTx (禁止接收、使能发送)" },
      { value: "03", label: "0x03 disableRxAndTx (禁止收发)" },
      { value: "04", label: "0x04 enableRxAndDisableTxWithEnhancedAddr (增强地址)" },
      { value: "05", label: "0x05 enableRxAndTxWithEnhancedAddr (增强地址)" },
    ],
    fields: [
      {
        key: "commType",
        label: "通信报文类型 (CommunicationType)",
        kind: "select",
        defaultValue: "01",
        options: [
          { value: "01", label: "0x01 NormalCommunicationMessages (普通应用报文)" },
          { value: "02", label: "0x02 NetworkManagementMessages (网络管理报文)" },
          { value: "03", label: "0x03 Normal + NetworkManagement (应用 + NM 报文)" },
        ],
      },
      {
        key: "nodeId",
        label: "节点标识 (NodeIdentificationNumber, 2B)",
        kind: "hex",
        defaultValue: "00 01",
        fixedBytes: 2,
        showWhenSub: [0x04, 0x05],
      },
    ],
    buildPdu: (v, subHex, sup) => {
      const s = parseSubByte(subHex, sup);
      if (s.error) return { bytes: [], error: s.error };
      const ct = parseFixedHex(v.commType ?? "01", 1, "CommunicationType");
      if (ct.error) return { bytes: [], error: ct.error };
      const sub = s.byte! & 0x7f;
      if (sub === 0x04 || sub === 0x05) {
        const nid = parseFixedHex(v.nodeId ?? "00 01", 2, "NodeIdentificationNumber");
        if (nid.error) return { bytes: [], error: nid.error };
        return { bytes: [0x28, s.byte!, ...ct.bytes!, ...nid.bytes!] };
      }
      return { bytes: [0x28, s.byte!, ...ct.bytes!] };
    },
  },
  {
    sid: 0x29,
    sidHex: "29",
    group: "diag",
    enName: "Authentication",
    zhName: "身份认证 (ISO 14229-1:2020)",
    desc: "基于 PKI 证书 (APCE) 或质询应答 (ACR) 的新一代双向安全身份认证服务",
    supportsSuppress: true,
    subFunctionLabel: "认证任务 (AuthenticationTask)",
    subFunctions: [
      { value: "00", label: "0x00 deAuthenticate (取消认证)" },
      { value: "01", label: "0x01 verifyCertificateUnidirectional (单向证书验证)" },
      { value: "02", label: "0x02 verifyCertificateBidirectional (双向证书验证)" },
      { value: "03", label: "0x03 proofOfOwnership (所有权证明)" },
      { value: "04", label: "0x04 transmitCertificate (传输证书)" },
      { value: "05", label: "0x05 requestChallengeForAuthentication (请求认证质询)" },
      { value: "06", label: "0x06 verifyProofOfOwnershipUnidirectional (单向所有权验证)" },
      { value: "07", label: "0x07 verifyProofOfOwnershipBidirectional (双向所有权验证)" },
      { value: "08", label: "0x08 authenticationConfiguration (查询认证配置)" },
    ],
    fields: [
      {
        key: "commConfig",
        label: "通信配置字节 (CommunicationConfiguration)",
        kind: "select",
        defaultValue: "00",
        showWhenSub: [0x01, 0x02, 0x05],
        options: [
          { value: "00", label: "0x00 不启用后续安全通信" },
          { value: "01", label: "0x01 启用认证签名通信" },
          { value: "02", label: "0x02 启用认证加密通信" },
        ],
      },
      {
        key: "authParams",
        label: "认证载荷 / 证书 / 签名数据 (Hex)",
        kind: "hex",
        defaultValue: "",
        optional: true,
        showWhenSub: [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07],
        placeholder: "如: 00 04 11 22 33 44（长度+证书/签名/算法标识）",
      },
    ],
    buildPdu: (v, subHex, sup) => {
      const s = parseSubByte(subHex, sup);
      if (s.error) return { bytes: [], error: s.error };
      const sub = s.byte! & 0x7f;
      const out = [0x29, s.byte!];
      if (sub === 0x01 || sub === 0x02 || sub === 0x05) {
        const cc = parseFixedHex(v.commConfig ?? "00", 1, "CommunicationConfiguration");
        if (cc.error) return { bytes: [], error: cc.error };
        out.push(...cc.bytes!);
      }
      if (sub !== 0x00 && sub !== 0x08) {
        const extra = parseVarHex(v.authParams ?? "", true, "认证参数");
        if (extra.error) return { bytes: [], error: extra.error };
        out.push(...extra.bytes!);
      }
      return { bytes: out };
    },
  },
  {
    sid: 0x3e,
    sidHex: "3E",
    group: "diag",
    enName: "TesterPresent",
    zhName: "诊断仪在线 (心跳)",
    desc: "保持当前非默认诊断会话与安全解锁状态不超时回落（勾选抑制正响应即为 3E 80）",
    supportsSuppress: true,
    recommendFunctional: true,
    subFunctionLabel: "子功能",
    subFunctions: [{ value: "00", label: "0x00 zeroSubFunction (标准在线心跳)" }],
    fields: [],
    buildPdu: (_v, subHex, sup) => {
      const s = parseSubByte(subHex, sup);
      return s.error ? { bytes: [], error: s.error } : { bytes: [0x3e, s.byte!] };
    },
  },
  {
    sid: 0x83,
    sidHex: "83",
    group: "diag",
    enName: "AccessTimingParameter",
    zhName: "访问时序参数",
    desc: "读取或修改当前物理通信链路的 P2Server_max / P2*Server_max 时序参数 (ISO 14229-1:2013)",
    supportsSuppress: true,
    subFunctionLabel: "时序访问类型 (TimingParameterAccessType)",
    subFunctions: [
      { value: "01", label: "0x01 readExtendedTimingParameterSet (读扩展时序参数)" },
      { value: "02", label: "0x02 setTimingParametersToDefaultValues (恢复默认时序)" },
      { value: "03", label: "0x03 readCurrentlyActiveTimingParameters (读当前生效时序)" },
      { value: "04", label: "0x04 setTimingParametersToGivenValues (设置指定时序)" },
    ],
    fields: [
      {
        key: "timingRecord",
        label: "TimingParameterRequestRecord (Hex, 如 P2 + P2*)",
        kind: "hex",
        defaultValue: "00 32 01 F4",
        showWhenSub: [0x04],
        placeholder: "如 00 32 01 F4 (P2=50ms, P2*=5000ms)",
      },
    ],
    buildPdu: (v, subHex, sup) => {
      const s = parseSubByte(subHex, sup);
      if (s.error) return { bytes: [], error: s.error };
      const sub = s.byte! & 0x7f;
      if (sub === 0x04) {
        const rec = parseVarHex(v.timingRecord ?? "", false, "TimingParameterRequestRecord");
        if (rec.error) return { bytes: [], error: rec.error };
        return { bytes: [0x83, s.byte!, ...rec.bytes!] };
      }
      return { bytes: [0x83, s.byte!] };
    },
  },
  {
    sid: 0x84,
    sidHex: "84",
    group: "diag",
    enName: "SecuredDataTransmission",
    zhName: "安全数据传输",
    desc: "按 ISO 15764 安全封装层传输加密/带签名的嵌套诊断服务数据",
    fields: [
      {
        key: "secRecord",
        label: "SecurityDataRequestRecord (Hex)",
        kind: "hex",
        defaultValue: "00 01 22 F1 90",
        placeholder: "输入安全封装头 + 加密/认证数据字节",
      },
    ],
    buildPdu: (v) => {
      const rec = parseVarHex(v.secRecord ?? "", false, "SecurityDataRequestRecord");
      return rec.error ? { bytes: [], error: rec.error } : { bytes: [0x84, ...rec.bytes!] };
    },
  },
  {
    sid: 0x85,
    sidHex: "85",
    group: "diag",
    enName: "ControlDTCSetting",
    zhName: "DTC 设置控制",
    desc: "在刷写或标定期间暂停 (OFF) 或恢复 (ON) ECU 的故障码状态位更新",
    supportsSuppress: true,
    recommendFunctional: true,
    subFunctionLabel: "DTC 设置类型 (DTCSettingType)",
    subFunctions: [
      { value: "01", label: "0x01 on (开启 DTC 状态更新)" },
      { value: "02", label: "0x02 off (暂停 DTC 状态更新)" },
    ],
    fields: [
      {
        key: "optRecord",
        label: "DTCSettingControlOptionRecord (可选 Hex)",
        kind: "hex",
        defaultValue: "",
        optional: true,
        placeholder: "可选，如 FF FF FF（多数 ECU 留空）",
      },
    ],
    buildPdu: (v, subHex, sup) => {
      const s = parseSubByte(subHex, sup);
      if (s.error) return { bytes: [], error: s.error };
      const opt = parseVarHex(v.optRecord ?? "", true, "OptionRecord");
      if (opt.error) return { bytes: [], error: opt.error };
      return { bytes: [0x85, s.byte!, ...opt.bytes!] };
    },
  },
  {
    sid: 0x86,
    sidHex: "86",
    group: "diag",
    enName: "ResponseOnEvent",
    zhName: "事件响应 (ROE)",
    desc: "配置 ECU 在指定事件发生时（DTC 变化/定时中断/DID 变化）主动上报指定诊断服务响应",
    supportsSuppress: true,
    subFunctionLabel: "事件类型 (EventType)",
    subFunctions: [
      { value: "00", label: "0x00 stopResponseOnEvent (停止事件响应)" },
      { value: "01", label: "0x01 onDTCStatusChange (DTC 状态变化触发)" },
      { value: "02", label: "0x02 onTimerInterrupt (定时器中断触发)" },
      { value: "03", label: "0x03 onChangeOfDataIdentifier (DID 变化触发)" },
      { value: "04", label: "0x04 reportActivatedEvents (查询已激活事件)" },
      { value: "05", label: "0x05 startResponseOnEvent (启动事件响应)" },
      { value: "06", label: "0x06 clearResponseOnEvent (清除事件配置)" },
      { value: "07", label: "0x07 onComparisonOfValues (信号值比较触发)" },
      { value: "08", label: "0x08 reportMostRecentDtcOnStatusChange (2020)" },
      { value: "09", label: "0x09 reportDTCRecordInfoOnDtcStatusChange (2020)" },
    ],
    fields: [
      {
        key: "storageState",
        label: "事件存储方式 (bit6 StorageState)",
        kind: "select",
        defaultValue: "00",
        options: [
          { value: "00", label: "0x00 doNotStoreEvent (不掉电保存)" },
          { value: "40", label: "0x40 storeEvent (掉电持久保存)" },
        ],
      },
      {
        key: "eventWindowTime",
        label: "事件窗口时间 (EventWindowTime)",
        kind: "select",
        defaultValue: "02",
        options: [
          { value: "02", label: "0x02 infiniteTimeToResponse (无限期)" },
          { value: "03", label: "0x03 shortEventWindowTime" },
          { value: "04", label: "0x04 mediumEventWindowTime" },
          { value: "05", label: "0x05 longEventWindowTime" },
          { value: "06", label: "0x06 powerWindowTime" },
          { value: "07", label: "0x07 ignitionWindowTime" },
        ],
      },
      {
        key: "eventRecord",
        label: "EventTypeRecord + ServiceToRespondToRecord (Hex)",
        kind: "hex",
        defaultValue: "08 19 02 FF",
        optional: true,
        showWhenSub: [0x01, 0x02, 0x03, 0x07, 0x08, 0x09],
        placeholder: "如: 08 19 02 FF (状态掩码 08 + 触发 19 02 FF)",
      },
    ],
    buildPdu: (v, subHex, sup) => {
      const s = parseSubByte(subHex, sup);
      if (s.error) return { bytes: [], error: s.error };
      const st = parseFixedHex(v.storageState ?? "00", 1, "StorageState");
      const win = parseFixedHex(v.eventWindowTime ?? "02", 1, "EventWindowTime");
      if (st.error || win.error) return { bytes: [], error: st.error || win.error };
      const subByte = (s.byte! & 0xbf) | (st.bytes![0] & 0x40);
      const subRaw = subByte & 0x3f;
      const out = [0x86, subByte, win.bytes![0]];
      if ([0x01, 0x02, 0x03, 0x07, 0x08, 0x09].includes(subRaw)) {
        const rec = parseVarHex(v.eventRecord ?? "", true, "EventRecord");
        if (rec.error) return { bytes: [], error: rec.error };
        out.push(...rec.bytes!);
      }
      return { bytes: out };
    },
  },
  {
    sid: 0x87,
    sidHex: "87",
    group: "diag",
    enName: "LinkControl",
    zhName: "链路控制 (波特率切换)",
    desc: "验证并切换诊断总线通信速率（先发 0x01/0x02 验证，再发 0x03 切换）",
    supportsSuppress: true,
    subFunctionLabel: "链路控制类型 (LinkControlType)",
    subFunctions: [
      { value: "01", label: "0x01 verifyModeTransitionWithFixedParameter (固定速率验证)" },
      { value: "02", label: "0x02 verifyModeTransitionWithSpecificParameter (自定义速率验证)" },
      { value: "03", label: "0x03 transitionMode (执行速率切换)" },
    ],
    fields: [
      {
        key: "fixedBaud",
        label: "固定速率标识 (LinkControlModeIdentifier)",
        kind: "select",
        defaultValue: "12",
        showWhenSub: [0x01],
        options: [
          { value: "10", label: "0x10 CAN125000Baud (125 kbps)" },
          { value: "11", label: "0x11 CAN250000Baud (250 kbps)" },
          { value: "12", label: "0x12 CAN500000Baud (500 kbps)" },
          { value: "13", label: "0x13 CAN1000000Baud (1 Mbps)" },
          { value: "20", label: "0x20 ProgrammingSetup" },
          { value: "01", label: "0x01 PC9600Baud" },
          { value: "05", label: "0x05 PC115200Baud" },
        ],
      },
      {
        key: "specificBaud",
        label: "自定义波特率 (LinkRecord, 3B Hex)",
        kind: "hex",
        defaultValue: "07 A1 20",
        fixedBytes: 3,
        showWhenSub: [0x02],
        hint: "3 字节大端 bps，如 500000 = 07 A1 20",
      },
    ],
    buildPdu: (v, subHex, sup) => {
      const s = parseSubByte(subHex, sup);
      if (s.error) return { bytes: [], error: s.error };
      const sub = s.byte! & 0x7f;
      if (sub === 0x01) {
        const fb = parseFixedHex(v.fixedBaud ?? "12", 1, "LinkControlModeIdentifier");
        return fb.error ? { bytes: [], error: fb.error } : { bytes: [0x87, s.byte!, ...fb.bytes!] };
      }
      if (sub === 0x02) {
        const sb = parseFixedHex(v.specificBaud ?? "07 A1 20", 3, "LinkRecord");
        return sb.error ? { bytes: [], error: sb.error } : { bytes: [0x87, s.byte!, ...sb.bytes!] };
      }
      return { bytes: [0x87, s.byte!] };
    },
  },

  // ==================== Group 2: Data Transmission (7) ====================
  {
    sid: 0x22,
    sidHex: "22",
    group: "data",
    enName: "ReadDataByIdentifier",
    zhName: "按 DID 读数据",
    desc: "按一个或多个 2 字节 DataIdentifier 读取 ECU 信息（如 VIN、软硬件版本号、实时数据）",
    recommendFunctional: true,
    fields: [
      {
        key: "dids",
        label: "DataIdentifier 列表 (每项 2B Hex，可连续填多个)",
        kind: "hex",
        defaultValue: "F1 90",
        placeholder: "如 F1 90，或多 DID 一次读取: F1 90 F1 87 F1 95",
        presets: COMMON_DID_PRESETS,
      },
    ],
    buildPdu: (v) => {
      const b = parseVarHex(v.dids ?? "", false, "DataIdentifier");
      if (b.error) return { bytes: [], error: b.error };
      if (b.bytes!.length % 2 !== 0) return { bytes: [], error: "DID 必须为 2 字节的整数倍" };
      return { bytes: [0x22, ...b.bytes!] };
    },
  },
  {
    sid: 0x23,
    sidHex: "23",
    group: "data",
    enName: "ReadMemoryByAddress",
    zhName: "按地址读内存",
    desc: "直接按物理地址和长度读取 ECU RAM / Flash 原始字节",
    fields: [
      {
        key: "alfid",
        label: "地址与长度格式 (ALFID)",
        kind: "alfid",
        defaultValue: "14",
        hint: "高 4 位=长度字节数(1-4)，低 4 位=地址字节数(1-4)，如 14=4B地址+1B长度",
      },
      {
        key: "memoryAddress",
        label: "起始内存地址 (Hex)",
        kind: "hex",
        defaultValue: "00 00 00 00",
      },
      {
        key: "memorySize",
        label: "读取长度 (Hex)",
        kind: "hex",
        defaultValue: "10",
      },
    ],
    buildPdu: (v) => {
      const blk = buildAddrLenBlock(v);
      return blk.error ? { bytes: [], error: blk.error } : { bytes: [0x23, ...blk.bytes!] };
    },
  },
  {
    sid: 0x24,
    sidHex: "24",
    group: "data",
    enName: "ReadScalingDataByIdentifier",
    zhName: "按 DID 读缩放数据",
    desc: "读取指定 DID 的数据类型、换算公式与单位缩放描述信息",
    fields: [
      {
        key: "did",
        label: "DataIdentifier (2B Hex)",
        kind: "hex",
        defaultValue: "F2 01",
        fixedBytes: 2,
        presets: COMMON_DID_PRESETS,
      },
    ],
    buildPdu: (v) => {
      const d = parseFixedHex(v.did ?? "", 2, "DataIdentifier");
      return d.error ? { bytes: [], error: d.error } : { bytes: [0x24, ...d.bytes!] };
    },
  },
  {
    sid: 0x2a,
    sidHex: "2A",
    group: "data",
    enName: "ReadDataByPeriodicIdentifier",
    zhName: "按周期 DID 读数据",
    desc: "请求 ECU 按慢/中/快速率周期上报 0xF2xx 系列周期数据标识符，或停止上报",
    fields: [
      {
        key: "txMode",
        label: "传输速率模式 (TransmissionMode)",
        kind: "select",
        defaultValue: "01",
        options: [
          { value: "01", label: "0x01 sendAtSlowRate (慢速周期发送)" },
          { value: "02", label: "0x02 sendAtMediumRate (中速周期发送)" },
          { value: "03", label: "0x03 sendAtFastRate (快速周期发送)" },
          { value: "04", label: "0x04 stopSending (停止周期发送)" },
        ],
      },
      {
        key: "pdids",
        label: "PeriodicDataIdentifier 列表 (每项 1B，对应 0xF2xx 低字节)",
        kind: "hex",
        defaultValue: "01",
        optional: true,
        placeholder: "如 01 02 03（stopSending 留空表示停止全部）",
      },
    ],
    buildPdu: (v) => {
      const m = parseFixedHex(v.txMode ?? "01", 1, "TransmissionMode");
      if (m.error) return { bytes: [], error: m.error };
      const optional = m.bytes![0] === 0x04;
      const p = parseVarHex(v.pdids ?? "", optional, "PeriodicDataIdentifier");
      if (p.error) return { bytes: [], error: p.error };
      return { bytes: [0x2a, ...m.bytes!, ...p.bytes!] };
    },
  },
  {
    sid: 0x2c,
    sidHex: "2C",
    group: "data",
    enName: "DynamicallyDefineDataIdentifier",
    zhName: "动态定义 DID",
    desc: "将多个源 DID 切片或内存区域拼装为一个动态 DID (0xF3xx)，随后可用 0x22 一次读取",
    supportsSuppress: true,
    subFunctionLabel: "定义方式 (DefinitionType)",
    subFunctions: [
      { value: "01", label: "0x01 defineByIdentifier (按源 DID 组合定义)" },
      { value: "02", label: "0x02 defineByMemoryAddress (按内存地址定义)" },
      { value: "03", label: "0x03 clearDynamicallyDefinedDataIdentifier (清除动态 DID)" },
    ],
    fields: [
      {
        key: "dynDid",
        label: "目标动态 DID (2B Hex，通常 0xF300..0xF3FF)",
        kind: "hex",
        defaultValue: "F3 01",
        fixedBytes: 2,
        optional: true,
        hint: "0x03 清除时留空则清除全部动态 DID",
      },
      {
        key: "sourceDid",
        label: "源 DID (2B Hex)",
        kind: "hex",
        defaultValue: "F1 8A",
        fixedBytes: 2,
        showWhenSub: [0x01],
        presets: COMMON_DID_PRESETS,
      },
      {
        key: "posInRecord",
        label: "源记录起始字节位置 (1-based, 1B Hex)",
        kind: "hex",
        defaultValue: "01",
        fixedBytes: 1,
        showWhenSub: [0x01],
      },
      {
        key: "memSizeById",
        label: "截取字节数 (1B Hex)",
        kind: "hex",
        defaultValue: "04",
        fixedBytes: 1,
        showWhenSub: [0x01],
      },
      {
        key: "alfid",
        label: "地址与长度格式 (ALFID)",
        kind: "alfid",
        defaultValue: "14",
        showWhenSub: [0x02],
      },
      {
        key: "memoryAddress",
        label: "起始内存地址 (Hex)",
        kind: "hex",
        defaultValue: "00 00 00 00",
        showWhenSub: [0x02],
      },
      {
        key: "memorySize",
        label: "长度 (Hex)",
        kind: "hex",
        defaultValue: "04",
        showWhenSub: [0x02],
      },
    ],
    buildPdu: (v, subHex, sup) => {
      const s = parseSubByte(subHex, sup);
      if (s.error) return { bytes: [], error: s.error };
      const sub = s.byte! & 0x7f;
      if (sub === 0x03) {
        if (!(v.dynDid ?? "").trim()) return { bytes: [0x2c, s.byte!] };
        const dd = parseFixedHex(v.dynDid ?? "", 2, "动态 DID");
        return dd.error ? { bytes: [], error: dd.error } : { bytes: [0x2c, s.byte!, ...dd.bytes!] };
      }
      const dd = parseFixedHex(v.dynDid ?? "", 2, "目标动态 DID");
      if (dd.error) return { bytes: [], error: dd.error };
      if (sub === 0x01) {
        const src = parseFixedHex(v.sourceDid ?? "", 2, "源 DID");
        const pos = parseFixedHex(v.posInRecord ?? "01", 1, "起始位置");
        const sz = parseFixedHex(v.memSizeById ?? "04", 1, "截取长度");
        if (src.error || pos.error || sz.error) {
          return { bytes: [], error: src.error || pos.error || sz.error };
        }
        return { bytes: [0x2c, s.byte!, ...dd.bytes!, ...src.bytes!, ...pos.bytes!, ...sz.bytes!] };
      }
      const blk = buildAddrLenBlock(v);
      if (blk.error) return { bytes: [], error: blk.error };
      return { bytes: [0x2c, s.byte!, ...dd.bytes!, ...blk.bytes!] };
    },
  },
  {
    sid: 0x2e,
    sidHex: "2E",
    group: "data",
    enName: "WriteDataByIdentifier",
    zhName: "按 DID 写数据",
    desc: "向指定 2 字节 DID 写入参数或标定数据（通常需先进入扩展会话并完成 0x27 安全解锁）",
    fields: [
      {
        key: "did",
        label: "DataIdentifier (2B Hex)",
        kind: "hex",
        defaultValue: "F1 90",
        fixedBytes: 2,
        presets: COMMON_DID_PRESETS,
      },
      {
        key: "dataRecord",
        label: "写入数据 (DataRecord，支持 Hex / ASCII 切换)",
        kind: "hexOrAscii",
        defaultValue: "5A 51 57 4C 32 30 32 36",
        placeholder: "Hex 字节或切至 ASCII 输入文本",
      },
    ],
    buildPdu: (v) => {
      const d = parseFixedHex(v.did ?? "", 2, "DataIdentifier");
      if (d.error) return { bytes: [], error: d.error };
      const rec = parseHexOrAscii(v.dataRecord ?? "", v.dataRecord__mode ?? "hex", false, "写入数据");
      if (rec.error) return { bytes: [], error: rec.error };
      return { bytes: [0x2e, ...d.bytes!, ...rec.bytes!] };
    },
  },
  {
    sid: 0x3d,
    sidHex: "3D",
    group: "data",
    enName: "WriteMemoryByAddress",
    zhName: "按地址写内存",
    desc: "按物理内存地址直接写入数据（长度留空时可自动按写入数据长度计算）",
    fields: [
      {
        key: "alfid",
        label: "地址与长度格式 (ALFID)",
        kind: "alfid",
        defaultValue: "14",
      },
      {
        key: "memoryAddress",
        label: "起始内存地址 (Hex)",
        kind: "hex",
        defaultValue: "00 00 00 10",
      },
      {
        key: "memorySize",
        label: "写入长度 (Hex，留空则按数据长度自动填充)",
        kind: "hex",
        defaultValue: "",
        optional: true,
      },
      {
        key: "dataRecord",
        label: "写入数据字节 (Hex)",
        kind: "hex",
        defaultValue: "AA BB CC DD",
      },
    ],
    buildPdu: (v) => {
      const info = parseAlfid(v.alfid ?? "14");
      if (!info) return { bytes: [], error: "ALFID 格式无效（高/低半字节须为 1..4）" };
      const addr = parseFixedHex(v.memoryAddress ?? "", info.addrLen, "内存地址");
      if (addr.error) return { bytes: [], error: addr.error };
      const data = parseVarHex(v.dataRecord ?? "", false, "写入数据");
      if (data.error) return { bytes: [], error: data.error };
      let sizeBytes: number[];
      if ((v.memorySize ?? "").trim()) {
        const sz = parseFixedHex(v.memorySize!, info.sizeLen, "内存长度");
        if (sz.error) return { bytes: [], error: sz.error };
        sizeBytes = sz.bytes!;
      } else {
        const n = data.bytes!.length;
        sizeBytes = new Array<number>(info.sizeLen).fill(0);
        for (let i = 0; i < info.sizeLen; i++) {
          sizeBytes[info.sizeLen - 1 - i] = (n >> (i * 8)) & 0xff;
        }
      }
      return { bytes: [0x3d, info.alfid, ...addr.bytes!, ...sizeBytes, ...data.bytes!] };
    },
  },

  // ==================== Group 3: Stored Data Transmission / DTC (2) ====================
  {
    sid: 0x14,
    sidHex: "14",
    group: "dtc",
    enName: "ClearDiagnosticInformation",
    zhName: "清除故障码 (DTC)",
    desc: "清除指定分组（或全部分组 FF FF FF）的诊断故障码及快照/扩展数据",
    recommendFunctional: true,
    fields: [
      {
        key: "groupOfDtc",
        label: "DTC 分组掩码 (GroupOfDTC, 3B Hex)",
        kind: "hex",
        defaultValue: "FF FF FF",
        fixedBytes: 3,
        presets: [
          { value: "FF FF FF", label: "FF FF FF 全部故障码 (All Groups)" },
          { value: "00 00 00", label: "00 00 00 排放相关系统 (Emission)" },
          { value: "10 00 00", label: "10 00 00 动力总成 (Powertrain)" },
          { value: "40 00 00", label: "40 00 00 底盘系统 (Chassis)" },
          { value: "80 00 00", label: "80 00 00 车身系统 (Body)" },
          { value: "C0 00 00", label: "C0 00 00 网络通信 (Network)" },
        ],
      },
      {
        key: "memorySelection",
        label: "MemorySelection (ISO 14229-1:2020 可选 1B)",
        kind: "hex",
        defaultValue: "",
        fixedBytes: 1,
        optional: true,
        placeholder: "留空=默认主存储区；填 1B 清除用户自定义存储区",
      },
    ],
    buildPdu: (v) => {
      const grp = parseFixedHex(v.groupOfDtc ?? "FF FF FF", 3, "GroupOfDTC");
      if (grp.error) return { bytes: [], error: grp.error };
      const out = [0x14, ...grp.bytes!];
      if ((v.memorySelection ?? "").trim()) {
        const ms = parseFixedHex(v.memorySelection!, 1, "MemorySelection");
        if (ms.error) return { bytes: [], error: ms.error };
        out.push(...ms.bytes!);
      }
      return { bytes: out };
    },
  },
  {
    sid: 0x19,
    sidHex: "19",
    group: "dtc",
    enName: "ReadDTCInformation",
    zhName: "读取故障码信息 (全子功能)",
    desc: "完整支持 ISO 14229-1 全部 28 项 DTC 查询子功能（数量/状态列表/快照/扩展数据/严重度/FDC/永久/用户存储区）",
    supportsSuppress: true,
    subFunctionLabel: "报告类型 (ReportType)",
    subFunctions: [
      { value: "02", label: "0x02 reportDTCByStatusMask (按状态掩码读 DTC 列表)" },
      { value: "01", label: "0x01 reportNumberOfDTCByStatusMask (按状态掩码读 DTC 数量)" },
      { value: "0A", label: "0x0A reportSupportedDTC (读 ECU 支持的全部 DTC)" },
      { value: "03", label: "0x03 reportDTCSnapshotIdentification (读快照标识)" },
      { value: "04", label: "0x04 reportDTCSnapshotRecordByDTCNumber (按 DTC 读快照)" },
      { value: "05", label: "0x05 reportDTCStoredDataByRecordNumber (按记录号读存储数据)" },
      { value: "06", label: "0x06 reportDTCExtDataRecordByDTCNumber (按 DTC 读扩展数据)" },
      { value: "07", label: "0x07 reportNumberOfDTCBySeverityMaskRecord (按严重度读数量)" },
      { value: "08", label: "0x08 reportDTCBySeverityMaskRecord (按严重度读列表)" },
      { value: "09", label: "0x09 reportSeverityInformationOfDTC (读指定 DTC 严重度)" },
      { value: "0B", label: "0x0B reportFirstTestFailedDTC (首次测试失败 DTC)" },
      { value: "0C", label: "0x0C reportFirstConfirmedDTC (首次已确认 DTC)" },
      { value: "0D", label: "0x0D reportMostRecentTestFailedDTC (最近测试失败 DTC)" },
      { value: "0E", label: "0x0E reportMostRecentConfirmedDTC (最近已确认 DTC)" },
      { value: "0F", label: "0x0F reportMirrorMemoryDTCByStatusMask (镜像存储 DTC 列表)" },
      { value: "10", label: "0x10 reportMirrorMemoryDTCExtDataRecordByDTCNumber" },
      { value: "11", label: "0x11 reportNumberOfMirrorMemoryDTCByStatusMask" },
      { value: "12", label: "0x12 reportNumberOfEmissionsOBDDTCByStatusMask" },
      { value: "13", label: "0x13 reportEmissionsOBDDTCByStatusMask (排放 OBD DTC)" },
      { value: "14", label: "0x14 reportDTCFaultDetectionCounter (故障检测计数器 FDC)" },
      { value: "15", label: "0x15 reportDTCWithPermanentStatus (永久状态 DTC)" },
      { value: "16", label: "0x16 reportDTCExtDataRecordByRecordNumber" },
      { value: "17", label: "0x17 reportUserDefMemoryDTCByStatusMask (用户存储区 DTC)" },
      { value: "18", label: "0x18 reportUserDefMemoryDTCSnapshotRecordByDTCNumber" },
      { value: "19", label: "0x19 reportUserDefMemoryDTCExtDataRecordByDTCNumber" },
      { value: "42", label: "0x42 reportWWHOBDDTCByMaskRecord (WWH-OBD)" },
      { value: "55", label: "0x55 reportWWHOBDDTCWithPermanentStatus" },
      { value: "56", label: "0x56 reportDTCInfoByReadinessGroupIdentifier (2020)" },
    ],
    fields: [
      {
        key: "functionalGroup",
        label: "FunctionalGroupIdentifier (1B Hex)",
        kind: "hex",
        defaultValue: "33",
        fixedBytes: 1,
        showWhenSub: [0x42, 0x55, 0x56],
      },
      {
        key: "severityMask",
        label: "DTC 严重度掩码 (DTCSeverityMask, 1B Hex)",
        kind: "hex",
        defaultValue: "FF",
        fixedBytes: 1,
        showWhenSub: [0x07, 0x08, 0x42],
      },
      {
        key: "statusMask",
        label: "DTC 状态掩码 (DTCStatusMask)",
        kind: "statusMask",
        defaultValue: "FF",
        showWhenSub: [0x01, 0x02, 0x07, 0x08, 0x0f, 0x11, 0x12, 0x13, 0x17, 0x42],
      },
      {
        key: "dtcNumber",
        label: "指定 3 字节 DTC 码 (DTCMaskRecord)",
        kind: "hex",
        defaultValue: "01 18 00",
        fixedBytes: 3,
        showWhenSub: [0x04, 0x06, 0x09, 0x10, 0x18, 0x19],
        hint: "如 P0118-00 对应 01 18 00",
      },
      {
        key: "recordNum",
        label: "记录号 (Snapshot/ExtData RecordNumber, 1B)",
        kind: "hex",
        defaultValue: "FF",
        fixedBytes: 1,
        showWhenSub: [0x04, 0x05, 0x06, 0x10, 0x16, 0x18, 0x19],
        hint: "FF = 全部记录，FE = 全部 OBD 扩展记录",
      },
      {
        key: "memorySelection",
        label: "用户存储区编号 (MemorySelection, 1B)",
        kind: "hex",
        defaultValue: "01",
        fixedBytes: 1,
        showWhenSub: [0x17, 0x18, 0x19],
      },
      {
        key: "readinessGroup",
        label: "ReadinessGroupIdentifier (1B)",
        kind: "hex",
        defaultValue: "01",
        fixedBytes: 1,
        showWhenSub: [0x56],
      },
    ],
    buildPdu: (v, subHex, sup) => {
      const s = parseSubByte(subHex, sup);
      if (s.error) return { bytes: [], error: s.error };
      const sub = s.byte! & 0x7f;
      const out = [0x19, s.byte!];

      const pushFixed = (key: string, def: string, len: number, label: string) => {
        const r = parseFixedHex(v[key] ?? def, len, label);
        if (r.error) return r.error;
        out.push(...r.bytes!);
        return undefined;
      };

      let err: string | undefined;
      if ([0x01, 0x02, 0x0f, 0x11, 0x12, 0x13].includes(sub)) {
        err = pushFixed("statusMask", "FF", 1, "DTCStatusMask");
      } else if ([0x04, 0x06, 0x10].includes(sub)) {
        err =
          pushFixed("dtcNumber", "01 18 00", 3, "DTCMaskRecord") ||
          pushFixed("recordNum", "FF", 1, "RecordNumber");
      } else if ([0x05, 0x16].includes(sub)) {
        err = pushFixed("recordNum", "01", 1, "RecordNumber");
      } else if ([0x07, 0x08].includes(sub)) {
        err =
          pushFixed("severityMask", "FF", 1, "DTCSeverityMask") ||
          pushFixed("statusMask", "FF", 1, "DTCStatusMask");
      } else if (sub === 0x09) {
        err = pushFixed("dtcNumber", "01 18 00", 3, "DTCMaskRecord");
      } else if (sub === 0x17) {
        err =
          pushFixed("statusMask", "FF", 1, "DTCStatusMask") ||
          pushFixed("memorySelection", "01", 1, "MemorySelection");
      } else if (sub === 0x18 || sub === 0x19) {
        err =
          pushFixed("dtcNumber", "01 18 00", 3, "DTCMaskRecord") ||
          pushFixed("recordNum", "FF", 1, "RecordNumber") ||
          pushFixed("memorySelection", "01", 1, "MemorySelection");
      } else if (sub === 0x42) {
        err =
          pushFixed("functionalGroup", "33", 1, "FunctionalGroup") ||
          pushFixed("statusMask", "FF", 1, "DTCStatusMask") ||
          pushFixed("severityMask", "FF", 1, "DTCSeverityMask");
      } else if (sub === 0x55) {
        err = pushFixed("functionalGroup", "33", 1, "FunctionalGroup");
      } else if (sub === 0x56) {
        err =
          pushFixed("functionalGroup", "33", 1, "FunctionalGroup") ||
          pushFixed("readinessGroup", "01", 1, "ReadinessGroup");
      }
      return err ? { bytes: [], error: err } : { bytes: out };
    },
  },

  // ==================== Group 4: InputOutput Control (1) ====================
  {
    sid: 0x2f,
    sidHex: "2F",
    group: "io",
    enName: "InputOutputControlByIdentifier",
    zhName: "输入输出 (IO) 控制",
    desc: "强制接管、冻结、复位或交还 ECU 的执行器输出 / 传感器输入信号",
    fields: [
      {
        key: "did",
        label: "IO DataIdentifier (2B Hex)",
        kind: "hex",
        defaultValue: "01 02",
        fixedBytes: 2,
      },
      {
        key: "ioCtrlParam",
        label: "IO 控制参数 (InputOutputControlParameter)",
        kind: "select",
        defaultValue: "03",
        options: [
          { value: "00", label: "0x00 returnControlToECU (交还控制权给 ECU)" },
          { value: "01", label: "0x01 resetToDefault (恢复默认值)" },
          { value: "02", label: "0x02 freezeCurrentState (冻结当前状态)" },
          { value: "03", label: "0x03 shortTermAdjustment (短期强制调节)" },
        ],
      },
      {
        key: "controlState",
        label: "ControlState + ControlEnableMaskRecord (Hex)",
        kind: "hex",
        defaultValue: "FF",
        optional: true,
        placeholder: "0x03 短期调节时填目标状态字节（如 FF）及可选掩码",
      },
    ],
    buildPdu: (v) => {
      const did = parseFixedHex(v.did ?? "", 2, "DataIdentifier");
      const ctrl = parseFixedHex(v.ioCtrlParam ?? "03", 1, "IOControlParameter");
      if (did.error || ctrl.error) return { bytes: [], error: did.error || ctrl.error };
      const st = parseVarHex(v.controlState ?? "", true, "ControlState");
      if (st.error) return { bytes: [], error: st.error };
      return { bytes: [0x2f, ...did.bytes!, ...ctrl.bytes!, ...st.bytes!] };
    },
  },

  // ==================== Group 5: Routine Control (1) ====================
  {
    sid: 0x31,
    sidHex: "31",
    group: "routine",
    enName: "RoutineControl",
    zhName: "例行程序控制",
    desc: "启动、停止或查询 ECU 内部自检/擦除 Flash/CRC 校验等例行程序执行结果",
    supportsSuppress: true,
    subFunctionLabel: "控制操作 (RoutineControlType)",
    subFunctions: [
      { value: "01", label: "0x01 startRoutine (启动例行程序)" },
      { value: "02", label: "0x02 stopRoutine (停止例行程序)" },
      { value: "03", label: "0x03 requestRoutineResults (查询执行结果)" },
    ],
    fields: [
      {
        key: "rid",
        label: "例行程序 ID (RoutineIdentifier, 2B Hex)",
        kind: "hex",
        defaultValue: "FF 00",
        fixedBytes: 2,
        presets: COMMON_ROUTINE_PRESETS,
      },
      {
        key: "optRecord",
        label: "RoutineControlOptionRecord (可选参数 Hex)",
        kind: "hex",
        defaultValue: "",
        optional: true,
        placeholder: "如擦除地址/长度或校验和参数（可留空）",
      },
    ],
    buildPdu: (v, subHex, sup) => {
      const s = parseSubByte(subHex, sup);
      if (s.error) return { bytes: [], error: s.error };
      const rid = parseFixedHex(v.rid ?? "", 2, "RoutineIdentifier");
      if (rid.error) return { bytes: [], error: rid.error };
      const opt = parseVarHex(v.optRecord ?? "", true, "OptionRecord");
      if (opt.error) return { bytes: [], error: opt.error };
      return { bytes: [0x31, s.byte!, ...rid.bytes!, ...opt.bytes!] };
    },
  },

  // ==================== Group 6: Upload / Download / File Transfer (5) ====================
  {
    sid: 0x34,
    sidHex: "34",
    group: "transfer",
    enName: "RequestDownload",
    zhName: "请求下载 (刷写协商)",
    desc: "向 ECU 发起固件/标定数据下载协商，ECU 返回单块最大长度 maxNumberOfBlockLength",
    fields: [
      {
        key: "dfi",
        label: "数据格式标识 (DataFormatIdentifier, 1B)",
        kind: "hex",
        defaultValue: "00",
        fixedBytes: 1,
        hint: "高 4 位=压缩算法，低 4 位=加密算法，00=不压缩不加密",
      },
      {
        key: "alfid",
        label: "地址与长度格式 (ALFID)",
        kind: "alfid",
        defaultValue: "44",
      },
      {
        key: "memoryAddress",
        label: "目标下载起始地址 (Hex)",
        kind: "hex",
        defaultValue: "00 00 00 00",
      },
      {
        key: "memorySize",
        label: "下载数据总长度 (Hex)",
        kind: "hex",
        defaultValue: "00 00 04 00",
      },
    ],
    buildPdu: (v) => {
      const dfi = parseFixedHex(v.dfi ?? "00", 1, "DataFormatIdentifier");
      if (dfi.error) return { bytes: [], error: dfi.error };
      const blk = buildAddrLenBlock(v);
      if (blk.error) return { bytes: [], error: blk.error };
      return { bytes: [0x34, ...dfi.bytes!, ...blk.bytes!] };
    },
  },
  {
    sid: 0x35,
    sidHex: "35",
    group: "transfer",
    enName: "RequestUpload",
    zhName: "请求上传 (从 ECU 读块)",
    desc: "向 ECU 发起内存/固件块上传协商，随后配合 0x36 读取数据块与 0x37 退出",
    fields: [
      {
        key: "dfi",
        label: "数据格式标识 (DataFormatIdentifier, 1B)",
        kind: "hex",
        defaultValue: "00",
        fixedBytes: 1,
      },
      {
        key: "alfid",
        label: "地址与长度格式 (ALFID)",
        kind: "alfid",
        defaultValue: "44",
      },
      {
        key: "memoryAddress",
        label: "上传起始地址 (Hex)",
        kind: "hex",
        defaultValue: "00 00 00 00",
      },
      {
        key: "memorySize",
        label: "上传数据总长度 (Hex)",
        kind: "hex",
        defaultValue: "00 00 01 00",
      },
    ],
    buildPdu: (v) => {
      const dfi = parseFixedHex(v.dfi ?? "00", 1, "DataFormatIdentifier");
      if (dfi.error) return { bytes: [], error: dfi.error };
      const blk = buildAddrLenBlock(v);
      if (blk.error) return { bytes: [], error: blk.error };
      return { bytes: [0x35, ...dfi.bytes!, ...blk.bytes!] };
    },
  },
  {
    sid: 0x36,
    sidHex: "36",
    group: "transfer",
    enName: "TransferData",
    zhName: "传输数据块",
    desc: "在 0x34/0x35/0x38 之后按块序号 (BSC: 01..FF..00) 分块传输固件或文件数据",
    fields: [
      {
        key: "bsc",
        label: "块序号 (BlockSequenceCounter, 1B Hex)",
        kind: "uint8",
        defaultValue: "01",
        hint: "首块固定 0x01，后续逐块 +1，0xFF 后回绕至 0x00",
      },
      {
        key: "payload",
        label: "TransferRequestParameterRecord (下载填数据，上传留空)",
        kind: "hex",
        defaultValue: "01 02 03 04 05 06 07 08",
        optional: true,
      },
    ],
    buildPdu: (v) => {
      const bsc = parseFixedHex(v.bsc ?? "01", 1, "BlockSequenceCounter");
      if (bsc.error) return { bytes: [], error: bsc.error };
      const data = parseVarHex(v.payload ?? "", true, "数据块载荷");
      if (data.error) return { bytes: [], error: data.error };
      return { bytes: [0x36, ...bsc.bytes!, ...data.bytes!] };
    },
  },
  {
    sid: 0x37,
    sidHex: "37",
    group: "transfer",
    enName: "RequestTransferExit",
    zhName: "请求退出传输",
    desc: "结束当前 0x34/0x35/0x38 数据传输会话，可附带校验参数",
    fields: [
      {
        key: "exitParam",
        label: "TransferRequestParameterRecord (可选 Hex)",
        kind: "hex",
        defaultValue: "",
        optional: true,
        placeholder: "多数 ECU 留空，或附带校验和",
      },
    ],
    buildPdu: (v) => {
      const p = parseVarHex(v.exitParam ?? "", true, "退出参数");
      return p.error ? { bytes: [], error: p.error } : { bytes: [0x37, ...p.bytes!] };
    },
  },
  {
    sid: 0x38,
    sidHex: "38",
    group: "transfer",
    enName: "RequestFileTransfer",
    zhName: "请求文件传输",
    desc: "基于文件路径的 ECU 文件系统传输服务（新增/删除/替换/读取文件/读目录/断点续传）",
    subFunctionLabel: "操作模式 (ModeOfOperation)",
    subFunctions: [
      { value: "01", label: "0x01 AddFile (上传新文件到 ECU)" },
      { value: "02", label: "0x02 DeleteFile (删除 ECU 文件)" },
      { value: "03", label: "0x03 ReplaceFile (覆盖替换 ECU 文件)" },
      { value: "04", label: "0x04 ReadFile (从 ECU 读取文件)" },
      { value: "05", label: "0x05 ReadDir (读取 ECU 目录列表)" },
      { value: "06", label: "0x06 ResumeFile (断点续传, 2020)" },
    ],
    fields: [
      {
        key: "filePath",
        label: "文件路径与名称 (UTF-8，自动编码 2B 长度前缀)",
        kind: "text",
        defaultValue: "/firmware/app.bin",
      },
      {
        key: "dfi",
        label: "数据格式标识 (DataFormatIdentifier, 1B)",
        kind: "hex",
        defaultValue: "00",
        fixedBytes: 1,
        showWhenSub: [0x01, 0x03, 0x04, 0x06],
      },
      {
        key: "fileSizeUncomp",
        label: "未压缩文件大小 (4B Hex，如 00 00 10 00)",
        kind: "hex",
        defaultValue: "00 00 04 00",
        fixedBytes: 4,
        showWhenSub: [0x01, 0x03, 0x06],
      },
      {
        key: "fileSizeComp",
        label: "压缩后文件大小 (4B Hex)",
        kind: "hex",
        defaultValue: "00 00 04 00",
        fixedBytes: 4,
        showWhenSub: [0x01, 0x03, 0x06],
      },
    ],
    buildPdu: (v, subHex) => {
      const m = parseFixedHex(subHex, 1, "ModeOfOperation");
      if (m.error) return { bytes: [], error: m.error };
      const mode = m.bytes![0];
      const pathBytes = Array.from(new TextEncoder().encode(v.filePath ?? ""));
      if (pathBytes.length === 0) return { bytes: [], error: "请输入文件路径" };
      const out = [0x38, mode, (pathBytes.length >> 8) & 0xff, pathBytes.length & 0xff, ...pathBytes];
      if (mode === 0x02 || mode === 0x05) {
        return { bytes: out };
      }
      const dfi = parseFixedHex(v.dfi ?? "00", 1, "DataFormatIdentifier");
      if (dfi.error) return { bytes: [], error: dfi.error };
      out.push(...dfi.bytes!);
      if (mode === 0x01 || mode === 0x03 || mode === 0x06) {
        const uncomp = parseFixedHex(v.fileSizeUncomp ?? "00 00 04 00", 4, "未压缩文件大小");
        const comp = parseFixedHex(v.fileSizeComp ?? "00 00 04 00", 4, "压缩文件大小");
        if (uncomp.error || comp.error) return { bytes: [], error: uncomp.error || comp.error };
        out.push(0x04, ...uncomp.bytes!, ...comp.bytes!);
      }
      return { bytes: out };
    },
  },
];

export function defaultFieldValues(svc: UdsServiceDef): Record<string, string> {
  const out: Record<string, string> = {};
  for (const f of svc.fields) {
    out[f.key] = f.defaultValue;
    if (f.kind === "hexOrAscii") {
      out[`${f.key}__mode`] = "hex";
    }
  }
  return out;
}
