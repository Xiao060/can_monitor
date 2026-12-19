# ZQWL-UCANFD-200U 上位机开发计划（定稿版 v2.0）

> **项目定位**：面向智嵌物联（ZQWL）双通道隔离 USB 转 CAN/CAN-FD 分析仪 `ZQWL-UCANFD-200U`，采用 **Rust 后端 + Tauri v2（Web 前端）** 架构，打造跨 **Linux + Windows** 的高性能工程级桌面上位机，交互与功能全面对标致远电子 **ZCANPRO**，完整覆盖基础总线调试、DBC、实时曲线、录制回放及 **UDS / CANopen / SAE J1939** 三大高层协议。

---

## 1. 已确认项目决策基线

| 决策项 | 最终确定方案 |
| :--- | :--- |
| **技术栈** | **Rust 后端（Cargo Workspace） + Tauri v2 + React 19 / TypeScript / Vite** |
| **协议资料** | **已有官方协议 PDF / SDK**（放入 `docs/` 核对后直接进入 Phase 0 实机闭环） |
| **目标平台** | **Linux + Windows 双平台原生支持与打包** |
| **核心功能** | 对标 ZCANPRO：设备/双通道配置、Trace 滚动监控、合并显示、硬件/软件过滤、多模式发送、DBC 解析与发送、实时曲线、统计与负载率、录制与回放 |
| **高层协议** | **UDS 诊断（ISO 15765-2 + ISO 14229）**、**CANopen（CiA 301/302）**、**SAE J1939（含 TP 多包与 DM1/DM2）** |

---

## 2. 本机实测硬件与构建环境

| 检测维度 | 本机实测状态 | 跨平台说明 |
| :--- | :--- | :--- |
| **已连接分析仪** | `ZQWL-CANFD` (`VID=0x3562`, `PID=0x0100`, `SN=<device-serial>`) | 双独立隔离 CAN/CAN-FD 通道，USB 2.0 High Speed (`480 Mbps`，Bulk EP1 512B) |
| **串口通道** | Linux 标准 USB CDC-ACM 自动枚举为 `/dev/ttyACM0`（免驱） | Windows 10/11 由系统内置 `usbser.sys` 自动识别为 `COMx`；Rust `serialport` crate 统一按 VID:PID + 序列号枚举 |
| **Rust 工具链** | `rustc 1.100.1` / `cargo 1.100.1`（已就绪） | 跨平台共用同一套 `crates/` 业务内核 |
| **Tauri v2 环境** | `node v26.15.0`、`npm 12.2.3`、`webkit2gtk-4.1 (2.54.4)`、`gtk+-3.0 (3.24.52)`、`libudev (262)`（已就绪） | Windows 端直接复用系统 Edge WebView2 运行时，安装包体积极小 |

---

## 3. 核心架构设计（Rust + Tauri v2 高吞吐防卡顿方案）

Tauri/Web 前端在 CAN-FD 场景下最大的工程风险是 **高帧率 IPC 阻塞与 DOM 爆炸**（双通道 5 Mbps 满载可达 `15,000 ~ 30,000+ fps`）。本架构采用 **“Rust 全量托管 + 前端按视口零拷贝消费”** 原则彻底规避该问题：

