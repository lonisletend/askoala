# Wayland 启动器、剪贴板与插件系统调研

文档状态：已完成  
调研日期：2026-11-14  
背景：P1 后为隐藏 Dock 图标引入 skip-taskbar，导致窗口无法最小化，进而在
扩展 v4 中触发 gnome-shell 崩溃。暂停开发，调研同类开源项目在 GNOME Wayland
上的做法。

## 1. 结论

| 领域 | 原方案 | 调研结论 |
| --- | --- | --- |
| 窗口生命周期 | 单窗口常驻，扩展负责最小化/恢复 | **错误**。主流项目隐藏即 unmap，显示时重新 map，进程常驻 |
| 剪贴板 | Shell 扩展监听 `Meta.Selection`，D-Bus 转发 | 正确，与 GPaste、Pano、CopyQ、Vicinae 一致 |
| 自动粘贴 | 扩展恢复焦点后用 Clutter 虚拟键盘注入 | 正确，与 Clipboard Indicator、Pano 一致 |
| 背景模糊 | 扩展 `Shell.BlurEffect` | 可行但非必需；调研对象均未在 GNOME 上提供真实模糊 |
| 插件系统 | 全部插件独立进程 + JSON-RPC + 声明式视图 + bubblewrap | 方向正确，首版过重：内置插件应在进程内，沙箱推迟 |

## 2. 窗口模型

