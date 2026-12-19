# CAN Monitor (`v1.1.1`)

面向多品牌 CAN / CAN-FD 分析仪的跨平台高性能桌面上位机，原生支持 **同星智能 TOSUN TSMaster**（TC1011/TC1014/TC1016/TC1026/TC1034 等 1/2/4 通道 CAN/CAN-FD 硬件）、**安富莱 Armfly H7-TOOL**（均内置纯 Rust 原生 USB HID 驱动，零外部库开箱即用）、**PEAK-System PCAN-USB / PCAN-USB FD**、任意 **Linux SocketCAN** 设备以及 **智嵌物联 ZQWL-UCANFD** 系列分析仪。采用 **Rust + Tauri v2 + React 19 + dockview + uPlot** 架构，原生支持 **Linux** 与 **Windows**，功能全面对标 ZCANPRO，集成高速 **BLF / ASC / CSV / ZLOG** 离线日志分析、**DBC / AUTOSAR ARXML / CDD** 解析以及 **UDS（全部 27 项服务）/ CANopen / SAE J1939** 三大高层协议。

---

## 核心功能一览

- **多屏与高分屏工作台**：`dockview` 窗口内自由分屏与布局记忆、任意子窗口一键弹出为**独立系统窗口**（支持拖拽至副屏、窗口置顶、跨屏状态联动与一键归位），以及全局字体缩放（`80%–180%`）与独立菜单/标签栏尺寸预设。
- **多品牌分析仪与通道管理**：
  - **同星智能 TOSUN TSMaster 硬件 (`tsmaster://`)**：**内置纯 Rust 原生 USB HID 驱动，开箱即用、零外部 `.dll`/`.so` 安装**（Linux 通过内核 `/dev/hidrawX` 直连并支持自动恢复被占用的 `usbhid`，Windows 通过系统自带 `hid.dll` + `setupapi.dll` 直连），完整支持 TC1011/TC1012/TC1013/TC1014/TC1016（`TOSUN HS CANFD4.LIN2`）/TC1017/TC1018/TC1026/TC1034/TC1113/TC1114 等主流 CAN-FD 硬件的 1/2/4 通道自适应、经典 CAN / ISO CAN-FD+BRS（实测 1M/5M 64B >5,000 fps 零丢帧）、40 MHz 位时序求解、逐通道 120Ω 内置终端电阻开关与一键波特率探测；如接入老旧非 CAN-FD 型号（或设置 `TSCAN_FORCE_LIB=1`），自动无缝回退至动态加载的官方 `libTSCAN`。
  - **安富莱 Armfly H7-TOOL (`h7tool://`)**：**内置纯 Rust 原生 USB HID 驱动，零外部 `.dll`/`.so` 依赖**（自动识别 `VID:PID=C251:F00A` 通信接口，Linux 通过 `/dev/hidrawX`、Windows 通过 `hid.dll` + `setupapi.dll` 直连），支持 STM32H750 FDCAN 全预设位时序求解（经典 CAN 5k–1M 与 CAN-FD+BRS 最高 5M/64B）、自动合帧发送、硬件 `ECR/PSR`（TEC/REC 与总线错误状态）实时监控及硬件时间戳锚定。
  - **PEAK PCAN-USB / 通用 SocketCAN**：Linux 下原生支持 `PF_CAN` / `CAN_RAW`（自动识别 `VID:PID=0C72:000C` `PCAN-USB`、`PCAN-USB FD`、Kvaser、Candlelight/`gs_usb`、`vcan*` 等 `socketcan://can*` 接口，含内核级滤波、错误帧 `BusState/TEC/REC` 与 Polkit 波特率拉起）；Windows 下自动动态加载 `PCANBasic.dll` 支持 `pcan://PCAN_USBBUS1..8`。
  - **智嵌 ZQWL 系列**：自动识别 `VID:PID=3562:0100..0105`，支持经典 CAN（5k–1M）与 CAN-FD+BRS（最高 5M/64B）、60 MHz 自定义波特率/采样点自动求解、一键波特率探测、默认免写 Flash 启动、USB 拔插断线自动重连、**CAN0 ↔ CAN1 软件透传中继**。
  - **离线仿真**：内置 20,000 fps Mock 虚拟压测模式。