```text
[ZQWL-UCANFD-200U: Linux /dev/ttyACM* | Windows COM*] 或 [MockVirtualCanDriver]
        │
        ▼ (独立 OS 高优先级串口读写线程: 64KB 缓冲, POSIX raw / Win32 COM)
┌─────────────────────────────────────────────────────────────────────────────┐
│ crates/can_monitor_driver (USB VID:PID 扫描 · 热插拔重连 · 协议字节流状态机)         │
│   - 22B 配置帧 (0x49 0x3B ... 0x45 0x2E)                                     │
│   - 0x5A CAN/CAN-FD 收发帧 & 0xFF/0xFE 心跳帧 · 粘包/断包同步恢复            │
└─────────────────────────────────────────────────────────────────────────────┘
        │ 紧凑定长 CanFrame (~96B) 经有界无锁队列 (crossbeam-channel) 分发
        ▼
┌─────────────────────────────────────────────────────────────────────────────┐
│ crates/can_monitor_core (零 UI 依赖内核引擎)                                        │
│   ├─► FrameStore       : 分块紧凑内存仓库 (百万帧 ~96MB, 支持增量索引过滤)    │
│   ├─► MergeAggregator  : 按 (通道+ID+类型) 原地聚合, 计算 Δt 与 64B 变化掩码  │
│   ├─► TxScheduler      : 独立高精度周期发送线程 (monotonic 时钟防漂移)        │
│   ├─► TriggerEngine    : 收到指定 ID/数据自动回复应答帧                       │
│   ├─► StatsEngine      : 实时 FPS / 错帧分类 / CAN-FD 精确总线负载率估算      │
│   └─► Replay & Record  : 后台落盘线程 (.asc/.csv/.zlog) & 倍速回放调度        │
└─────────────────────────────────────────────────────────────────────────────┘
        │                                     │
        ▼                                     ▼
┌─────────────────────────────────┐   ┌───────────────────────────────────────┐
│ crates/can_monitor_dbc & can_monitor_proto    │   │ src-tauri (Tauri v2 IPC 桥接层)        │
│  - DBC 多通道解析/信号反向打包   │◄─►│  1. Typed Commands (tauri-specta 生成) │
│  - UDS (ISO-TP 8B/64B + 14229)  │   │  2. 视口分页拉取 (仅返回可见 ~100 行)  │
│  - CANopen (NMT/PDO/SDO/EDS)    │   │  3. 30Hz 差量 Merge & 状态快照         │
│  - SAE J1939 (PGN/BAM/RTS/DM1)  │   │  4. Raw Binary 字节流推实时曲线点      │
└─────────────────────────────────┘   └───────────────────────────────────────┘
                                                      │
                                                      ▼
┌─────────────────────────────────────────────────────────────────────────────┐
│ Frontend (React 19 + TypeScript + Vite)                                     │
│  - dockview       : 1:1 复刻 ZCANPRO 多视图标签/分屏/浮动窗口与布局持久化    │
│  - react-virtual  : 百万行 Trace 虚拟滚动表格 + 合并显示变化字节渐隐高亮     │
│  - uPlot          : 60FPS Canvas2D 实时示波曲线 + 双游标 ΔT/ΔY + 框选缩放    │
│  - zustand + TW   : 工业高密度暗色/亮色双主题工作台                           │
└─────────────────────────────────────────────────────────────────────────────┘
```

### 四条性能与可靠性红线
1. **绝不逐帧 `app.emit()` JSON**：全量历史帧只存在 Rust `FrameStore` 中；前端 Trace 视图仅按滚动位置请求当前可见窗口（约 80~120 行）的切片，WebView 内存恒定低位。
2. **Merge 视图后端聚合 + 30 Hz 差量推送**：在 Rust 中用 `u64` 位图直接记录 0~64 字节哪些位段发生变化，每 33 ms 仅同步脏行，前端无须遍历历史帧。
3. **实时曲线走 Tauri v2 Raw Binary `Response`**：Rust 后端执行 LTTB/Min-Max 降采样后直接返回紧凑二进制 `f64` 缓冲区，前端用 `Float64Array` 零解析开销直接喂给 `uPlot`。
4. **跨平台串口原始模式保障**：Linux 禁止行规范/回显/软流控（`termios` raw）；Windows 配置极短读超时与大输入输出队列（`SetupComm` 64 KB），避免 USB Bulk 包被系统缓存阻塞。

---

## 4. 对标 ZCANPRO 功能清单与三大高层协议规格

### 4.1 基础工作台与核心总线功能

