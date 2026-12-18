# NetSpeedMonitor

轻量级 Windows 11 网速监控工具：原生 Win32 窗口、GDI 自绘、托盘常驻、无管理员权限要求。默认悬浮条位于主显示器右下角（任务栏上方），支持拖到屏幕边缘后半隐藏，并在悬停或点击时展开。

仓库：<https://github.com/CodingWithPatience/net-speed-monitor>

完整的交互、数据口径与模块设计见 [DESIGN.md](DESIGN.md)。调整功能时请同步更新该文档与测试。

## 首版功能

- 每秒刷新上行、下行速率（`B/s`、`KB/s`、`MB/s`、`GB/s`，1024 进位）。
- 托盘图标、动态 tooltip（悬停显示实时速度）、原生右键菜单。
- 紧凑悬浮条：190 × 26 逻辑像素，始终置顶、无边框、无标题栏、不占任务栏按钮。
- 贴边半隐藏：左／右屏幕边缘仅留约 16 dp 标签，悬停约 150 ms 滑出，离开后约 550 ms 收回。
- 整个紧凑条可自由拖动；靠近工作区边缘 12 dp 内自动吸附，松手后保存位置。
- 点击紧凑条打开详情卡：大号上／下行速率、当前统计网卡、“暂停／继续”按钮、“菜单”按钮。
- 自动选择活动物理网卡并排除回环、隧道和虚拟接口；也可从菜单手动指定任意接口（包括 VPN）。
- 开机启动（当前用户，HKCU `Run`）、单实例、Explorer 重启后自动恢复托盘图标。
- 设置保存到 `%LOCALAPPDATA%\NetSpeedMonitor\config.json`，不使用数据库。
- 不做抓包、不发送遥测、不主动联网、不需要驱动或管理员权限。

### 界面示意

以下截图来自本机 Windows 11 开发环境，实际外观随系统和 DPI 缩放变化。

紧凑条（悬停时）：

![紧凑条](docs/images/compact-bar.png)

贴边收起后的标签：

![贴边标签](docs/images/edge-tab.png)

点击紧凑条打开的详情卡：

![详情卡](docs/images/detail-card.png)

原生右键菜单：

![右键菜单](docs/images/context-menu.png)

## 使用

1. 运行 `net-speed-monitor.exe`。首次启动时悬浮条完整显示在右下角，约 2.5 秒后自动收起到右侧屏幕边缘。
2. 鼠标移到贴边标签上，或点击标签，展开紧凑条。
3. 点击紧凑条打开详情卡；按 `Esc`、点击关闭按钮或点击卡片外部收起。
4. 按住紧凑条拖动；松手在屏幕边缘附近会吸附。在托盘右键菜单或详情卡的“菜单”中可关闭“贴边自动收起”，这时小条会一直完整显示。
5. 托盘图标可能在 Windows 11 的折叠区中。可在“设置 → 个性化 → 任务栏 → 其他系统托盘图标”中打开，或把图标拖到任务栏。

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
- **显示悬浮条**：显示或完全隐藏悬浮条（不退出程序）。
- **贴边自动收起**：控制贴边时是否隐藏为小标签。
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
  "version": 1,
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
  "startup": false
}
```

- `x_dp`、`y_dp`：展开状态下紧凑条左上角相对于目标显示器工作区左上角的逻辑坐标。
- `dock`：`none`、`left`、`right`、`top`、`bottom`。停靠边恢复时会把位置归一化；只有左右边缘且未被任务栏占用时才可贴边收起。
- `interface.mode`：`auto` 或 `manual`；手动模式带 `guid`。
- 暂停状态、窗口临时显示／隐藏状态不写入配置。

## 开发说明

- 单线程消息循环，无后台线程、无异步运行时。窗口过程只把消息排入线程局部事件队列，主循环统一处理，避免原生菜单的嵌套消息循环重入应用状态。
- 托盘窗口是隐藏的顶层窗口（用于接收 Explorer 的 `TaskbarCreated` 广播），与悬浮条窗口分离。
- 悬浮条使用 `WS_POPUP` + `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`；按下拖动时临时激活以获取鼠标捕获，结束后恢复原前台窗口。
- `WM_PAINT` 用内存 DC 双缓冲 GDI 绘制，DWM 提供 Windows 11 圆角；不使用 egui／OpenGL，也不使用 GDI+。
- 调试构建支持环境变量 `NSM_TRACE=1` 把状态转换输出到 stderr；Release 构建不包含控制台窗口。
- 运行时依赖仅有 `windows-sys`、`serde`、`serde_json`。
- 首版开发机抽测（Windows 11、1920×1080、96 DPI、贴边收起静置）：exe 292,864 字节，工作集约 11.4 MiB，私有内存约 1.7 MiB；30 秒观察窗口内 CPU 时间增量未超过 15.625 ms 计时步进。详见 [DESIGN.md](DESIGN.md) 第 7 节。

## 验证

```powershell
cargo fmt --check
cargo test
cargo clippy --all-targets -- -D warnings
```

当前 25 个单元测试通过。已在 Windows 11 上实测默认右下角布局、悬停与点击展开、贴边半隐藏、自由拖动与边缘吸附、详情卡、暂停／继续、菜单、Esc／失焦关闭、单实例、托盘左键回调及正常退出保存配置。多显示器、非 100% DPI、Explorer 重启、休眠唤醒和长期运行仍列在验收清单中，详见 [DESIGN.md](DESIGN.md)。

## 当前范围之外（P1）

60 秒速率曲线、主题切换、采样间隔和单位选项、全屏应用时自动隐藏、每日累计流量、安装器、数字签名、ARM64 发布。每日累计流量若以后需要历史查询，再单独引入 SQLite 历史库；设置仍使用 JSON。
