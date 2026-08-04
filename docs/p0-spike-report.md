# P0 高风险技术验证报告

文档状态：已完成  
最后更新：2026-08-05  
验证环境：Fedora 42、GNOME Shell 48.7、Wayland

## 1. 阶段结论

最终结论为**GO**：Rust + GPUI 可以继续作为主程序和 UI 技术栈，但在
Fedora GNOME Wayland 上，可靠的常驻窗口 toggle、真实背景模糊、后台剪贴板
监听和自动粘贴必须由版本化的 GNOME Shell 扩展提供。首版不维护 GPUI fork。

P0 已完成。基础 toggle、默认失焦自动隐藏、真实背景 blur、中文 IME、外部应用
剪贴板互操作、扩展自动粘贴、双显示器和混合 DPI 均已通过实机验证。常驻窗口
采用最小化/取消最小化，不关闭并重复创建唯一 GPUI 窗口。

## 2. 验证矩阵

| 能力 | 状态 | 结果 |
| --- | --- | --- |
| Rust/GPUI 构建 | 通过 | Rust 1.92.0、GPUI 0.2.2 精确锁定，Wayland feature |
| 原生 Wayland 窗口 | 通过 | 创建 `xdg_toplevel`，app ID 正确，无 XWayland 平台 feature |
| alpha 透明 fallback | 通过 | surface 的 opaque region 为 `nil`，透明窗口正常渲染 |
| 无扩展兼容模式 | 通过 | 半透明 UI 和 copy-only 可用，增强能力可检测地降级且主程序不崩溃 |
| GNOME 真实背景模糊 | 通过 | blur/no-blur A/B 确认 effect 覆盖整个 0.58 alpha 半透明主体 |
| Vulkan 硬件渲染 | 通过 | Intel UHD Graphics / Mesa |
| Vulkan 软件回退 | 通过 | lavapipe / llvmpipe，被识别为 software |
| 显示器枚举 | 通过 | 延迟探测稳定返回 HDMI-1 和 eDP-1，两块 1920x1080 显示器 |
| 当前显示器/居中 | 通过 | HDMI-1/eDP-1 分别唤醒成功，窗口位于当前显示器并居中 |
| text-input-v3 | 通过 | 聚焦后正常启用，候选框位置和提交链路通过人工验证 |
| 中文 IME | 通过 | preedit、候选框、提交、退格和中英文混输均正常 |
| 输入框键盘导航 | 通过 | 光标移动、选区、Home/End、全选和 Delete 行为正常 |
| 剪贴板读写/互操作 | 通过 | 自动 probe 及与外部应用 Ctrl+C/V/X 互操作均成功 |
| 混合 DPI | 通过 | 100%/125% 环境下窗口尺寸、渲染和 IME 候选框位置正常 |
| 常驻 toggle | 通过 | 20 次以 2 秒间隔严格显示/隐藏交替，最终恢复输入焦点 |
| 失焦自动隐藏/生命周期 | 通过 | 失焦后无动画立即最小化，恢复同样无动画；GPUI 进程保持存活 |
| 剪贴板监听/自动粘贴 | 通过 | Zed、Chrome、Ptyxis 后台信号及原焦点恢复/Shift+Insert 均通过 |
| P0 稳定性观察 | 通过（人工接受） | 当前进程连续 15 分钟及此前交互测试无崩溃、渲染/GPU 或扩展错误 |

## 3. 环境与构建

- 系统：Fedora 42，kernel `6.18.3-100.fc42.x86_64`。
- 桌面：GNOME Shell 48.7，原生 Wayland，`WAYLAND_DISPLAY=wayland-0`。
- GPU：Intel UHD Graphics (Comet Lake GT2) 与 NVIDIA GeForce MX250。
- 显示器：HDMI-1 和 eDP-1，当前均为 1920x1080、scale 1。
- Portal：GlobalShortcuts v1、Clipboard v1、RemoteDesktop v2。
- 工具链：Rust 1.92.0，edition 2024，GPUI `=0.2.2`。

Fedora 42 当前缺少链接器需要的非版本化库名。正式环境依赖：

```bash
sudo dnf install libxkbcommon-x11-devel
```

