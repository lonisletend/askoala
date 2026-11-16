# P1 验证记录

文档状态：实现完成，等待 Fedora 42 GNOME Wayland 人工验收  
记录日期：2026-08-05

## 1. 验证范围

P1 验证工程骨架、CLI、单实例 D-Bus、systemd/D-Bus 激活、SQLite/XDG、正式
GNOME 平台协议，以及 GNOME 常驻和无扩展进程重启两种窗口生命周期。P1 的窗口
只展示请求参数和 backend 诊断；可编辑 input、结果列表和插件执行属于 P2/P3。

正式标识：

- 应用 D-Bus：`io.askoala.App`，协议版本 1；
- GNOME 平台 D-Bus：`io.askoala.Platform.Gnome`，协议版本 1；
- GNOME 扩展 UUID：`askoala@askoala.io`，包版本 1；
- GPUI app ID：`io.askoala.Askoala`；
- P1 capability：`window-control-v1`、`focus-policy-v1`。

## 2. 已完成的自动验证

| 项目 | 结果 | 证据 |
| --- | --- | --- |
| workspace format/clippy/build | 通过 | Rust 1.92.0，workspace 全 target/all feature，warnings 视为错误 |
| Rust test | 通过 | 19 个测试：app 9、core 5、platform 3、P0 input 2 |
| 扩展检查 | 通过 | bash 语法、GJS `Reflect.parse`、打包及 metadata 校验 |
| fallback 冷启动 | 通过 | 首次 show 创建窗口，重复 show 保持同 PID，toggle/hide 退出 |
| fallback 再激活 | 通过 | 旧进程退出后新 show 获得不同 PID 和同一 well-known name |
| systemd/D-Bus activation | 通过 | user unit 验证通过，调用自动启动，hide 后正常变为 inactive |
| 并发冷启动 | 通过 | 16 个并发 show 均返回 0，只有一个主 PID 和一个 D-Bus owner |
| XDG/SQLite | 通过 | 私有目录、默认配置、schema 1、重复迁移测试通过 |
| 协议协商 | 通过 | 必需 capability、已知窗口状态和不兼容协议版本测试通过 |
| doctor fallback | 通过 | Wayland/GNOME 48.7、schema、构建依赖和 process-restart 均如实输出 |

完整质量命令：

```bash
cargo fmt --all --check
LIBRARY_PATH=/tmp/askoala-p0-libs \
  cargo clippy --workspace --all-targets --all-features -- -D warnings
LIBRARY_PATH=/tmp/askoala-p0-libs \
  cargo test --workspace --all-features
LIBRARY_PATH=/tmp/askoala-p0-libs \
  cargo build --workspace --all-features
extensions/gnome/check
bash -n packaging/install-dev
```

## 3. 最终人工验收清单

以下项目必须在 Fedora 42 GNOME Wayland 实际桌面完成。正式扩展已写入用户扩展
目录，但新 UUID 无法被当前 Shell 会话热发现，因此先重新安装最新构建，再注销并
重新登录一次。

### 3.1 安装与会话

```bash
cd ~/workspace/coding/askoala
LIBRARY_PATH=/tmp/askoala-p0-libs packaging/install-dev
extensions/gnome/install-dev
```

- [ ] 注销并重新登录；登录过程中 Askoala 窗口没有闪现。
- [ ] `gnome-extensions info askoala@askoala.io` 显示版本 1 且状态为 ACTIVE。
- [ ] `systemctl --user is-active askoala.service` 输出 `active`。
- [ ] 未调用 show 前，`extensions/gnome/askoala-gnome --state` 输出 `minimized`。

### 3.2 诊断与单实例

```bash
askoala doctor
systemctl --user show -p MainPID askoala.service
askoala daemon; printf 'duplicate_exit=%s\n' "$?"
```

- [ ] `doctor.status=ok`、`session.type=wayland`、扩展版本/状态正确。
- [ ] protocol 为 1，两个 P1 capability 均存在，backend 为 `gnome-shell`。
- [ ] 重复 daemon 不产生第二个进程，退出码为 10，原 MainPID 保持不变。

### 3.3 正式窗口链路

```bash
askoala --show --plugin launch --query P1-first-request
askoala --hide
askoala --toggle --plugin launch --query P1-toggle
askoala --invoke clip-stack --query P1-invoke
```

- [ ] 首次 show 后窗口可见，P1 UI 展示对应 plugin/query，且能获得焦点。
- [ ] hide 立即隐藏且没有缩向 Dock 的动画，主进程 PID 保持不变。
- [ ] toggle 恢复并重新获得焦点；invoke 请求内容正确更新。
- [ ] 将焦点切到其他应用后窗口立即无动画隐藏，主进程继续常驻。
- [ ] 指针分别位于两块显示器时唤醒，窗口位于当前显示器的预期位置。

顺序 toggle 压力验证：

```bash
askoala --hide
for i in $(seq 1 20); do
  askoala --toggle || break
  sleep 0.5
done
```

- [ ] 20 次严格交替显示/隐藏，命令无失败，最终仍为隐藏状态且 PID 不变。

### 3.4 扩展断连与 fallback

```bash
askoala --hide
gnome-extensions disable askoala@askoala.io
askoala --show --query P1-fallback
askoala doctor
askoala --hide
askoala --show --query P1-reactivated
```

- [ ] 禁用扩展后的首个 show 自动结束旧常驻实例，并由同一次 CLI 请求显示 fallback。
- [ ] doctor 显示 `process-restart`，hide 后服务变为 inactive。
- [ ] 再次 show 能启动新 PID 并显示窗口；没有扩展时功能不会卡死或崩溃。

恢复正式 backend：

```bash
askoala --hide
gnome-extensions enable askoala@askoala.io
askoala --show --query P1-gnome-restored
askoala --hide
```

- [ ] 恢复后 doctor 显示 `gnome-shell`；hide 只最小化，服务仍为 active。

### 3.5 文件与日志

```bash
stat -c '%a %n' \
  ~/.config/askoala ~/.local/state/askoala ~/.cache/askoala \
  ~/.local/share/askoala /run/user/$UID/askoala \
  ~/.local/state/askoala/state.sqlite
journalctl --user -u askoala.service --since '30 minutes ago' --no-pager
```

- [ ] 五个 XDG 目录权限均为 700，SQLite 文件权限为 600。
- [ ] journal 无 panic、崩溃、D-Bus 请求超时或持续 GPUI/Wayland 渲染错误。

## 4. 验收状态

自动验证已完成。人工项在用户统一反馈前保持未勾选，P1 阶段状态保持“进行中”；
全部通过后再将本文件和开发计划更新为“已完成”。