- **监控、合并显示与位布局检查器**：百万级虚拟滚动 Trace 视图、按 `(通道+ID+类型)` 聚合的合并显示与 64B 变化字节渐隐高亮、**可拖拽调整各列宽度**、**监控窗口内置右侧 8-bit 位布局图 / 字节表**（左右分栏实时查看选中帧的逐位信号布局与字节数据）；支持硬件 14 组 ID+Mask 滤波、软件区间/`id@channel`/黑名单/Payload 通配符/错误帧过滤、关键字高亮上下跳转、右键菜单（按 ID/通道快速过滤、行染色、多选复制/导出 CSV）以及工具栏**一键导出报文**（`.asc` / `.csv` 含 DBC 解码列 / `.zlog`）。
- **高速 BLF 与离线日志模式**：直接导入 Vector **`.blf`**（列式存储 + 高速解压）、**`.asc`**、**`.csv`**、**`.zlog`** 离线日志在实时监控窗口内查看，支持时间范围过滤、多列排序、视图内搜索、`Ctrl+G` 按相对秒数跳转最近帧、一键导入离线信号至 uPlot 曲线，并支持加载 **Vector `.cdd`** 自动对离线报文进行被动 ISO-TP/UDS 重组、服务名称解析与 NRC 标注。
- **统一报文发送中心**：快捷发送与定时周期合并为统一的行内可编辑发送列表，每条报文均可就地编辑通道、ID、帧格式（STD/EXT/RTR/FD/BRS）、数据载荷、变化规则（静态/递增/随机）与发送周期/次数，并各自提供**单独发送按钮**与**周期发送勾选**；同时支持触发自动应答（Trigger-Reply）及发送方案 JSON 导入导出。
- **DBC / AUTOSAR ARXML 数据库与交互发送**：系统原生文件对话框导入 `.dbc`（自动识别 **UTF-8 / UTF-16 / GB18030(GBK)** 编码，兼容老版 Windows 中文注释）与 **AUTOSAR `.arxml` / SDB**（多 Cluster 解析及基于观测报文 ID 的**自动通道匹配**）、Intel/Motorola/有符号/浮点/Multiplexer `M/mN`/`VAL_` 枚举/CAN-FD 64B 全解析、滚动/合并双视图行内解码及交互式物理量滑块打包发帧（内置示例 DBC）。
- **实时信号曲线（uPlot）**：支持最多 16 路 DBC/ARXML 信号或无数据库原始 Bit 切片（兼容实时流与离线日志导入）、左右独立双 Y 轴（`Y1`/`Y2`）、Min-Max 峰谷降采样、双游标 `ΔT / ΔY` 测量，并通过原生保存对话框导出 PNG 与 CSV。
- **无头 CLI + MCP Server + GUI 共享本机 API (`can_monitor_cli` & `127.0.0.1:17921`)**：
  - **无窗口独立运行**：纯 Rust 无 GUI 依赖（~3 MB，不依赖 GTK/WebKit），支持脚本抓包/离线日志分析与标准 `stdio` MCP（14 个工具）。
  - **开着窗口共享串口**：桌面端启动后自动在仅本机 `127.0.0.1:17921` 提供带随机令牌与防 CSRF 保护的 HTTP/JSON & MCP RPC 接口；`can_monitor_cli mcp` 与 CLI 自动发现并透明共享桌面端的实时会话与 DBC，无需断开窗口即可让本机 AI 边看边分析。
- **三大高层协议**：
  - **UDS 诊断**：完整覆盖 **ISO 14229-1 (2013/2020) 全部 27 项标准服务**（`0x10-0x87` 按 6 大功能组分类的 ZCANPRO 风格服务树与结构化参数表单）、物理/功能寻址（`0x7DF`）、ISO-TP（8B CAN & 64B CAN-FD 填充/逃逸单帧/32-bit 首帧/`NRC 0x78` 等待/BS·STmin·P2·P2* 配置）、13 项子功能抑制正响应位、全量中英文 NRC 字典（含 2020 认证码）、`0x19` 全 28 项 DTC 子功能解析、`0x27` 任意安全级别自动算 Key、`0x3E 80` 自动保活、诊断序列脚本及支持全 27 项服务的内置模拟 ECU。
  - **CANopen**：COB-ID 自动分类、在线节点与心跳周期监控、EDS/DCF 导入（内置 CiA 402 示例）、NMT/SYNC 控制、SDO 快速与分段读写。
  - **SAE J1939**：29-bit ID 拆解 18-bit PGN/SA/DA、`TP.CM` (BAM/RTS-CTS) + `TP.DT` 多包重组、DM1/DM2 故障灯与 SPN/FMI/OC 故障码解析、`PGN 59904` 主动请求。

---

## 快速开始

