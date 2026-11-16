# P1 验证记录

文档状态：已完成  
记录日期：2026-08-05；2026-11-10 完成实机验收

## 1. 验证范围

P1 验证工程骨架、CLI、单实例 D-Bus、systemd/D-Bus 激活、SQLite/XDG、正式
GNOME 平台协议，以及 GNOME 常驻和无扩展进程重启两种窗口生命周期。P1 的窗口
展示可编辑查询输入框、plugin 和 backend 诊断；结果列表和插件执行属于 P2/P3。

正式标识：

- 应用 D-Bus：`com.lonestack.askoala.App`，协议版本 1；
- GNOME 平台 D-Bus：`com.lonestack.askoala.Platform.Gnome`，协议版本 1；
- GNOME 扩展 UUID：`askoala@askoala.lonestack.com`，包版本 2（2026-11-09 修复启动隐藏后由 1 升级）；
- GPUI app ID：`com.lonestack.askoala`；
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
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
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
cd <askoala 仓库目录>
packaging/install-dev
extensions/gnome/install-dev
```





- [x] 注销并重新登录；登录过程中 Askoala 窗口没有闪现。
- [x] `gnome-extensions info askoala@askoala.lonestack.com` 显示版本 2 且状态为 ACTIVE（版本仍为 1 说明旧代码未刷新）。
- [x] `systemctl --user is-active askoala.service` 输出 `active`。
- [x] 未调用 show 前，`extensions/gnome/askoala-gnome --state` 输出 `minimized`。

### 3.2 诊断与单实例

```bash
askoala doctor
systemctl --user show -p MainPID askoala.service
askoala daemon; printf 'duplicate_exit=%s\n' "$?"
```





- [x] `doctor.status=ok`、`session.type=wayland`、扩展版本/状态正确。
- [x] protocol 为 1，两个 P1 capability 均存在，backend 为 `gnome-shell`。
- [x] 重复 daemon 不产生第二个进程，退出码为 10，原 MainPID 保持不变。

### 3.3 正式窗口链路

```bash
askoala --show --plugin launch --query P1-first-request
askoala --hide
askoala --toggle --plugin launch --query P1-toggle
askoala --invoke clip-stack --query P1-invoke
```



- [x] 首次 show 后窗口可见，P1 UI 展示对应 plugin/query，且能获得焦点。
- [x] hide 立即隐藏且没有缩向 Dock 的动画，主进程 PID 保持不变。
- [x] toggle 恢复并重新获得焦点；invoke 请求内容正确更新。
- [x] 将焦点切到其他应用后窗口立即无动画隐藏，主进程继续常驻。
- [x] 指针分别位于两块显示器时唤醒，窗口位于当前显示器的预期位置。

顺序 toggle 压力验证：

```bash
askoala --hide
for i in $(seq 1 20); do
  askoala --toggle || break
  sleep 0.5
done
```





- [x] 20 次严格交替显示/隐藏，命令无失败，最终仍为隐藏状态且 PID 不变。

### 3.4 扩展断连与 fallback

```bash
askoala --hide
gnome-extensions disable askoala@askoala.lonestack.com
askoala --show --query P1-fallback
askoala doctor
askoala --hide
askoala --show --query P1-reactivated
```





- [x] 禁用扩展后的首个 show 自动结束旧常驻实例，并由同一次 CLI 请求显示 fallback。
- [x] doctor 显示 `process-restart`，hide 后服务变为 inactive。
- [x] 再次 show 能启动新 PID 并显示窗口；没有扩展时功能不会卡死或崩溃。

恢复正式 backend：

```bash
askoala --hide
gnome-extensions enable askoala@askoala.lonestack.com
askoala --show --query P1-gnome-restored
askoala --hide
```





- [x] 恢复后 doctor 显示 `gnome-shell`；hide 只最小化，服务仍为 active。

### 3.5 文件与日志

```bash
stat -c '%a %n' \
  ~/.config/askoala ~/.local/state/askoala ~/.cache/askoala \
  ~/.local/share/askoala /run/user/$UID/askoala \
  ~/.local/state/askoala/state.sqlite
