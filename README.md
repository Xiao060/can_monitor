# ZQWL CAN-FD Pro (`v1.0.0`)

面向智嵌物联 **ZQWL-UCANFD-200U**（及同系列 1/2/4 通道 USB 转 CAN/CAN-FD 分析仪）的跨平台高性能桌面上位机。采用 **Rust + Tauri v2 + React 19 + dockview + uPlot** 架构，原生支持 **Linux** 与 **Windows**，功能全面对标 ZCANPRO 并内置 **UDS / CANopen / SAE J1939** 三大高层协议。

---

## 核心功能一览

- **多屏与高分屏工作台**：`dockview` 窗口内自由分屏与布局记忆、任意子窗口一键弹出为**独立系统窗口**（支持拖拽至副屏、窗口置顶、跨屏状态联动与一键归位），以及全局字体缩放（`80%–180%`）与独立菜单/标签栏尺寸预设。
- **设备与双通道管理**：自动识别 `VID:PID=3562:0100..0105`，支持经典 CAN（5k–1M）与 CAN-FD+BRS（最高 5M/64B）、60 MHz 自定义波特率/采样点自动求解、一键波特率探测、默认免写 Flash 启动、USB 拔插断线自动重连、**CAN0 ↔ CAN1 软件透传中继**及 20,000 fps Mock 虚拟压测模式。
- **监控与合并显示**：百万级虚拟滚动 Trace 视图、按 `(通道+ID+类型)` 聚合的合并显示与 64B 变化字节渐隐高亮、硬件 14 组 ID+Mask 滤波 + 软件区间/黑名单/Payload 通配符过滤、关键字高亮上下跳转。
- **报文发送中心**：单次/定次发送、多路独立高精度周期定时发送、递增/随机数据规则、触发自动应答（Trigger-Reply）及发送方案 JSON 导入导出。
- **DBC 数据库与交互发送**：系统原生文件对话框导入 `.dbc`（自动识别 **UTF-8 / UTF-16 / GB18030(GBK)** 编码，兼容老版 Windows 中文注释）、Intel/Motorola/有符号/浮点/Multiplexer `M/mN`/`VAL_` 枚举/CAN-FD 64B 全解析、滚动/合并双视图行内解码及交互式物理量滑块打包发帧（内置示例 DBC）。
- **实时信号曲线（uPlot）**：支持最多 16 路 DBC 信号或无 DBC 原始 Bit 切片、左右独立双 Y 轴（`Y1`/`Y2`）、Min-Max 峰谷降采样、双游标 `ΔT / ΔY` 测量，并通过原生保存对话框导出 PNG 与 CSV。
- **流式录制与倍速回放**：原生保存/打开对话框支持 Vector `.asc`、`.csv`、二进制 `.zlog` 一键录放；独立 I/O 线程无阻塞落盘，支持 `0.1x–10x` / 极速 `0x` 离线注入监控与曲线或受控重放至物理总线。
- **三大高层协议**：
  - **UDS 诊断**：ISO-TP（8B CAN & 64B CAN-FD 填充/逃逸单帧/32-bit 首帧/`NRC 0x78` 等待）、全量中英文 NRC 字典、DTC 状态位解析、`0x27` 种子密钥生成、`0x3E 80` 自动保活、诊断序列脚本及内置模拟 ECU。
  - **CANopen**：COB-ID 自动分类、在线节点与心跳周期监控、EDS/DCF 导入（内置 CiA 402 示例）、NMT/SYNC 控制、SDO 快速与分段读写。
  - **SAE J1939**：29-bit ID 拆解 18-bit PGN/SA/DA、`TP.CM` (BAM/RTS-CTS) + `TP.DT` 多包重组、DM1/DM2 故障灯与 SPN/FMI/OC 故障码解析、`PGN 59904` 主动请求。

---

## 快速开始

### 1. Linux 串口权限配置（强烈建议）
安装 `udev` 规则以避免 `ModemManager` 占用 `/dev/ttyACM0` 并免 `sudo` 访问：
```bash
chmod +x scripts/install-udev.sh
./scripts/install-udev.sh
```
重新插拔分析仪 USB 线即可生效。

### 2. 开发模式运行
```bash
npm install
npm run tauri dev
```

### 3. 生产构建与打包
- **快速编译独立 Release 二进制**（输出至 `target/release/zqwl-canfd-pro`）：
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
- **命令行硬件诊断工具 (`zqwl-probe`)**：
  ```bash
  cargo run -p zqwl-cli -- scan
  ```

---

## 常用快捷键（对齐 ZCANPRO 习惯）

| 快捷键 | 功能 |
| :--- | :--- |
| `F5` | 启动 / 停止所选 CAN 通道 |
| `Space` | 暂停 / 恢复监控滚屏（非输入框焦点时） |
| `Ctrl + L` | 清空当前帧缓存 |
| `Ctrl + R` | 一键开始 / 停止流式录制 (`.asc`) |
| `Ctrl + 1 ~ 8` | 快速切换：监控 / 曲线 / DBC / 录放 / UDS / CANopen / J1939 / 统计 |
| `Ctrl + = / - / 0` | 高分屏全局字体放大 / 缩小 / 复位 100%（也可点顶栏显示器图标独立调节菜单栏尺寸） |
| `Enter` / `Shift+Enter` | 在高亮关键字输入框内跳转下一条 / 上一条匹配帧 |

---

## 仓库结构

- `crates/zqwl-core`：无 UI 核心类型、波特率求解器、`FrameStore`（环形缓冲/合并/过滤/统计）
- `crates/zqwl-driver`：ZQWL 二进制通讯协议、跨平台串口驱动、`CanSession`、`PlotStore`、`ReplayEngine`、`ProtoHub`
- `crates/zqwl-dbc`：Vector `.dbc` 解析与 Intel/Motorola/Mux 编解码引擎
- `crates/zqwl-log`：`.asc` / `.csv` / `.zlog` 流式录制与日志加载
- `crates/zqwl-proto`：UDS (ISO-TP + 14229)、CANopen (CiA 301/302 + EDS)、SAE J1939 引擎
- `crates/zqwl-cli`：命令行硬件探测与 CAN0↔CAN1 压测工具 `zqwl-probe`
- `src-tauri` & `src`：Tauri v2 桌面宿主机与 React 19 + TypeScript 前端工作台