### 1. Linux USB/串口权限配置（强烈建议）
安装 `udev` 规则以避免 `ModemManager` 占用 `/dev/ttyACM0` 并免 `sudo` 访问 ZQWL（`VID=3562`）、TOSUN TSMaster（`VID=5453`）与 Armfly H7-TOOL（`VID:PID=C251:F00A`）硬件：
```bash
chmod +x scripts/install-udev.sh
./scripts/install-udev.sh
```
> **TOSUN TSMaster & Armfly H7-TOOL 硬件说明（零外部库开箱即用）**：
> - **默认原生 USB HID 模式**：主流同星 CAN-FD USB 分析仪（TC1011/TC1012/TC1013/TC1014/TC1016/TC1026/TC1034/TC1113/TC1114 等）以及 **Armfly H7-TOOL** 均已内置纯 Rust 原生 USB HID 驱动，**Linux 与 Windows 均无需安装厂商上位机或任何 `.so`/`.dll`**（Linux 仅需执行上方一次性 `install-udev.sh` 授予 `VID=5453` / `VID=C251` 读写权限）。
> - **可选 `libTSCAN` 自动兜底**：仅当接入极少数早期非 CAN-FD 同星型号（如 SJA1000/MCP2515/MCP2517）或显式设置 `TSCAN_FORCE_LIB=1` 时，程序会自动尝试从已安装 TSMaster 目录、`./libs/tsmaster/`、`/usr/local/lib/` 或 `TSCAN_LIB_PATH` 动态加载 `libTSCAN.dll`/`libTSCANApiOnLinux.so`（+ `libTSH`）。

### 2. 开发模式运行
```bash
npm install
npm run tauri dev
```

### 3. 生产构建与打包
- **快速编译独立 Release 二进制**（输出至 `target/release/can_monitor`）：
  ```bash
  npm run build:bin
  ```
- **通用 Tauri 打包**（Linux 生成 AppImage/deb/rpm，Windows 生成 NSIS `.exe` / `.msi`）：
  ```bash
  npm run tauri build
  ```
- **Arch Linux 原生包**：
  ```bash
  cd packaging/arch && makepkg -si
  ```
- **无头 CLI / MCP Server (`can_monitor_cli`)**：
  ```bash
  cargo build --release -p can_monitor_cli
  # 输出至 target/release/can_monitor_cli（无 GUI 依赖）
  ```

---

## 无头 CLI、本机 AI (MCP Server) 与 GUI 共享串口 API

支持两种无缝切换的模式：
1. **桌面窗口未打开**：`can_monitor_cli` 直接独占硬件（或分析离线 `.blf/.asc/.csv/.zlog`）完成无头抓包、解码、发帧、UDS/CANopen 诊断。
2. **桌面窗口已打开**：桌面端自动在 `127.0.0.1:17921`（冲突时自动顺延空闲端口）启动本机共享 API，状态栏右下角显示 **`API :17921`**（点击可查看/复制 URL、随机 Token 与 `curl` 示例）。`can_monitor_cli mcp`（默认自动模式）以及 `capture` / `send` / `uds` / `sdo` 会**自动发现并共享桌面端的实时会话与 DBC**，不再产生设备占用冲突；也可传 `--gui` 强制共享或 `--standalone` 强制独立运行，或通过 `CAN_MONITOR_API_DISABLE=1` 关闭桌面端本机 API。

### 常用无头 CLI & GUI 共享命令

```bash
# 1. 查看正在运行的桌面端本机 API 地址、Token 与 curl 示例
./target/release/can_monitor_cli api-info

# 2. 查看桌面端实时连接状态、帧数与已加载 DBC
./target/release/can_monitor_cli status --json

# 3. 扫描已连接的 CAN/CAN-FD 分析仪（TSMaster / H7-TOOL / PCAN / SocketCAN / ZQWL，输出 JSON）
./target/release/can_monitor_cli scan --json

# 4. 实时抓包 3 秒并输出 AI 摘要 JSON（窗口已连接时自动共享窗口会话，否则直连硬件）
./target/release/can_monitor_cli capture --arb 500k --data 2000k --seconds 3 \
  --dbc motor.dbc --save capture.asc --json

# 5. 离线分析已有 .blf / .asc / .csv / .zlog 日志（无需硬件）
./target/release/can_monitor_cli analyze capture.blf --dbc motor.dbc --json

# 6. 按原始 ID 或按 DBC 物理信号打包发帧，并可选等待应答
./target/release/can_monitor_cli send --ch 0 --id 0x100 --payload "11 22 33 44" --listen-ms 200 --json
./target/release/can_monitor_cli send --demo-dbc --msg VCU_DriveCmd \
  --sig MotorSpeedRpm=3000 --sig MotorTorqueNm=50 --sig DriveMode=1 --json

# 7. 执行 UDS 诊断序列（支持 --fd --brs；不接硬件时可加 --virtual-ecu 测试）
./target/release/can_monitor_cli uds --tx-id 0x7E0 --rx-id 0x7E8 \
  --req "10 03" --req "22 F1 90" --req "19 02 FF" --json

# 8. 执行 CANopen SDO 读写
./target/release/can_monitor_cli sdo --node 1 --index 0x1008 --sub 0 --json
```

