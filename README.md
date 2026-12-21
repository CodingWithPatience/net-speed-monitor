# NetSpeedMonitor

轻量级 Windows 11 网速监控工具：原生 Win32 窗口、GDI 自绘、托盘常驻、无管理员权限要求。默认悬浮条位于主显示器右下角（任务栏上方），支持拖到屏幕边缘后半隐藏，并在悬停或点击时展开。

仓库：<https://github.com/CodingWithPatience/net-speed-monitor>

完整的交互、数据口径与模块设计见 [DESIGN.md](DESIGN.md)。调整功能时请同步更新该文档与测试。

## 功能

- 默认每秒刷新上行、下行速率；可在托盘菜单选择 0.5／1／2／5 秒。
- 速率单位可在字节每秒（`B/s`、`KB/s`、`MB/s`、`GB/s`，1024 进位）和比特每秒（`bps`、`Kbps`、`Mbps`、`Gbps`，1000 进位）之间切换。
- 托盘图标、动态 tooltip（悬停显示实时速度）、原生右键菜单。
- 紧凑悬浮条：190 × 26 逻辑像素，始终置顶、无边框、无标题栏、不占任务栏按钮；**下行速率在左、上行速率在右**。
- 主题可选深色（默认）、浅色或跟随 Windows 应用主题。
- 贴边半隐藏：左／右屏幕边缘仅留约 16 dp 标签，悬停约 150 ms 滑出，离开后约 550 ms 收回。
- 整个紧凑条可自由拖动；靠近工作区边缘 12 dp 内自动吸附，松手后保存位置。
- 点击紧凑条打开详情卡：大号上／下行速率、近 60 秒速率曲线、当前统计网卡、今日累计流量、“暂停／继续”按钮、“菜单”按钮。曲线 X 轴固定为 60、45、30、15、0 秒；Y 轴分两等份，刻度只显示数字，顶刻度按最近 60 秒峰值向上取整到最高位（如峰值 5.8 → 6、58 → 60、585 → 600，中线为顶刻度一半），曲线按“实际速率 ÷ 顶刻度”定位（峰值 580 位于顶刻度 600 的 580/600 高度），右上角另显示带单位的峰值（如 `峰值 5.8 MB/s`）来说明单位。
- 全屏自动隐藏为可选项，**默认关闭**；开启后仅在检测到前台全屏应用时隐藏悬浮条，退出全屏后恢复。
- 自动选择活动物理网卡并排除回环、隧道和虚拟接口；也可从菜单手动指定任意接口（包括 VPN）。
- 开机启动（当前用户，HKCU `Run`）、单实例、Explorer 重启后自动恢复托盘图标。
- 设置保存到 `%LOCALAPPDATA%\NetSpeedMonitor\config.json`；今日累计流量保存到同目录的 `traffic.json`；不使用数据库。
- 不做抓包、不发送遥测、不主动联网、不需要驱动或管理员权限。

### 界面示意

以下截图来自本机 Windows 11 开发环境，实际外观随系统和 DPI 缩放变化。

紧凑条（悬停时）：

![紧凑条](docs/images/compact-bar.png)

贴边收起后的标签：

![贴边标签](docs/images/edge-tab.png)

点击紧凑条打开的详情卡（深色主题，含 60 秒曲线与今日流量）：

![详情卡](docs/images/detail-card.png)

浅色主题和比特/秒单位的界面示意：

![浅色详情卡](docs/images/detail-card-light.png)

![浅色紧凑条（Kbps）](docs/images/compact-bar-bits-light.png)

原生右键菜单：

![右键菜单](docs/images/context-menu.png)

## 使用

1. 运行 `net-speed-monitor.exe`。首次启动时悬浮条完整显示在右下角，约 2.5 秒后自动收起到右侧屏幕边缘。
2. 鼠标移到贴边标签上，或点击标签，展开紧凑条。
3. 点击紧凑条打开详情卡；按 `Esc`、点击关闭按钮或点击卡片外部收起。
4. 按住紧凑条拖动；松手在屏幕边缘附近会吸附。在托盘右键菜单或详情卡的“菜单”中可关闭“贴边自动收起”，这时小条会一直完整显示。
5. 托盘图标可能在 Windows 11 的折叠区中。可在“设置 → 个性化 → 任务栏 → 其他系统托盘图标”中打开，或把图标拖到任务栏。
6. 在托盘菜单的“刷新间隔”“速率单位”“主题”子菜单中调整显示偏好；“全屏时自动隐藏”默认不勾选，需要时再开启。

Windows 11 不允许程序自动把图标固定到任务栏，首次使用需由用户在系统设置中允许显示托盘图标。

### 安装到 Program Files（本机部署）

本机工作区构建产物会继承 `Low Mandatory Level`，从资源管理器启动时可能被 SmartScreen 拦截。已验证的部署方式：

1. 以管理员身份创建目录 `C:\Program Files\NetSpeedMonitor`；
2. 将 `target\release\net-speed-monitor.exe` 复制到该目录；
3. 把目录和 exe 设为 Medium integrity level，例如：

```powershell
icacls "C:\Program Files\NetSpeedMonitor" /setintegritylevel "(OI)(CI)Medium"
icacls "C:\Program Files\NetSpeedMonitor\net-speed-monitor.exe" /setintegritylevel Medium
```

重新构建后需要重新复制并设置 Medium。上述步骤只解决本机完整性标签导致的拦截；对外分发时仍建议使用代码签名来获得 SmartScreen 信誉。安装后的程序会自动用当前 exe 路径修正开机启动项。

### 托盘菜单