GTK4 与 Qt 的 hide 都会销毁 `xdg_toplevel` 并提交 null buffer
（[gdktoplevel-wayland.c](https://gitlab.gnome.org/GNOME/gtk/-/blob/main/gdk/wayland/gdktoplevel-wayland.c#L259)、
[qwaylandwindow.cpp](https://github.com/qt/qtbase/blob/dev/src/plugins/platforms/wayland/qwaylandwindow.cpp#L651)）。
Mutter 随后 unmanage 该 `MetaWindow`，再次 map 时按新窗口处理
（[meta-wayland-xdg-shell.c](https://gitlab.gnome.org/GNOME/mutter/-/blob/gnome-48/src/wayland/meta-wayland-xdg-shell.c#L1039)）。因此：

- 隐藏期间不存在 `MetaWindow`，不会出现在 Dock、Alt+Tab 和概览。
- 新窗口在 Mutter 默认 `smart` 焦点模式下直接获得焦点，无需 xdg-activation
  token（[window.c](https://gitlab.gnome.org/GNOME/mutter/-/blob/gnome-48/src/core/window.c#L1927)）。
  恢复已最小化窗口才需要 token，这是 GPUI 无法处理的场景。
- Mutter 禁止最小化 skip-taskbar 窗口
  （[window.c#L5872](https://gitlab.gnome.org/GNOME/mutter/-/blob/gnome-48/src/core/window.c#L5872)），
  调研项目在 Linux 上都不用最小化隐藏。

| 项目 | 工具包 | GNOME 上的做法 | GNOME 扩展 |
| --- | --- | --- | --- |
| [Vicinae](https://github.com/vicinaehq/vicinae) | Qt6 | 普通窗口，`hide()` unmap；快捷键绑定 `vicinae toggle` | 有，负责剪贴板和失焦关闭，不负责窗口隐藏 |
| [Ulauncher](https://github.com/Ulauncher/Ulauncher) | GTK3 | 进程常驻，每次关闭 `destroy()`、显示时重建 | 无 |
| [Albert](https://github.com/albertlauncher/albert) | Qt6 | 强制 `--platform xcb`，运行在 XWayland | 无 |
| [Walker](https://github.com/abenz1267/walker) | GTK4 | 有 layer-shell 时使用，GNOME 上为普通窗口 + `set_visible` | 无 |
| [Kando](https://github.com/kando-menu/kando) | Electron | 全屏透明窗口 | 必需，负责快捷键、指针和按键模拟 |
| [COSMIC launcher](https://github.com/pop-os/cosmic-launcher) | iced | 每次显示创建、隐藏销毁 layer surface | 仅 COSMIC |

GNOME 自定义快捷键（gsd-media-keys）启动命令时不传 activation token；GNOME
48 的 GlobalShortcuts portal 要到 GNOME 50 才转发 token
（[globalshortcuts.c](https://gitlab.gnome.org/GNOME/xdg-desktop-portal-gnome/-/blob/gnome-50/src/globalshortcuts.c)）。
Vicinae 的扩展也曾导致 gnome-shell 崩溃（[#1311](https://github.com/vicinaehq/vicinae/issues/1311)）。

GPUI 0.2.2 在 Linux 上关闭最后一个窗口时停止事件循环
（`platform/linux/wayland/client.rs` 的 `drop_window`），且 Wayland 后端忽略
`WindowOptions::show`，无法保留隐藏窗口。采用 unmap 模型需要修改这一行为。

## 3. 剪贴板

GNOME 48 不实现 `wlr-data-control` 和 `ext-data-control-v1`
（[mutter#524](https://gitlab.gnome.org/GNOME/mutter/-/issues/524)），cliphist、
wl-paste `--watch`、COSMIC clipboard-manager 均不可用。

| 项目 | 监听 | 回贴 |
| --- | --- | --- |
| [GPaste](https://github.com/Keruspe/GPaste) | 守护逻辑运行在 gnome-shell 内 | 无注入 |
| [Clipboard Indicator](https://github.com/Tudmotu/gnome-shell-extension-clipboard-indicator) | 扩展 `owner-changed` | 虚拟键盘 Shift+Insert，终端用 Ctrl+Shift+Insert |
| [Pano](https://github.com/oae/gnome-shell-pano) | 扩展 `owner-changed` | 虚拟键盘，延迟 250ms 发 Ctrl+V |
| [CopyQ](https://github.com/hluk/CopyQ) | 自带扩展经 D-Bus 转发 | 需要 ydotool |
| [Vicinae](https://github.com/vicinaehq/gnome-extension) | 扩展经 D-Bus 转发，扩展内丢弃密码 | 主程序 `/dev/uinput`，需 `setcap` |

可借鉴：等目标窗口真正获得焦点再注入；终端改用 Ctrl+Shift+V；在扩展内丢弃
`x-kde-passwordManagerHint`；自身写入剪贴板时跳过对应的 `owner-changed`。
RemoteDesktop + Clipboard portal 需要远程控制授权，且 GNOME 48 上的可用性有
负面报告，只作为无扩展时的候选。

## 4. 插件系统

| 项目 | 进程模型 | 协议 | UI |
| --- | --- | --- | --- |
| [Raycast](https://developers.raycast.com/) | Node 子进程，每扩展一个 worker | 自有 RPC | React reconciler → 原生渲染 |
| Vicinae | 同 Raycast，兼容其 API | stdout protobuf | react-reconciler |
| [Pop launcher](https://github.com/pop-os/launcher) | 每插件一个进程 | stdio JSON Lines，`Interrupt` 取消 | 固定列表 |
| [Flow Launcher](https://github.com/Flow-Launcher/Flow.Launcher/pull/937) | V2 常驻进程 | StreamJsonRpc over stdio | 固定列表 |
| [Anyrun](https://github.com/anyrun-org/anyrun) | 由 dylib 迁到独立 provider 进程 | socket | 固定列表 |
| [PowerToys Command Palette](https://learn.microsoft.com/en-us/windows/powertoys/command-palette/extensibility-overview) | 每扩展独立进程 | out-of-process COM | List/Detail/Form |
| [Zed](https://zed.dev/blog/zed-decoded-extensions) | wasmtime 进程内 | WIT | 无 UI 扩展点 |

建议：保留独立进程 + stdio JSON-RPC + 宿主渲染；内置插件实现进程内
`Provider` trait；首版只做 List、Detail 和 Action；bubblewrap 与权限代理推迟，
manifest 只声明并展示权限。WASM 与 Raycast API 兼容不作为首版主运行时。

## 5. 后续验证

在 GPUI 上验证 unmap/remap 模型，见 `spikes/remap-spike/README.md`。