| 模块 | 对标 ZCANPRO 核心体验 | 针对 ZQWL-UCANFD-200U 细化设计 |
| :--- | :--- | :--- |
| **主工作台与停靠布局** | 顶部工具栏、多视图新建、自由拖拽分屏、布局重置、状态栏 | 基于 `dockview` 实现标签/分屏/浮窗与 JSON 布局持久化；底部状态栏展示心跳绿灯、CAN0/CAN1 状态（Normal/Warning/Passive/Bus-Off）、TX/RX 计数、FPS、总线负载率 |
| **设备与双通道配置** | 打开/关闭设备、双通道独立波特率、ISO/Non-ISO、硬件滤波、波特率探测 | 自动列出 `VID:PID=3562:0100` 及序列号；内置 60 MHz 时钟 `SJW/TSEG1/TSEG2/BRP` 采样点计算器；表格化配置每通道 14 组硬件 ID+Mask 滤波器；一键波特率自动探测 |
| **Trace 监控 & 合并显示** | 滚动抓包、合并显示、双通道同屏合并着色、时间戳切换、暂停滚屏 | 合并模式按 `通道+ID+帧类型` 聚合，展示计数、周期 `Δt (ms)` 与**变化字节渐隐高亮**；64B CAN-FD 按每 8 字节视觉分组；单行可直接展开 DBC 信号树 |
| **过滤与高亮搜索** | ID 白/黑名单、区间、通道、方向、帧类型与内容匹配 | 硬件 14 组滤波 + Rust 全局过滤 + 单视图独立过滤三层组合；支持字节掩码高亮与上下搜索跳转 |
| **报文发送中心** | 单次发送、多条周期定时发送、顺序/递增/随机发送 | 独立 Rust TX 调度线程保障周期精度；支持发送列表 JSON 存取与**触发自动应答（Trigger-Reply）**节点仿真 |
| **DBC 解析与信号发送** | 导入 `.dbc` 解析物理量与单位、基于 DBC 打包发送 | 多通道独立绑定多份 `.dbc`；完整支持 Intel/Motorola 字节序、有符号/浮点、Multiplexer 复用、Value Table 枚举；交互式滑块/下拉修改物理值反向发帧 |
| **实时信号曲线** | 多信号实时波形、缩放平移、游标测量 | 基于 `uPlot` 支持 **DBC 信号** 与 **无 DBC 原始字节位段** 同屏绘制、多 Y 轴、双游标 ΔT/ΔY、最值统计、导出 PNG/CSV |
| **统计与负载监控** | 通道利用率、帧统计、错帧统计、Bus-Off 提示 | 按 CAN 2.0 与 CAN-FD 双速率位时间及位填充估算负载率；提供活跃 ID 频次排行与错误趋势 |
| **录制与离线回放** | 报文保存、离线加载回放 | 独立后台流式落盘支持 Vector `.asc`（与 CANoe/ZCANPRO 互通）、`.csv` 及高速 `.zlog`；支持 `0.1x ~ 10x` 倍速离线复盘或受控重放到真实物理总线 |

### 4.2 三大高层协议深度设计（`crates/can_monitor_proto`）

1. **UDS 诊断视图（ISO 15765-2 + ISO 14229-1）**：
   - **ISO-TP 传输层**：完整状态机支持单帧（SF）、首帧（FF，含 >4095B 扩展长度）、连续帧（CF）、流控帧（FC，可配 BS/STmin/N_As/N_Bs/N_Cr），原生兼容 **8B CAN 与 64B CAN-FD**（自动补齐 CAN_DL 填充字节与 BRS 控制）。
   - **UDS 应用层**：物理/功能寻址配置、自动 `0x3E 80` TesterPresent 心跳保活、常用服务模板面板（`10` 会话控制、`11` ECU 复位、`14/19` 读清 DTC、`22/2E` 读写 DID、`27` 安全访问种子密钥插件接口、`31` 例行控制、`34/36/37` 下载流程）、全量 NRC 负响应码中英文释义、简易序列脚本自动执行。