- **暂停／继续**：暂停时冻结当前显示值；继续后从新基线开始采样。
- **选择网卡** → **自动选择（物理网卡）**：汇总所有符合条件的活动物理接口，排除虚拟／隧道接口避免重复统计。
- **选择网卡** → 任意接口：只统计该接口，包括 VPN 等虚拟接口。
- **刷新间隔**：0.5／1／2／5 秒；修改后重新建立采样基线并清空当前曲线。
- **速率单位**：字节/秒或比特/秒；今日流量始终按字节单位显示。
- **主题**：深色、浅色或跟随系统；跟随系统会在收到 Windows 设置变更时刷新。
- **显示悬浮条**：显示或完全隐藏悬浮条（不退出程序）。
- **贴边自动收起**：控制贴边时是否隐藏为小标签。
- **全屏时自动隐藏**：默认关闭；开启后全屏应用在前台时隐藏悬浮条，退出全屏后恢复。
- **开机启动**：在当前用户的 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 中写入／删除 `NetSpeedMonitor`。
- **退出**：移除托盘图标、保存设置并退出。

## 从源码构建

要求：Windows 10/11 x64、Rust stable 与 MSVC 工具链（开发环境为 Rust 1.96.1）。

```powershell
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
```

生成物为 `target\release\net-speed-monitor.exe`，是单个可直接运行的 exe。

## 配置文件

路径：`%LOCALAPPDATA%\NetSpeedMonitor\config.json`。文件不存在时采用默认值；缺失字段采用各字段默认值；无法解析的文件会被改名为 `config.json.invalid` 后回退到默认配置。保存时先写同目录临时文件、`sync_all` 后再整体替换。

```json
{
  "version": 2,
  "interface": { "mode": "auto" },
  "bar": {
    "auto_hide": true,
    "placement": {
      "monitor": "\\\\.\\DISPLAY1",
      "dock": "right",
      "x_dp": 1722,
      "y_dp": 998
    }
  },
  "startup": false,
  "sample_interval_ms": 1000,
  "unit": "bytes_per_second",
  "theme": "dark",
  "fullscreen_hide": false
}
```

- `x_dp`、`y_dp`：展开状态下紧凑条左上角相对于目标显示器工作区左上角的逻辑坐标。
- `dock`：`none`、`left`、`right`、`top`、`bottom`。停靠边恢复时会把位置归一化；只有左右边缘且未被任务栏占用时才可贴边收起。
- `interface.mode`：`auto` 或 `manual`；手动模式带 `guid`。
- `sample_interval_ms`：`500`、`1000`、`2000`、`5000` 之一，其他值加载时回退为 1000。
- `unit`：`bytes_per_second`（默认）或 `bits_per_second`。
- `theme`：`dark`（默认）、`light`、`system`。
- `fullscreen_hide`：全屏时自动隐藏，默认 `false`。
- 暂停状态、窗口临时显示／隐藏状态不写入配置。
- 旧的 version 1 配置缺少新字段时保留原有网卡、位置、自动收起和开机启动值，新字段取默认值。

`traffic.json` 只保存当天累计值，例如：

```json
{ "day": 20261218, "up_bytes": 30298124, "down_bytes": 31394406 }
```

今日流量按当前网卡选择对应的有效采样增量累计；暂停、超过 10 秒的采样缺口和计数器回退区间不计入。它最多每 60 秒写盘一次并在退出时保存；跨过本地午夜自动归零，不保存多日历史。

## 开发说明

- 单线程消息循环，无后台线程、无异步运行时。窗口过程只把消息排入线程局部事件队列，主循环统一处理，避免原生菜单的嵌套消息循环重入应用状态。
- 托盘窗口是隐藏的顶层窗口（用于接收 Explorer 的 `TaskbarCreated` 广播），与悬浮条窗口分离。
- 悬浮条使用 `WS_POPUP` + `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`；按下拖动时临时激活以获取鼠标捕获，结束后恢复原前台窗口。
- `WM_PAINT` 用内存 DC 双缓冲 GDI 绘制，DWM 提供 Windows 11 圆角；不使用 egui／OpenGL，也不使用 GDI+。
- 调试构建支持环境变量 `NSM_TRACE=1` 把状态转换输出到 stderr；Release 构建不包含控制台窗口。
- 运行时依赖仅有 `windows-sys`、`serde`、`serde_json`。
- 近 60 秒曲线使用内存历史（不持久化），由 GDI 在详情卡中绘制；详情卡从 292 × 172 dp 扩大到 292 × 284 dp。
- P1 开发机抽测（Windows 11、1920×1080、96 DPI、贴边收起静置）：exe 318,464 字节，工作集约 11.4 MiB，私有内存约 1.7 MiB；稳定后的 30 秒窗口内 CPU 时间增量未超过 15.625 ms 计时步进。详见 [DESIGN.md](DESIGN.md) 第 7 节。

## 验证

```powershell
cargo fmt --check
cargo test
cargo clippy --all-targets -- -D warnings
```

当前 38 个单元测试通过。已在 Windows 11 上实测默认右下角布局、悬停与点击展开、贴边半隐藏、自由拖动与边缘吸附、详情卡、暂停／继续、菜单、Esc／失焦关闭、单实例、托盘左键回调及正常退出保存配置；P1 额外验证了深色／浅色与比特单位界面、下行在左的紧凑条、带 X／Y 轴刻度的 60 秒曲线、今日流量持久化、全屏自动隐藏及退出全屏恢复。多显示器、非 100% DPI、Explorer 重启、休眠唤醒和长期运行仍列在验收清单中，详见 [DESIGN.md](DESIGN.md)。

## 当前暂缓事项

自用阶段暂不做正式安装与分发：安装器、代码签名、ARM64 发布、自动更新。多日历史流量查询也未实现——目前只保存今天的累计值；若以后需要历史查询，再引入独立 SQLite 历史库，设置仍使用 JSON。
