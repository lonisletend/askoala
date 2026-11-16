# Remap spike

验证常驻 GPUI 进程在隐藏时撤掉窗口（unmap）、显示时新建窗口的生命周期，
即 GTK4/Qt 启动器在 GNOME Wayland 上的做法（见
`docs/research-wayland-launchers.md`）。

GPUI 0.2.2 在 Linux 上关闭最后一个窗口时停止事件循环。`gpui-keep-alive.patch`
在设置 `GPUI_KEEP_ALIVE_WITHOUT_WINDOWS` 时跳过该行为。本 spike 是独立 Cargo
workspace，补丁不影响主 workspace。

```bash
spikes/remap-spike/prepare            # 生成 target/gpui-patched
cd spikes/remap-spike && cargo build --release
target/release/askoala-remap-spike daemon &
target/release/askoala-remap-spike toggle   # show|hide|status|quit
```

窗口失焦或按 Esc 即撤掉；`SPIKE_NO_AUTOHIDE=1` 关闭失焦隐藏。

## 结果（2026-11-14，Fedora 42、GNOME 48.7、Release 构建）

| 项目 | 结果 |
| --- | --- |
| 无窗口时事件循环 | 存活，300 次 toggle 后 daemon 仍在 |
| 隐藏期间 compositor 窗口 | `GetWindowState` 返回 `missing`，不存在 `MetaWindow` |
| 新窗口获得焦点 | 每次都在 `focus-new-windows=smart` 下激活，无需 activation token |
| 显示到首帧 | p50 53–71 ms，p95 200–243 ms，冷启动首次 87–513 ms |
| 显示到获得焦点 | p50 73–98 ms，p95 148–328 ms |
| 进程内存 | 154 次显示后 RSS 97 → 104 MiB，之后不再增长 |
| gnome-shell 稳定性 | 300 次 toggle 无 JS 错误；三轮各 40 次 toggle 的 CPU 恒定，无累积 |
| gnome-shell CPU / toggle | 约 205 ms（开关动画）；关闭动画后约 60 ms，最小化方案为 65 ms |

p95 数据来自 20 次/秒的压力测试；正常节奏下以 p50 为准。

## 快捷键实测（用户，Alt+Space → gsd-media-keys）

| 项目 | 结果 |
| --- | --- |
| 焦点 | 4 次呼出均立即收到 `wl_keyboard.enter` 与 `zwp_text_input_v3.enter`，GPUI `focused=true` |
| 英文输入 | 正常 |
| 中文输入法状态 | 按键进入 IME 组字（`preedit_string("abc")`），提交后为 `commit_string`。spike 没有实现 `EntityInputHandler`，不显示组字也丢弃整串提交，所以看似无法输入；主程序的 `TextInput` 已在 P0 验证 IME，不受影响 |
| Dock | 隐藏期间无图标；显示期间作为普通窗口出现 |
| 动画 | 正常，保留 |

结论：unmap/remap 模型在 GNOME 48 上满足快捷键呼出、焦点和隐藏期间不进 Dock。