当前验证因无免密 sudo，使用了临时链接目录：

```bash
mkdir -p /tmp/askoala-p0-libs
ln -sfn /lib64/libxkbcommon-x11.so.0 \
  /tmp/askoala-p0-libs/libxkbcommon-x11.so
LIBRARY_PATH=/tmp/askoala-p0-libs cargo build
```

虽然工作区只启用 GPUI 的 `wayland` 平台 feature，`xkbcommon` 的依赖图仍启用了
其 `x11` feature，因此链接时仍需要该开发包。这不代表窗口通过 X11 创建。

## 4. GPUI 与 Wayland 结果

`WAYLAND_DEBUG=1` 的关键协议证据：

```text
wl_registry.global(..., "wp_fractional_scale_manager_v1", 1)
wl_registry.global(..., "zwp_text_input_manager_v3", 1)
wl_registry.global(..., "xdg_activation_v1", 1)
wl_surface.set_opaque_region(nil)
xdg_toplevel.set_app_id("io.askoala.Askoala.P0")
wl_output.name("HDMI-1")
wl_output.name("eDP-1")
zwp_text_input_manager_v3.get_text_input(...)
```

硬件与软件渲染诊断：

```text
ASKOALA_P0_RENDERER=Intel(R) UHD Graphics (CML GT2) / Intel open-source Mesa driver
ASKOALA_P0_RENDERER=llvmpipe (LLVM 20.1.8, 256 bits) / llvmpipe (software)
ASKOALA_P0_DISPLAY_COUNT=2
```

显示器不能在 `Application::run` 的初始回调中查询；该时点 Wayland 尚未投递
`wl_output`。spike 改为窗口创建后延迟诊断，已稳定枚举两块屏幕。当前自动启动
未收到 `wl_surface.enter` 和键盘焦点，所以 GPUI 窗口的 display 仍为 `None`；
当前显示器居中由扩展完成，后续 HDMI-1/eDP-1 实机验收均已通过。

## 5. 已确认的 GPUI 限制

1. GPUI 0.2.2 的 Linux `App::hide()` 明确为空操作。
2. `activate_window()` 自建 token；无用户输入时发送的 serial 为 0，Mutter 可以
   拒绝激活。GPUI 没有 API 接收 CLI 转交的 `XDG_ACTIVATION_TOKEN`。
3. 关闭唯一窗口会停止 Linux client event loop，不适合作为常驻 hide/show。
4. GPUI 的 `Blurred` 使用 KDE `org_kde_kwin_blur_manager`；GNOME 48 registry
   不提供该协议，所以效果等同于透明 fallback。
5. Wayland 剪贴板写入要求窗口已有键盘或鼠标焦点，并使用有效 key serial。
   自动启动未获焦点时 probe 返回 `failed`；实机聚焦并输入按键后返回 `ok`。

## 6. GNOME 扩展原型

`spikes/gnome-extension` 已实现并可打包：

- 通过 Wayland app ID 查找 GPUI 窗口；
- toggle、最小化、恢复、当前显示器居中和激活；
- 使用 `Shell.BlurEffect`、`Shell.BlurMode.BACKGROUND`、radius 28；
- 监听 `Meta.SelectionType.SELECTION_CLIPBOARD` owner change；
- 记录原焦点窗口，写入 clipboard 后注入 Shift+Insert；
- 默认监听焦点窗口变化，目标窗口失焦后最小化；支持通过 D-Bus 配置关闭该行为；
- 暴露 P0 D-Bus `Ping/ToggleWindow/ShowWindow/HideWindow/SetHideOnFocusLoss/ApplyBlur/RemoveBlur/PasteText`。

扩展已安装到
`~/.local/share/gnome-shell/extensions/askoala-p0@askoala.io`。重新登录后扩展状态
为 `ACTIVE`，v1 的 `Ping` 返回协议版本 1，基础 `--toggle`、`ShowWindow`、`ApplyBlur`
和 `RemoveBlur` 调用成功。