2. **CANopen 协议解析视图（CiA 301 / 302）**：
   - **COB-ID 自动解码**：按标准功能码（高 4 位）+ Node-ID（低 7 位）自动识别并结构化展示 `NMT`（节点启动/停止/预操作/复位）、`SYNC`、`EMCY`（紧急错误码 + 错误寄存器 + 厂商字段）、`TIME`、`TPDO1~4 / RPDO1~4`、`SDO (0x600/0x580)`、`Heartbeat / Boot-up (0x700+ID)`。
   - **SDO 与对象字典**：支持快速传输（Expedited）、分段传输（Segmented）与块传输（Block）完整重组及 Abort Code 释义；支持导入标准 **`.eds` / `.dcf` 电子数据表**，实现对象字典索引/子索引名称翻译、PDO 映射字段展开，以及交互式 SDO 读写与 NMT 主站控制面板。
3. **SAE J1939 协议解析视图（J1939-21 / J1939-71 / J1939-73）**：
   - **29-bit ID 自动拆解**：实时提取 `Priority`、`EDP`、`DP`、`PF`、`PS`、`SA`（源地址），按 PF < 240（PDU1 点对点，PS=目标地址 DA）与 PF ≥ 240（PDU2 广播，PS=群扩展 GE）精确计算 18-bit **PGN**。
   - **传输层多包重组**：完整解析 `TP.CM`（BAM 广播公告 / RTS / CTS / EndOfMsgACK / Abort）与 `TP.DT` 连续数据包，自动拼装超 8 字节长报文并关联原 PGN。
   - **故障诊断与信号字典**：内置常见 PGN 名称与 **DM1 / DM2 现行与历史故障码**解码（Lamp 状态 + SPN / FMI / Occurrence Count），支持挂载 J1939 规范 `.dbc` 展开全部 SPN 物理量与单位。

---

## 5. Cargo Workspace + Tauri v2 目录结构规划

```text
ZQWL/
├── Cargo.toml                         # Rust Workspace 根配置
├── package.json                       # Frontend + Tauri CLI 脚本
├── docs/
│   ├── protocol/                      # 放置官方《ZQWL-USBCANFD 二次开发通讯协议》PDF / SDK
│   ├── protocol_spec_verified.md      # 核对后的二进制帧字段速查文档
│   └── udev/99-can-monitor.rules       # Linux udev 免 sudo 权限与固定设备别名规则
├── crates/
│   ├── can_monitor_core/                     # 零 UI 依赖：CanFrame / FrameStore / Merge / Filter / Stats / TxScheduler
│   ├── can_monitor_driver/                   # ZQWL 协议状态机 / serialport 跨平台驱动 / MockVirtualCanDriver / 可选 SocketCAN
│   ├── can_monitor_dbc/                      # .dbc 解析 / Intel&Motorola&Mux 编解码 / 信号反向打包
│   ├── can_monitor_log/                      # .asc / .csv / .zlog 后台流式录制与精确倍速回放
│   ├── can_monitor_proto/                    # 三大高层协议引擎
│   │   ├── src/uds/                   # ISO-TP (8B/64B) + UDS 服务 + NRC 字典 + 序列脚本
│   │   ├── src/canopen/               # COB-ID 分类 / SDO 重组 / NMT 控制 / EDS 解析器
│   │   └── src/j1939/                 # 29-bit PGN / BAM&RTS-CTS 多包重组 / DM1&DM2 解码
│   └── can_monitor_cli/                      # Phase 0 命令行工具 can_monitor_cli（枚举/配置/双通道回环压测）
├── src-tauri/                         # Tauri v2 桌面宿主机（IPC Commands / Binary Channel / tauri-specta）
├── src/                               # React 19 + TypeScript + Vite 前端
│   ├── layout/                        # dockview 主工作台、工具栏、状态栏、布局存取
│   ├── stores/                        # zustand 全局连接/通道/配置状态
│   ├── bindings/                      # tauri-specta 自动生成的强类型 IPC 接口
│   └── panels/                        # Trace / Merge / Tx / DeviceConfig / Filter / Dbc / Plotter / Stats / Replay / Uds / CanOpen / J1939
└── .github/workflows/                 # Linux + Windows 双平台自动编译与测试流水线
```

---

## 6. 分阶段开发里程碑与验收标准