### 直连桌面端本机 HTTP/JSON API（与 GUI 共享会话）

桌面端仅监听 `127.0.0.1`，拒绝任何含 `Origin` 头的浏览器跨站请求（防 CSRF），并通过单次启动随机 Token 鉴权（自动写入用户私有 `0600` 发现文件 `$XDG_RUNTIME_DIR/can-monitor-api.json` 或 `%LOCALAPPDATA%\can_monitor\local-api.json`）：

| 端点 | 说明 |
| :--- | :--- |
| `GET /health` | 存活探测与当前串口连接状态（免鉴权，无敏感报文数据） |
| `GET /api/status` | 当前连接、总线状态、TEC/REC、FPS 与已加载数据库状态 |
| `GET /api/summary?waitMs=500&sampleLimit=20` | AI 友好的总线聚合摘要（ID 周期、DBC 信号统计、CANopen、J1939 DM1） |
| `GET /api/tools` | 列出全部 14 个工具 JSON Schema |
| `POST /api/tools/<tool_name>` | 直接调用任意工具（如 `can_query_frames`、`can_send_frame`、`can_uds_exchange`、`can_load_dbc`） |
| `POST /rpc` | 标准 MCP JSON-RPC 2.0 HTTP 端点 |

### 本机 AI MCP Server 配置（Antigravity / Claude / Cursor 等）

在 MCP 客户端配置文件中加入以下 `stdio` 服务即可直接调用 14 个 CAN 工具（桌面端开着时自动共享窗口串口，关闭时自动切换为无头直连模式）：

```json
{
  "mcpServers": {
    "can_monitor": {
      "command": "/path/to/can_monitor/target/release/can_monitor_cli",
      "args": ["mcp"]
    }
  }
}
```

---

## 常用快捷键（对齐 ZCANPRO 习惯）

| 快捷键 | 功能 |
| :--- | :--- |
| `F5` | 启动 / 停止所选 CAN 通道 |
| `Space` | 暂停 / 恢复监控滚屏（非输入框焦点时） |
| `Ctrl + L` | 清空当前帧缓存 |
| `Ctrl + G` | 离线日志按相对秒数定位最近帧 |
| `Ctrl + 1 ~ 7` | 快速切换：监控 / 曲线 / DBC / UDS / CANopen / J1939 / 统计 |
| `Ctrl + = / - / 0` | 高分屏全局字体放大 / 缩小 / 复位 100%（也可点顶栏显示器图标独立调节菜单栏尺寸） |
| `Enter` / `Shift+Enter` | 在高亮关键字输入框内跳转下一条 / 上一条匹配帧 |

---

## 仓库结构

- `crates/can_monitor_core`：无 UI 核心类型、波特率求解器、`FrameStore`（环形缓冲/合并/过滤/统计）
- `crates/can_monitor_driver`：多品牌硬件驱动（TOSUN TSMaster 原生 USB HID + `libTSCAN` 兜底、Armfly H7-TOOL 原生 USB HID、Linux SocketCAN、Windows PCANBasic、ZQWL 串口二进制协议）、`CanSession`、`PlotStore`、`ProtoHub` 与本机共享 API (`LocalApiServer`)
- `crates/can_monitor_dbc`：Vector `.dbc` 与 AUTOSAR `.arxml`/SDB 解析、自动通道匹配及 Intel/Motorola/Mux 编解码引擎
- `crates/can_monitor_log`：高速列式离线日志存储（`.blf` / `.asc` / `.csv` / `.zlog`）、Vector `.cdd` 被动 ISO-TP/UDS 重组及报文导出引擎
- `crates/can_monitor_proto`：UDS (ISO-TP + 14229)、CANopen (CiA 301/302 + EDS)、SAE J1939 引擎
- `crates/can_monitor_cli`：无头 CLI 与标准 `stdio` MCP Server (`can_monitor_cli`)，支持硬件探测、抓包/离线日志 AI 摘要、DBC/ARXML/UDS/CANopen 自动化与 CAN0↔CAN1 压测
- `src-tauri` & `src`：Tauri v2 桌面宿主机与 React 19 + TypeScript 前端工作台