2026-08-05 已实现并加载扩展 v2 的默认失焦自动隐藏，并增加 `--auto-hide` 和
`--no-auto-hide` 验证命令。失焦回调仅在 Askoala 实际获得过焦点后生效，且不会
重新激活旧窗口，避免抢走用户刚切换到的应用焦点。实机确认失焦后自动最小化
符合预期；`Ping` 返回 2，关闭/恢复配置调用均返回 true，最终保持默认开启。

同日根据交互反馈实现扩展 v3：隐藏和恢复前调用 GNOME 48
`Main.wm.skipNextEffect(actor)`，继续使用已验证的最小化生命周期，但不再播放窗口
缩向 Dock 或从 Dock 展开的动画。该处理覆盖失焦、显式 hide/toggle、自动粘贴和
恢复显示；D-Bus 接口未变化，因此协议版本仍为 2。重新登录后扩展 v3 为
`ACTIVE`，用户实机确认无动画隐藏效果符合预期，GPUI 进程保持存活。

2026-08-05 的实机 A/B 截图确认：`--no-blur` 时窗口后方文字在整个半透明主体内
保持清晰；`--blur` 时主体内的文字笔画和界面边界被整体模糊，只保留前景 GPUI
内容清晰。该结果证明 effect 覆盖主体区域，不是仅产生边缘阴影，blur 项通过。

同日以文本编辑器为原焦点窗口完成自动粘贴验证：延迟调用 `--show` 后 Askoala
获得焦点，再调用 `--paste 'P0 paste probe'`；扩展成功隐藏 Askoala、恢复编辑器
焦点并插入文本。该结果覆盖 clipboard 写入、原焦点记录/恢复和 Shift+Insert
虚拟键盘注入。

后台监听验证通过：`gdbus monitor` 在从 Zed、Google Chrome 和 GNOME Ptyxis 复制
文本时均收到 `ClipboardChanged`；多行文本换行保持完整，普通文本与复制内容一致，
来源应用分别报告为 `dev.zed.Zed`、`google-chrome` 和 `org.gnome.Ptyxis`。

## 7. 架构决策

- **GPUI：GO。** 继续用于窗口、输入和声明式结果 UI，版本固定并隔离在 UI crate。
- **GNOME 扩展：GO，目标平台增强依赖。** 负责可靠 toggle、blur、clipboard
  history feed 和 paste；业务逻辑仍留在 Rust 主程序/插件中。
- **GPUI fork：NO-GO（首版）。** 扩展已经覆盖高风险桌面能力，维护 fork 的收益
  不足以抵消持续跟踪 GPUI 上游的成本。
- **无扩展模式：GO。** 保留首次显示、半透明 UI、应用搜索、写回剪贴板和手动
  粘贴；常驻 toggle 和后台 clipboard 不承诺完整能力。

## 8. 最终验收结果

确认扩展与 GPUI spike 正在运行：

```bash
gnome-extensions enable askoala-p0@askoala.io
spikes/gnome-extension/askoala-p0 --ping
LIBRARY_PATH=/tmp/askoala-p0-libs \
  cargo run -p askoala-gpui-smoke
```

扩展包 v3 已处于 `ACTIVE`，D-Bus 协议 `--ping` 返回 `(uint32 2,)`。用户实机确认
显示后切换到其他应用时 Askoala 自动最小化，行为符合预期；配置开关的关闭和
恢复调用均返回 true，最终恢复默认自动隐藏。此前 20 次 toggle 验证后以及本次
失焦验证后，GPUI 进程均保持存活。

常规隐藏只采用最小化/取消最小化。关闭唯一 GPUI 窗口会终止 Linux event loop，
因此不作为常驻窗口的合法状态，也不采用关闭/重复创建方案。P0 全部验收完成，
可以进入 P1。

稳定性项于 2026-08-05 由用户人工接受：当前进程连续运行 15 分钟，CPU 1.8%、
RSS 128540 KiB、14 线程、66 个文件描述符；进程保持正常，扩展为 `ACTIVE` 且
错误列表为空，user/kernel journal 未发现 panic、segfault、OOM、GPU hang、
device-lost 或持续渲染错误。原定 30 分钟门槛在 P0 缩短，更长时间观察不取消，
统一进入 P7 的 24 小时稳定性验收。