### Phase 0：协议核对与本机实机闭环验证（3 ~ 5 天）
- **核心任务**：
  1. 将官方《ZQWL-USBCANFD 二次开发通讯协议》/ SDK 放入 `docs/protocol/`，逐字节整理核实功能码、22B 配置帧、`0x5A` CAN/CAN-FD 收发帧、心跳帧、时间戳单位及错误帧格式，产出 `docs/protocol_spec_verified.md`。
  2. 初始化 Cargo Workspace（`can_monitor_core`、`can_monitor_driver`、`can_monitor_cli`）与 Linux `udev` 规则。
  3. 开发 `can_monitor_cli` 命令行工具：扫描 `3562:0100`、查询设备信息/序列号、配置 CAN0/CAN1 波特率与 14 组硬件滤波。
  4. **本机实机双通道闭环测试**：物理短接本机设备的 CAN0 与 CAN1（拨上 120Ω 终端电阻），测试经典 CAN 500k 与 CAN-FD 1M/5M（64B + BRS）双向收发。
- **验收标准**：协议所有命令与官方规范 100% 核对一致；CAN0↔CAN1 连续对发 10 万帧零丢帧、零错位，输出吞吐与延迟实测报告。

### Phase 1：Tauri v2 骨架、双平台驱动与最小可用 MVP（1.5 ~ 2 周）
- **核心任务**：
  1. 搭建 Tauri v2 + React 19 + Vite + `dockview` + `tauri-specta` 工程骨架，打通 Linux/Windows 双端编译。
  2. 实现 `MockVirtualCanDriver`（可模拟双通道 20,000 fps 流量与回环）及 `FrameStore` 视口分页 IPC。
  3. 实现主工作台（顶部工具栏、Dock 容器、底部状态栏）、设备管理与双通道配置对话框（含 60 MHz 波特率/采样点计算器）。
  4. 实现基础 Trace 滚动虚拟列表与快捷单发/定时周期发送面板；实现 USB 热插拔断线自动检测与重连。
- **验收标准**：插入本机设备一键打开 CAN0/CAN1 完成真实收发；拔线不崩溃；Mock 驱动 20,000 fps 灌流下前端滚动流畅、内存平稳。

### Phase 2：对标 ZCANPRO 核心监控、过滤与统计体验（2 周）
- **核心任务**：
  1. 监控视图升级：后端 `MergeAggregator` + 30 Hz 差量同步，前端实现**合并显示模式**、64B 变化字节渐隐高亮、帧周期 `Δt`、多时间戳格式与 64B 分组渲染。
  2. 三级过滤与搜索：14 组硬件滤波配置面板 + 全局/视图级软件过滤条（ID/范围/通道/方向/类型/Payload 掩码）+ 高亮搜索跳转。
  3. 高级发送中心：多条定时发送表、递增/随机数据规则、触发自动应答（Trigger-Reply）、JSON 方案保存与导入。
  4. 统计与工具：通道总线负载率实时监测、错误帧分类与活跃 ID 排行视图、波特率自动探测工具。
- **验收标准**：50 万帧缓存下筛选、搜索与切换合并模式响应 `< 150 ms`；日常 CAN/CAN-FD 监控发送体验完整对标 ZCANPRO。

### Phase 3：DBC 数据库、高速实时曲线与录制回放（2 ~ 2.5 周）
- **核心任务**：
  1. `crates/can_monitor_dbc`：标准 `.dbc` 加载、多通道绑定、Trace/Merge 行内展开物理量/单位/枚举、交互式 DBC 信号打包发送面板。
  2. 实时曲线视图（`uPlot` + Tauri Binary Channel）：支持 DBC 信号与无 DBC 原始位段绘图、多 Y 轴、滚轮缩放平移、双游标 ΔT/ΔY、截图/CSV 导出。
  3. `crates/can_monitor_log`：独立线程流式录制 `.asc`（Vector 兼容）/ `.csv` / `.zlog`；离线 0.1x~10x 倍速回放至监控与曲线视图，支持受控重放到物理总线。
