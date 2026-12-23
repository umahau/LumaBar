# LumaBar

Windows 11 任务栏透明与系统托盘前景自适应对比度的独立 Rust 项目。软件不依赖 Windhawk、Windhawk Mod 或其他第三方任务栏插件。

当前已实现 **可用的透明任务栏模式和系统托盘自适应颜色模式**；应用图标和逐字符自适应尚未实现。

## 图形界面（默认入口）

编译后直接运行即可打开桌面界面：

```powershell
.\target\debug\lumabar-probe.exe
```

发布构建对应 `.\target\release\lumabar-probe.exe`。不带参数启动时默认进入图形界面，也可以通过 `--gui` 显式指定。

界面功能：

- 默认启动：主窗口不弹出，程序直接驻留托盘；首次运行自动开启透明任务栏，之后按上次保存的开关状态启动；再次运行 EXE 或左键单击托盘图标即可显示主窗口。
- 卡通像素风界面：关闭字体抗锯齿，使用天空蓝背景、奶油白卡片、深蓝粗描边和阶梯圆角，只展示开关与当前状态。
- 应用图标：EXE 文件、主窗口和系统托盘统一使用卡通像素风 LumaBar 图标。
- 任务栏外观开关：主界面提供“透明任务栏”和“自适应任务栏颜色”两个独立开关，并保留状态标签、开机自启动和退出按钮；两个开关的状态写入当前用户注册表 `HKCU\Software\LumaBar`，重启后自动恢复。
- 开机自启动：主界面和托盘菜单均可切换。设置写入当前用户注册表 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`，不需要管理员权限。
- 系统托盘：右键菜单保留显示主界面、透明任务栏、自适应任务栏颜色、恢复默认外观、开机自启动和退出；左键单击或双击托盘图标可重新显示主界面。
- 安全退出：点击“退出”或按 `Esc` 时自动恢复任务栏原始外观并退出；点击窗口关闭按钮则隐藏到托盘，后台继续运行透明任务栏。
- 单实例保护：重复启动会激活已有窗口，避免多个实例争抢任务栏背景。

### 界面截图

| 默认状态（透明任务栏开启）                  | 两个功能均开启                        |
| ------------------------------ | ------------------------------ |
| ![默认状态](assets/ui-default.png) | ![两个功能均开启](assets/ui-main.png) |

## 透明任务栏（当前可用）

`cargo build` 会通过 `build.rs` 自动构建 `native/bin/lumabar-xaml-tap.dll` 并嵌入 EXE，不需要预先手动编译原生模块：

```powershell
cargo build
```

运行：

```powershell
.\target\debug\lumabar-probe.exe --transparent-taskbar
```

默认持续运行，按 `Ctrl+C` 恢复任务栏原始外观并退出。可选参数：

- `--duration-ms MS`：运行指定毫秒数后自动恢复并退出；`0`（默认）表示持续运行。
- `--tap-dll PATH`：临时覆盖内嵌 TAP 模块路径，仅用于开发或诊断。

发布分发只需要 `target\release\lumabar-probe.exe` 一个文件。原生 TAP 模块已经嵌入 EXE；Explorer 只能加载镜像文件形式的进程内模块，因此首次运行会自动释放到 `%LOCALAPPDATA%\LumaBar\cache\lumabar-xaml-tap-<构建哈希>.dll`，后续运行直接复用，不需要在 EXE 旁放置 DLL。

透明模式的行为：

- 通过 XAML Diagnostics 在 Explorer 的 XAML UI 线程找到任务栏 `BackgroundFill` 背景矩形，保存真实原始画刷后将 `Fill` 置空，保留文字、图标和点击区域。
- 正常退出、`Ctrl+C` 或控制进程被强制结束时恢复原始画刷；控制进程 PID 由 TAP 持续检查，异常退出也会自动恢复。
- Explorer 会话结束或 Explorer 重启后，Rust 控制进程会重新连接并重新应用透明。
- 单实例保护：已有 LumaBar 透明任务栏实例运行时，重复启动会直接退出，避免争抢同一背景属性。
- 持久透明会话不导出完整节点快照，启动连接约 0.5 秒，空闲时保持低 CPU 占用。

### 效果对比

以下画面仅截取任务栏右下角的时间日期与系统图标区域，背景为合成的测试背景，不包含真实桌面内容。

![透明任务栏关闭与开启效果对比](assets/transparent-taskbar.png)

![透明任务栏关闭与开启对比动图](assets/transparent-taskbar.gif)

实现与验证记录仅保留在本地，不纳入版本控制。

## 自适应任务栏颜色

在界面或托盘菜单开启“自适应任务栏颜色”后：

- 透明任务栏始终优先，任务栏背景继续完全透明，不再叠加整条底色。
- 每秒捕获透明任务栏的最终合成画面，分别对时间日期区域和网络、音量、电源图标区域采样，通过稳健中位数抵抗前景文字和图标干扰。
- 根据采样亮度自动把对应区域切换为黑色或白色前景；关闭自适应或退出程序时恢复系统原始前景画刷。
- 自适应可与透明任务栏同时开启，透明任务栏仍是默认开启的主功能；当前只修改系统托盘的文字和图标，不修改应用图标。

### 效果对比

以下画面仅截取任务栏右侧的时间日期与系统图标区域，背景为合成的浅色/深色测试背景，不包含真实桌面内容。

![自适应任务栏颜色在浅色与深色背景下的效果对比](assets/adaptive-taskbar.png)

![自适应任务栏颜色开关前后及明暗切换对比动图](assets/adaptive-taskbar.gif)

## 当前能力

- `lumabar-probe` / `lumabar-probe --gui`：启动桌面图形界面，控制透明任务栏并查看运行状态。
- `lumabar-probe --transparent-taskbar`：透明任务栏启动入口。
- 图形界面与托盘菜单：可分别开关透明任务栏和自适应任务栏颜色，并恢复默认外观。
- `lumabar-probe --uia`：使用公开 Windows UI Automation API 只读枚举 Explorer 主/副任务栏，输出控件类型、类名、AutomationId、名称、屏幕矩形和系统托盘候选统计。
- `lumabar-probe --xaml`：调用 `InitializeXamlDiagnosticsEx` 加载 TAP DLL，读取真实 XAML 节点、类型、名称、`Text`、`Foreground.Color`、`ActualWidth/ActualHeight`、`AutomationId` 等属性，输出 JSON 报告。
- `native/xaml-tap`：自建 TAP DLL，支持只读节点/属性诊断、任务栏背景透明切换和系统托盘前景色切换；透明只修改背景矩形 `Fill`，自适应只修改目标元素前景，退出时分别恢复。
- `native/xaml-test`：独立的 Win32 + XAML Islands 受控测试窗口，包含 `TimeInnerTextBlock`、`DateInnerTextBlock`、`LanguageInnerTextBlock`、`BatteryTextBlock` 和 `FontIcon`。
- `src/contrast.rs`：独立的 sRGB 相对亮度、黑白对比度、稳健亮度统计、置信度、时间窗口平滑和滞回原型，附带单元测试。
- `src/sampling.rs`：独立背景采样模块，支持网格采样、前景排除矩形、稳健统计、置信度和无效样本处理。
- `lumabar-probe --capture-sample`：通过 DXGI Desktop Duplication 捕获真实任务栏画面，对 UIA 元素逐区域采样，可导出 BMP 和 JSON 报告。
- `lumabar-probe --capture-rect` / `--watch-rect`：捕获指定区域并连续采样，用于亮/暗背景和动态切换验证。

## 环境与依赖

- Rust 1.94.1 MSVC（`x86_64-pc-windows-msvc`）
- Visual Studio 2026 Enterprise / MSVC 14.52、Windows SDK 10.0.26100
- CMake + Ninja（用于构建原生 TAP DLL 和测试窗口）
- Rust 直接依赖版本在 `Cargo.toml` 和 `Cargo.lock` 固定：`windows = 0.62.2`、`serde = 1.0.228`、`serde_json = 1.0.149`；图标资源由构建期依赖 `embed-resource = 3.0` 编译。

## 编译与测试

Rust 部分：

```powershell
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt -- --check
```

`src/xaml.rs` 通过 `include_bytes!` 嵌入 `native/bin/lumabar-xaml-tap.dll`；`build.rs` 会在 Rust 编译前自动调用 CMake/Ninja 构建该 DLL。发布后的单个 EXE 不再依赖该目录。

需要手动构建原生 TAP 与受控测试窗口（例如生成 `lumabar_xaml_test.exe` 或开发后缀 DLL）时使用：

```powershell
cmd.exe /d /s /c "call ""C:\Program Files\Microsoft Visual Studio\18\Enterprise\VC\Auxiliary\Build\vcvars64.bat"" >nul && cmake -S native -B native/build -G Ninja -DCMAKE_BUILD_TYPE=Release && cmake --build native/build"
```

开发时如果 Explorer 已加载旧的同名 DLL，可加后缀构建并使用 `--tap-dll` 指向新 DLL，例如：

```powershell
cmake -S native -B native/build -G Ninja -DCMAKE_BUILD_TYPE=Release -DLUMABAR_TAP_SUFFIX=-dev
cmake --build native/build
.\target\debug\lumabar-probe.exe --transparent-taskbar --tap-dll native\bin\lumabar-xaml-tap-dev.dll
```

`reports/` 和 `docs/` 下内容仅保留在本地，默认不纳入版本控制。

## 实测结果

界面资源占用（2026-12-22，Windows 11 Build 26300，Release 构建）：

- 私有内存由约 `39.46 MB` 降至约 `3.83 MB`，主界面工作集约 `15.8 MB`（其中包含系统共享 DLL 页面）。
- 界面不再加载 Direct2D/DirectWrite；仅诊断用的 D3D11/DXGI 改为延迟加载，常驻界面不会加载这两套图形栈。
- 发布产物仅包含 `lumabar-probe.exe`，TAP 模块在首次运行时释放到用户缓存目录。

透明任务栏（2026-12-22，Windows 11 Build 26300）：

- 正常启动：0.46 秒连接 Explorer，任务栏背景与原始状态像素平均差异 `82.668`（75.66% 像素变化）。
- 正常退出：任务栏恢复后与原始状态平均差异 `0.258`（0.07%），日志出现 `restored` 和 `unadvised hr=0x0`。
- 强制结束控制进程：TAP 检测 owner 退出并自动恢复，恢复后平均差异 `0.28`。
- 会话中断后自动重连：重新应用透明后平均差异 `84.289`，最终恢复差异 `0.187`。
- 所有测试中 Explorer PID 保持不变且响应正常。

## 当前边界

- 当前已实现透明任务栏、系统托盘前景自适应、系统托盘控制和当前用户开机自启动；应用图标自适应和安装包尚未实现。
- 透明模式使用官方 XAML Diagnostics 将自建 TAP DLL 加载到 Explorer，不使用 Windhawk 或第三方插件框架；仅在本机 Windows 11 Build 26300 实测，其他版本任务栏 XAML 结构可能需要适配。
- 透明效果是清空任务栏背景矩形填充，不提供 TranslucentTB 的模糊、亚克力等模式切换。

## 许可证

本项目采用 [MITNC-1.0（MIT + No Claude License）](LICENSE)。该许可证基于 MIT 条款，但明确排除 Anthropic, PBC 及其关联方，因此属于源码可用许可，而非 OSI 认可的开源许可证。
