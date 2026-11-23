# Askoala 威胁模型与插件发布检查清单

范围：Fedora 42 / GNOME 48 / Wayland 上的 Askoala daemon、CLI、GNOME Shell 扩展和
外部插件。目标是保护用户数据（剪贴板历史、home 目录、会话总线上的其他服务），
以及启动器本身的可用性。

## 1. 资产

| 资产 | 位置 | 敏感度 |
| --- | --- | --- |
| 剪贴板历史 | `$XDG_STATE_HOME/askoala/clipboard.sqlite`（0600） | 高：可能含密码、令牌 |
| 使用记录、插件授权 | `state.sqlite`（0600） | 中 |
| 插件私有数据 | `$XDG_DATA_HOME/askoala/plugin-data/<id>/` | 由插件决定 |
| 用户 home 与会话总线 | — | 高：插件逃逸的主要目标 |
| 粘贴注入能力 | GNOME 扩展的虚拟键盘 | 高：可向任意窗口输入 |

## 2. 信任边界与攻击者

1. **外部插件**：不可信代码。默认假设插件是恶意的。
2. **插件包**：来自网络的归档，可能被篡改或特制。
3. **会话总线上的其他进程**：与用户同权，但不应能读到剪贴板历史或伪造事件。
4. **配置与数据文件**：可能损坏，也可能被同用户进程改写。
5. **本地同用户恶意进程**：可以直接读用户文件，不在防护范围内；我们只保证
   Askoala 不扩大它的能力（例如不把剪贴板广播到总线上）。

不在范围内：root 攻击者、内核漏洞、GNOME Shell 本身被攻破。

## 3. 威胁与缓解

| # | 威胁 | 缓解 | 验证 |
| --- | --- | --- | --- |
| T1 | 插件读取 home、SSH 密钥、浏览器数据 | bubblewrap `--unshare-all`，只读 `/usr`、少量 `/etc` 与插件目录，私有 `/tmp`，无 home | `sandbox_hides_home_and_network_unless_granted` |
| T2 | 插件联网外传数据 | 默认无网络命名空间，`network` 需安装时同意，可撤销 | 同上（只见 `lo`） |
| T3 | 插件通过 D-Bus 操作桌面、读剪贴板 | 沙箱内无会话总线 socket；剪贴板只经宿主 capability，未授权返回 `-32001` | `capability_broker_*`、`declared_but_revoked_storage_is_denied` |
| T4 | 插件耗尽内存/进程拖垮桌面 | systemd scope：`MemoryMax=512M`、禁 swap、`TasksMax=64`、`CPUWeight=50`；超限计为崩溃并熔断 | `memory_limit_stops_a_runaway_plugin` |
| T5 | 插件发送超大或畸形协议消息 | 4 MiB 帧、20 000 项、16 KiB 字段上限；违规即结束插件 | `oversized_*`、`invalid_json_*` |
| T6 | 插件卡死阻塞 UI | 查询在后台线程，invoke 5 秒超时，初始化 5 秒超时 | `*_timeout_*` |
| T7 | 恶意归档写出插件目录（`..`、绝对路径、链接） | 只接受普通文件和目录，拒绝 `..`/绝对路径/符号与硬链接/设备文件，`create_new` 不跟随链接，先解到 staging | `hostile_packages_are_refused_and_leave_nothing_behind` |
| T8 | 归档炸弹 | 最多 10 000 个文件、256 MiB（解压后计） | 同上 |
| T9 | 插件包带 setuid 文件 | 安装时权限归一为 0644/0755 | `installs_a_directory_then_upgrades_atomically` |
| T10 | 插件冒充内置命令 | 保留 id（launch、plugin、clip-stack、shortcuts、演示命令） | `reserved_id` 用例 |
| T11 | 其他总线进程窃听剪贴板 | 扩展把 `ClipboardChanged` 单播给它启动的 daemon（按 PID 核对 `WatchClipboard` 调用方），不广播 | 实机：doctor `clipboard.history` |
| T12 | 其他总线进程伪造剪贴板事件 | daemon 只接受扩展总线名当前 owner 发出的信号 | `ClipboardWatch` 实现 |
| T13 | 密码进入剪贴板历史 | 带 `x-kde-passwordManagerHint` 的复制不发送文本；`exclude_apps`；暂停与清空（清空后 VACUUM） | `records_searches_pastes_and_manages_history` |
| T14 | 历史文件被其他用户读取 | 0600 创建并在打开时收紧 | `file_is_private_and_pause_and_clear_persist` |
| T15 | 命令注入（Desktop Entry、插件 action、输入） | 所有进程以参数数组启动，不经 shell；应用经 `gio launch` | 审计记录（`docs/development-plan.md` 2026-11-24） |
| T16 | 粘贴注入到错误窗口 | 只在用户在 Askoala 中明确选择后执行；目标为呼出前最后一个普通窗口；目标未获得焦点则不注入 | 实机验收 P6 |
| T17 | 损坏的配置或数据库让启动器不可用 | 配置解析失败用默认值；SQLite 损坏改名隔离后重建 | `broken_file_falls_back_*`、`garbage_is_quarantined_*` |
| T18 | 非受监管 daemon 抢占窗口生命周期 | 只有扩展启动的 daemon 可替换其他实例；非受监管实例主动移交 | P1 验收 |

## 4. 已知剩余风险

- 沙箱共享 `/usr` 和部分 `/etc`（如 `/etc/passwd`），插件可读系统用户名列表。
- `network` 授权后不区分目标主机；需要更细粒度时再考虑代理。
- 插件包没有签名或 hash 校验，来源可信度由用户判断。
- 粘贴注入依赖 GNOME 私有 API，扩展必须声明支持的 Shell 版本。
- `allow_unsandboxed = true` 会让插件拥有用户全部权限，doctor 与 Desktop
  Integration 会明确显示。

## 5. 插件发布检查清单

发布前由插件作者自查，评审第三方插件时也按此核对：

- [ ] `plugin.toml` 通过校验：小写 `id`、`protocol = 1`、相对 `entrypoint`。
- [ ] `capabilities` 只列真正需要的；需要联网时声明 `network` 并在 README 写明
      访问哪些主机、发送什么数据。
- [ ] 不依赖沙箱外的路径：只读自己的目录，临时文件写 `/tmp`，持久数据用
      `storage` capability。
- [ ] 不依赖 `HOME` 下的配置文件、D-Bus、Wayland 或桌面通知。
- [ ] stdout 只输出协议；日志写 stderr，不记录用户输入中的敏感内容。
- [ ] 查询响应及时：轮询取消，长任务流式渲染；invoke 在 5 秒内返回。
- [ ] 视图在限制内：每条消息 < 4 MiB、列表 ≤ 20 000 项、字段 ≤ 16 KiB、每项
      ≤ 16 个 action。
- [ ] 常驻内存远低于 512 MiB，线程数远低于 64。
- [ ] 归档只含普通文件和目录，用 `--owner=0 --group=0` 打包，入口可执行，
      不含 setuid 位（参考 `examples/plugin-template/package`）。
- [ ] 在默认沙箱下用 `askoala plugin install` 安装并跑通全部功能，撤销各项
      capability 后插件仍能给出可理解的错误。
- [ ] README 写明版本兼容范围和数据保存位置，卸载时 `--purge` 能删除全部数据。