- **验收标准**：标准 CAN/CAN-FD DBC（含 Intel/Motorola/有符号/Multiplex）编解码单测 100% 通过；8 路 100 Hz 信号实时曲线稳定 60 FPS；`.asc` 文件可与 CANoe/ZCANPRO 互通。

### Phase 4：三大高层协议模块（UDS / CANopen / SAE J1939）（3 ~ 3.5 周）
- **核心任务**：
  1. **UDS 诊断模块（约 1.5 周）**：实现 `can_monitor_proto::uds`（ISO-TP 8B/64B 全状态机 + 常用服务 + NRC 释义 + TesterPresent 保活 + 诊断脚本序列）及 UDS 诊断视图。
  2. **CANopen 模块（约 1 周）**：实现 `can_monitor_proto::canopen`（COB-ID 自动分类、SDO 快速/分段/块传输重组、NMT 控制、EDS/DCF 解析）及 CANopen 节点监控与 SDO 读写视图。
  3. **SAE J1939 模块（约 1 周）**：实现 `can_monitor_proto::j1939`（29-bit PGN 拆解、TP.CM BAM/RTS-CTS 多包重组、DM1/DM2 故障码解码、J1939 DBC 关联）及 J1939 监控视图。
  4. （可选附带）轻量 CAN0↔CAN1 双通道透传中继开关，方便做两路实机自测与协议验证。
- **验收标准**：三大协议均配备完整 Rust 单元测试（涵盖多帧重组、异常超时、边界分包）及 Mock/双通道闭环集成测试；UI 视图可与 Trace 视图联动追踪原始帧。

### Phase 5：双平台加固、压测与打包发布（1 ~ 1.5 周）
- **核心任务**：
  1. 长时间双通道高负载稳定性压测（Rust 内存/句柄检测 + WebView 长跑内存监控 + 时间戳回绕测试）。
  2. 工业明/暗双主题、快捷键体系（对齐 ZCANPRO 常用习惯）、工作区布局与用户配置持久化打磨。
  3. Linux（Arch `PKGBUILD` + `AppImage` + `udev` 安装脚本）与 Windows（MSI / NSIS `.exe` 安装包 + GitHub Actions CI）打包验证。
- **验收标准**：Linux 与 Windows 双端一键安装运行，连续高负载运行内存无泄漏，附完整用户手册。

---

## 7. 关键工程风险与应对预案

| 风险项 | 影响 | 应对措施 |
| :--- | :--- | :--- |
| **WebView 高频渲染掉帧** | 5 Mbps 双通道流量导致界面卡死 | 严格遵守视口分页拉取 + 30 Hz 差量同步 + Binary 曲线流；禁止前端存储百万级全量数组 |
| **Windows 串口吞吐与驱动差异** | Windows COM 读延迟高或驱动识别异常 | 在 `can_monitor_driver` 针对 Windows 显式调大 `SetupComm` 缓冲并设置合适 `COMMTIMEOUTS`；优先依赖系统自带 `usbser.sys` 并附兼容 INF 说明 |
| **三大高层协议复杂度膨胀** | 周期拉长、维护困难 | `can_monitor_proto` 中 `uds` / `canopen` / `j1939` 完全解耦为独立子模块，共享统一 `CanFrame` 订阅流，逐个交付与单测验证 |
| **协议文档与实机固件细节偏差** | 个别字段或错误帧与文档有出入 | Phase 0 先用 `can_monitor_cli` 在本机 `/dev/ttyACM0` 上对每条命令与 CAN0↔CAN1 实测验证后再冻结接口 |

---

## 8. 立即行动（Phase 0 启动步骤）

1. 将手头的智嵌物联官方 **《ZQWL-USBCANFD 二次开发通讯协议》PDF 或 SDK 压缩包** 放入工作区目录 `docs/protocol/`。
2. 告知我文件已就位，我将立即解析官方文档、核对全部帧格式，并初始化 Rust Cargo Workspace 与 `can_monitor_cli` 实机验证工具，直接对接本机 `/dev/ttyACM0` 跑通首次握手与双通道收发测试。