journalctl --user -u askoala.service --since '30 minutes ago' --no-pager
```





- [x] 五个 XDG 目录权限均为 700，SQLite 文件权限为 600。
- [x] journal 无 panic、崩溃、D-Bus 请求超时或持续 GPUI/Wayland 渲染错误。

### 3.6 2026-11-09 首轮人工反馈与修复

首轮重新登录后 `askoala.service` 为 `inactive`，排查出三个问题，均已修复：

| 问题 | 原因 | 修复 |
| --- | --- | --- |
| 重新登录后服务不启动 | 用户启用了 linger，user manager 跨会话常驻；注销时 `PartOf=` 停止服务，而 `WantedBy=default.target` 在重新登录时不会再次拉起 | 改为 `WantedBy=graphical-session.target`，`install-dev` 使用 `reenable` 替换旧链接 |
| 登录时进入 fallback 且不再升级 | daemon 早于扩展上线，首个请求前只阻塞等待 | 无窗口 fallback 在启动后 60 秒内每秒探测扩展，就绪后注册并切换为 resident 隐藏窗口 |
| resident 启动后窗口可见 | GPUI 在 `set_app_id` 之前提交 xdg_toplevel，`window-created` 时标识为空，扩展匹配失败 | 扩展等待 `wm-class`/`gtk-application-id` 通知后最小化；daemon 在无请求时发现窗口可见则主动隐藏 |

已在当前会话（旧扩展代码仍被 Shell 缓存）自动复核：服务启动后状态为
`minimized`；show/hide 同 PID；禁用扩展启动 daemon 再启用扩展后约 1 秒切换到
`gnome-shell` backend，窗口隐藏，toggle 正常交替。旧扩展下 daemon 兜底隐藏存在
短暂可见，新扩展的无闪现效果需重新登录后按 3.1 验收。

### 3.7 2026-11-10 自动验收记录

重新登录加载扩展包版本 2 后，由 agent 执行 3.2–3.5 中可由命令判定的项目：

- 登录：daemon 先选 fallback，约 3 秒后切换为 resident；日志无兜底隐藏告警，
  说明新扩展在首帧前完成最小化。
- 3.2：`doctor` 原先在中文 locale 下把扩展版本/状态报为 `unavailable`，原因是
  解析本地化的 `gnome-extensions info` 输出；改为以 `LC_ALL=C` 调用后输出
  `package_version=2`、`state=ACTIVE`。重复 daemon 退出码 10，MainPID 不变。
- 3.3：show/hide/toggle/invoke 均返回 0 且状态正确，PID 不变；20 次 toggle 序列为
  `VmVmVmVmVmVmVmVmVmVm`，最终 `minimized`。
- 3.4：首次运行失败，禁用扩展后的首个 show 返回 10（等待旧实例退出超时）。原因是
  等待逻辑 Ping `io.askoala.App`，旧实例退出后 Ping 经 D-Bus activation 拉起新
  daemon 并得到回复，被误判为旧实例仍在。改为记录回复 `restart-required` 的
  unique name，并用不触发激活的 `GetNameOwner` 等待其释放；修复后连续两轮通过，
  fallback 切换约 430 ms。
- 3.5：五个目录 700、数据库 600；journal 仅有禁用扩展时预期的 `ServiceUnknown`
  INFO 记录。

剩余人工项：3.3 中的焦点、无动画、失焦隐藏和双显示器位置。

### 3.8 2026-11-10 焦点反馈

用户反馈 show/toggle 后窗口无焦点、点击也无法输入。`WAYLAND_DEBUG` 显示 show 后
收到 `wl_keyboard.enter`、`zwp_text_input_v3.enter` 和 activated configure，
compositor 焦点正常；原因是 P1 窗口只渲染静态 query 文本，没有可聚焦、可编辑的
元素。已将 P0 实机验证过的 `TextInput`（IME、grapheme 边界、选区）移入
`askoala-ui` 作为查询输入框：请求的 query 写入输入框，show/toggle 后聚焦，点击
输入框可重新获得焦点。输入框提前自 P2 引入，P2 仍负责结果列表与键盘导航。

### 3.9 2026-11-10 标识迁移

P1 验收通过后，标识由 `io.askoala` 迁移到 `com.lonestack.askoala`（见第 1 节）。
以上验收记录在旧标识下完成。迁移后重新登录，以命令复核通过：扩展
`askoala@askoala.lonestack.com` 版本 2、ACTIVE，服务 active，启动即 `minimized`，
doctor 为 `ok`/`gnome-shell`；重复 daemon 退出码 10；show/hide/invoke 正常，20 次
toggle 为 `VmVmVmVmVmVmVmVmVmVm` 且 PID 不变；禁用扩展后 fallback、退出、再激活
以及恢复 `gnome-shell` 均通过；目录权限 700/600；journal 仅有预期的
`ServiceUnknown` INFO。

Computer Use 无法替代画面验收：GPUI 未向无障碍树暴露内容，GNOME 48 也拒绝外部
截图（`org.gnome.Shell.Screenshot` 返回 AccessDenied）。焦点、输入和动画的人工
结论沿用旧标识下的验收，迁移未改动相关代码。

### 3.10 2026-11-15 生命周期改为销毁/新建窗口，待复验

调研与 `spikes/remap-spike` 之后，生命周期改为：daemon 常驻，隐藏时销毁窗口，
显示时新建；扩展 v6（协议 2）只负责监管 daemon、窗口创建时排除出窗口列表、居中
和模糊。3.1–3.4 中依赖最小化、`RegisterWindow`、进程重启 fallback 的条目已不适用，
需按下列清单重新验收：

- [x] 重新登录后扩展版本 6、ACTIVE；`daemon.supervisor=gnome-shell`。
- [x] 快捷键呼出后可直接输入，含中文输入法；Esc、失焦和 toggle 均隐藏窗口。
- [x] 显示和隐藏期间 Dock、Alt+Tab 均没有 Askoala（`window.list=hidden`/`missing`）。
- [x] 窗口居中于当前显示器，背景模糊生效。
- [x] 60 次快速 toggle 后 gnome-shell 无 JS 错误，CPU 不累积，daemon PID 不变。
- [x] 杀掉 daemon 后扩展自动重启；禁用扩展后 `askoala --show` 仍可用并常驻。

2026-11-17 重新登录后复验（肉眼项由用户确认）：

- 扩展 v6 ACTIVE，协议 2；`daemon.supervisor=gnome-shell`，`appearance.blur=active`。
- `window.list` 显示期间为 `hidden`、隐藏后为 `missing`。
- 3 轮各 60 次 toggle（4 次/秒）与 40 次连续 toggle 全部返回 0；gnome-shell 每次约
  85 ms CPU、连续时 22 ms，三轮持平；gnome-shell RSS 397 → 395 MB；零 JS 错误；
  daemon PID 不变。
- `kill -9` 后扩展约 1 秒重启新 daemon；禁用扩展后 show 由 D-Bus 激活未受监管
  daemon，hide 后仍常驻；重新启用后约 1 秒移交给受监管 daemon。
- 重复 daemon 退出码 10；daemon 空闲 10 秒 CPU 为 0；XDG 目录 700、数据库 600。

此前在锁屏状态下以命令验证（扩展被 GNOME 禁用，daemon 未受监管）：show/hide/toggle
与 60 次 toggle 均返回 0，PID 不变，gnome-shell 无错误。锁屏时 Mutter 不映射新窗口，
焦点与画面需解锁后复验。

## 4. 验收状态

2026-11-10 全部完成：自动验证与 3.1–3.5 共 19 项人工/命令验收均通过。焦点、
无动画隐藏、失焦隐藏和双显示器位置由用户在 Fedora 42 GNOME 48.7 Wayland
实机确认。P1 关闭，进入 P2。
