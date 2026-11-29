# 、

# skoala 分阶段开发计划

文档状态：执行中  
最后更新：2026-11-15  
总体状态：P0–P3 已完成，P4 进行中

## 1. 计划规则

- 严格按阶段门槛推进；高风险技术验证未通过前不展开大规模功能开发。
- 每个阶段开始时将状态改为“进行中”，完成全部验收后才改为“已完成”。
- 阻塞超过一个工作日时记录原因、影响和下一步，不用完成百分比掩盖阻塞。
- 每次开发同步更新本文件的状态表、阶段 checklist 和进度日志。
- 设计发生变化时先更新 `docs/design.md`，再实现代码。
- 所有“已完成”项必须能关联到测试、验证记录或可运行产物。

状态枚举：`待开始`、`进行中`、`阻塞`、`已完成`、`已取消`。

## 2. 总体里程碑

| 阶段 | 名称 | 预计工期 | 当前状态 | 主要产物 |
| --- | --- | ---: | --- | --- |
| P0 | 高风险技术验证 | 3-5 天 | 已完成 | GPUI/Wayland/GNOME spike 报告 |
| P1 | 工程基础、单实例与平台桥接 | 1.5-2 周 | 已完成 | workspace、CLI、D-Bus、GNOME 窗口桥接 |
| P2 | UI 外壳与会话路由 | 1-2 周 | 已完成 | 可唤醒的输入、列表、明细、面板 |
| P3 | 插件协议、SDK 与运行时 | 2 周 | 已完成 | 外部插件协议、监管、mock plugin |
| P4 | launch 插件 | 1-2 周 | 已完成 | 应用/插件索引、搜索、启动、刷新 |
| P5 | plugin 管理插件 | 1 周 | 已完成 | 安装、启停、权限、快捷键命令 |
| P6 | clip-stack 与 GNOME 增强能力 | 1.5-2 周 | 已完成 | 历史记录、回填、模糊增强 |
| P7 | 安全、性能与可靠性 | 1-2 周 | 进行中 | 沙箱、熔断、性能达标、诊断 |
| P8 | Fedora 42 打包与发布 | 1 周 | 待开始 | RPM、升级测试、发布文档 |

基于 P0 验证结论，预计单人总工期仍为 10-14 周；平台基础工作前移，但不增加
总阶段数量。

## 3. P0：高风险技术验证

目标：在架构冻结前验证 GPUI 和 GNOME Wayland 的关键能力。

任务：

- [x] 建立最小 Cargo 工程并固定可构建的 GPUI revision。
- [x] 打开无边框 GPUI 窗口，验证 alpha 透明、隐藏、恢复和常驻生命周期。
- [x] 验证中文输入法和剪贴板基本读写。
- [x] 验证输入框键盘导航、grapheme 边界和选区行为。
- [x] 验证 Fedora 42 上 Vulkan/软件渲染和错误诊断。
- [x] 验证多显示器、100%/混合 DPI、窗口居中和当前显示器选择。
- [x] 实现临时 toggle，验证 D-Bus 和 GNOME 扩展激活焦点。
- [x] 验证窗口可见时 toggle 隐藏、恢复输入焦点和快速连续调用。
- [x] 验证失焦策略，并确认不采用关闭/重复创建的常驻方案。
- [x] 制作 GNOME Shell blur 最小原型，记录所用 Shell API。
- [x] 验证 Shell 扩展原焦点记录和粘贴注入。
- [x] 验证 Shell 扩展后台剪贴板变更监听。
- [x] 验证扩展缺失时的半透明及 copy-only fallback。
- [x] 完成 P0 稳定性观察并检查进程、扩展和 journal。
- [x] 输出 spike 报告、已知问题和 GPUI/扩展 go/no-go 结论。

验收门槛：

- GPUI 在 Fedora 42 Wayland 会话中完成 P0 稳定性观察，无崩溃和明显渲染错误；
  2026-08-05 以连续 15 分钟数据由用户人工接受，更长观察纳入 P7 的 24 小时验收。
- 快捷键触发后窗口能获得键盘输入；连续 toggle 结果确定。
- 输入法、多 DPI 和透明 fallback 至少有一条稳定实现路径。
- 剪贴板完整后端或明确可接受的替代后端通过实机验证。
- 对所有失败能力都有可检测的兼容模式，不依赖未验证假设。

## 4. P1：工程基础、单实例与平台桥接

目标：建立可持续开发、测试和运行的工程骨架，并把 P0 窗口 spike 提炼为正式
GNOME 平台桥接。

任务：

- [x] 创建 Cargo workspace、crate 边界和统一 lint 配置。
- [x] 固定 GPUI 及基础依赖，记录 Fedora 构建依赖 `libxkbcommon-x11-devel`。
- [x] 建立错误类型、配置加载、XDG 目录和 tracing。
- [x] 实现 CLI 参数和稳定退出码。
- [x] 使用 `zbus` 实现 `com.lonestack.askoala.App` 服务、客户端和单实例所有权。
- [x] 实现 show、hide、toggle、invoke 请求模型、串行化和冷启动排队。
- [x] 从 P0 spike 提炼正式 GNOME 扩展，保留无动画隐藏、恢复、居中、激活和
  默认失焦隐藏。
- [x] 定义 `com.lonestack.askoala.Platform.Gnome` 协议、独立包版本、协议版本和 capability。
- [x] 实现 Rust Linux 平台 backend、D-Bus owner 监听、版本协商和状态诊断。
- [x] 实现窗口创建后的平台握手；扩展可用时进入单窗口常驻最小化模式。
- [x] 实现无闪现登录启动：扩展可用时首次映射即隐藏，扩展缺失时等待首次调用
  再创建窗口。
- [x] 实现无扩展 fallback：隐藏时退出，后续调用由 D-Bus/systemd 重新激活。
- [x] 添加 systemd user unit 和 D-Bus activation 文件。
- [x] 建立 SQLite schema version 和迁移框架。
- [x] 配置基础 CI：format、clippy、unit test 和 build。
- [x] 实现 `askoala doctor`，报告 Wayland、Shell、扩展、协议、capability 和实际
  窗口 backend。
- [x] 提供 GNOME 扩展开发打包、安装、升级和重新登录提示脚本。

验收门槛：重复启动不产生两个主进程；服务未运行时 CLI 能激活服务并在窗口就绪
后执行首个请求；`askoala --toggle` 完整经过 CLI、主进程、平台 backend 和扩展，
可无动画隐藏、恢复及重新聚焦；并发窗口命令结果确定。扩展缺失或协议不兼容时
进入退出/重新激活 fallback，仍能再次搜索和启动应用。日志和配置位于正确 XDG
目录；登录启动不闪现窗口；`doctor` 说明实际 backend；单元测试、lint、GJS
语法和扩展打包全部通过。

## 5. P2：UI 外壳与会话路由

目标：完成不依赖真实插件的完整 UI 工作流。

2026-11-17 按调研结论调整范围：窗口状态机由 P1 后的销毁/新建生命周期取代；
Panel 视图推迟到 P5 按需实现；窗口固定尺寸，不做动态高度。

任务：

- [x] 定义声明式视图模型（List、Detail、Action、加载/错误状态）和进程内
  `Provider` 接口；查询带 `query_id`，过期结果丢弃。
- [x] 实现列表、虚拟滚动、选中、图标、副标题、附加信息和多 action 展示。
- [x] 实现列表 + 明细分栏和独立明细视图。
- [x] 实现 loading、empty、error、stale 和 refresh 状态。
- [x] 实现 Enter、Escape 分层返回、上下/翻页、Ctrl+K 动作面板、Tab 进入命令和
  Ctrl+R。
- [x] 实现插件命令 alias、参数模式、`--plugin`/`--invoke` 和 session 路由。
- [x] 实现主题常量与半透明/模糊两档面板。
- [x] 用内存 fake provider 覆盖长文本、大列表、错误和流式更新。
- [x] 添加会话状态单元测试和 Fedora 42 实机记录（2026-11-17 用户实机确认）。

验收门槛：仅使用 fake provider 即可完整演示输入、查询、选择、明细、动作、刷新、
插件切换和隐藏；10k 条结果滚动流畅；旧查询结果不会覆盖新查询；任何动态结果都
不会造成主要布局跳动或文字重叠。

## 6. P3：插件协议、SDK 与运行时

目标：让独立 Rust 插件可靠地驱动 P2 的全部 UI。

2026-11-17 按调研结论调整范围：外部插件进程适配到 P2 的进程内 `Provider`
接口；每次渲染发送完整视图，不做增量 `patch`；首版授权即 manifest 声明，
用户撤销与授权存储随 P5 插件管理实现；bubblewrap 沙箱仍在 P7。

任务：

- [x] 定义 manifest v1、协议 v1 和兼容性规则。
- [x] 实现 Content-Length JSON-RPC framing、请求关联、取消和超时。
- [x] 实现 `initialize`、`query`、`cancel`、`render`、`invoke`、`shutdown` 和
  `host/call`。
- [x] 实现插件发现、按需启动、退出检测、退避重启和崩溃熔断。
- [x] 实现 stdout 协议流与 stderr 日志隔离。
- [x] 实现消息大小、条目数、文本长度和单查询并发限制。
- [x] 实现能力声明校验和 host capability broker（首个能力：`storage`）。
- [x] 提供 workspace 内的 Rust SDK 和示例插件。
- [x] 编写 mock plugin 与协议一致性测试。
- [x] 测试乱序响应、超时、异常退出、无效 JSON 和协议版本不兼容。

验收门槛：外部示例插件可以展示列表、明细、流式和错误状态并调用获批能力；
插件崩溃不影响主程序；旧 query 响应不能覆盖新结果；无权限调用被稳定拒绝。

## 7. P4：launch 插件

目标：交付默认搜索、应用启动和插件入口。

2026-11-17 调整：launch 作为内置进程内 `Provider` 实现（P3 调研结论），命令
入口来自 P3 发现的插件和其余内置命令；启动走 `gio launch`（GIO 实现 Desktop
Entry 字段码和 D-Bus 激活，且不经过 shell）并包进 `systemd-run --user --scope`
脱离 daemon 的 cgroup；首版用内存索引，不做磁盘缓存（扫描 200 个 entry 约数
十毫秒，常驻进程只在启动和变更时扫描）。

任务：

- [x] 扫描 `$XDG_DATA_HOME` 与 `$XDG_DATA_DIRS`（含 Flatpak export）下的
  Desktop Entry，按 desktop file ID 去重。
- [x] 正确实现 `Type`、`Hidden`、`NoDisplay`、`OnlyShowIn`、`NotShowIn` 和
  `TryExec` 过滤，以及本地化 `Name[zh_CN]` 等字段。
- [x] 将内置命令和外部插件作为命令条目加入索引。
- [x] 使用 `notify` 监听目录变更并重建索引，默认 5 分钟兜底刷新。
- [x] 按 Freedesktop Icon Theme 规范解析图标（当前主题 → hicolor → pixmaps）。
- [x] 使用 `nucleo-matcher` 模糊匹配名称、通用名称、关键词、可执行名和 alias。
- [x] 加入 frecency 排序（使用次数 + 最近使用时间衰减），排序有确定性测试。
- [x] 安全启动应用并在 SQLite 中记录使用事件。
- [x] 实现空查询、无匹配和数据源错误状态。
- [x] 建立 1k/10k/50k 条目的查询耗时测试。

验收门槛：系统菜单中可见的应用能被发现并启动；隐藏项不会泄漏；安装或删除
Desktop Entry 后索引会更新；常见规模查询 P95 低于 50 ms。

## 8. P5：plugin 管理插件

目标：用户能够检查和管理内置及第三方插件。

2026-11-18 调整：安装入口同时提供 CLI（`askoala plugin …`）和启动器内输入路径；
包格式为目录与 `.tar.gz`；能力在安装时确认（CLI 询问或 `--yes`，启动器条目
明细列出），之后可逐项撤销。`PanelView` 不需要，不引入。

任务：

- [x] 展示插件版本、来源、状态、权限和运行健康度。
- [x] 实现本地目录或归档安装，校验 manifest 和路径安全。
- [x] 使用临时目录和原子切换完成安装/升级。
- [x] 实现启用、禁用、卸载、重启和数据保留选择。
- [x] 保护内置插件，禁止卸载关键插件。
- [x] 展示权限并支持撤销后重启插件。
- [x] 生成全局和插件专用快捷键命令。
- [x] 在详情面板提供最近错误和 journal 查询入口。
- [x] 提供一个独立仓库可复制的第三方插件示例。

验收门槛：第三方 Rust 插件能完成构建、安装、调用、禁用和卸载闭环；恶意
归档不能写出插件目标目录；权限变化立即反映在 host call 行为中。

## 9. P6：clip-stack 与 GNOME 增强能力

目标：交付 Fedora 42 GNOME Wayland 下可用的剪贴板历史和玻璃增强。

2026-11-19 调整：回车默认粘贴回原窗口，动作面板保留仅复制；历史为独立的
`clipboard.sqlite`，默认 30 天/1000 条/单条 256 KiB；默认跳过带密码管理器标记
的内容。Askoala 自己写入剪贴板时按去重规则只把该条移到最前。

任务：

- [x] 实现文本历史数据库、去重、排序、搜索和删除。
- [x] 实现最大条数、保留期、大小限制、暂停和清空。
- [x] 实现 clipboard backend trait 和 copy-only fallback。
- [x] 在 P1 正式扩展协议上增加 clipboard 和 paste capability（blur 已于 2026-11-10 提前加入）。
- [x] 监听 selection 变化并避免捕获 Askoala 自己的重复写入。
- [x] 记录唤醒前焦点并验证隐藏后恢复目标窗口。
- [x] 实现自动粘贴、超时和失败回退。
- [x] 实现真实 blur 的启用、关闭和版本不兼容回退。
- [x] 把 clipboard、paste 和 blur capability 状态加入 `askoala doctor` 和 plugin
  面板。
- [x] 测试文本编辑器、浏览器、终端和 GTK 应用间的复制粘贴。
- [x] 测试锁屏、扩展重连和主程序重启时的 clipboard/paste 状态恢复。

验收门槛：受支持的 GNOME 版本上能连续记录并回填文本；失败时内容仍保留在
剪贴板；扩展被禁用或崩溃时 launch 和主程序 UI 不受影响。

## 10. P7：安全、性能与可靠性

目标：将功能原型提升为可长期常驻的桌面程序。

2026-11-24 调整：bubblewrap 不可用时默认拒绝运行插件，可用
`[plugins] allow_unsandboxed = true` 显式放行；新增 `network` 能力（共享网络
命名空间，安装时确认）；每个插件 `MemoryMax=512M`、`TasksMax=64`、`CPUWeight=50`
（`[plugins]` 可调），超限被结束计为一次崩溃。

任务：

- [x] 通过 `bubblewrap` 按插件权限构造沙箱。
- [x] 限制插件进程资源、启动频率和崩溃重试。
- [x] 审计所有进程启动路径，确认不经过 shell。
- [x] 增加数据库迁移、缓存损坏、磁盘满和权限错误测试。
- [x] 优化冷启动、常驻内存、toggle 和查询延迟。
- [ ] 进行至少 24 小时常驻稳定性测试。
- [ ] 完成键盘可访问性、长文本、RTL/IME 和高对比度检查。
- [x] 完善 `askoala doctor`、结构化日志和故障导出。
- [x] 测试扩展禁用/启用、D-Bus owner 变化、Shell 会话重启和协议版本切换恢复。
- [x] 建立安全威胁模型和插件发布检查清单。

验收门槛：24 小时运行无不可恢复错误；插件崩溃和缓存损坏可自愈；性能达到
设计指标；高风险能力均受权限控制并有审计测试。

## 11. P8：Fedora 42 打包与发布

目标：提供可安装、可升级和可卸载的 Fedora 包。

任务：

- [ ] 编写 RPM spec 和可复现 release 构建流程。
- [ ] 安装二进制、Desktop Entry、图标、内置插件和 D-Bus 文件。
- [ ] 打包 systemd user service 和 GNOME Shell 扩展子包。
- [ ] 验证 SELinux、bubblewrap、文件权限和 XDG 目录。
- [ ] 测试全新安装、覆盖升级、降级保护和卸载数据策略。
- [ ] 验证 GNOME 扩展升级后的兼容检测、重新登录提示和旧协议 fallback。
- [ ] 编写 GNOME 快捷键配置、扩展启用和故障排查文档。
- [ ] 生成 changelog、版本说明和已知限制。
- [ ] 在干净 Fedora 42 用户环境执行最终验收。

验收门槛：RPM 可在干净 Fedora 42 上安装并完成 launch 全流程；升级不丢失
用户配置和历史；卸载不留下运行服务；已知兼容模式在文档中准确说明。

## 12. 跨阶段质量要求

每个阶段都必须执行适用项：

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

涉及平台行为的阶段还需要 Fedora 42 GNOME Wayland 实机记录。不能用 XWayland
测试结果替代 Wayland 验收。GNOME 扩展还需执行 GJS 语法检查、Shell 脚本检查和
`gnome-extensions pack`。性能数据应记录硬件、构建模式、数据规模和采样方法。

## 13. 当前进度

| 项目 | 状态 | 证据/说明 |
| --- | --- | --- |
| 可行性分析 | 已完成 | `docs/design.md` 第 2 节 |
| 总体架构设计 | 已完成 | `docs/design.md` |
| 分阶段计划 | 已完成 | 本文档 |
| P0 技术验证 | 已完成 | 全部高风险桌面能力已通过或形成明确兼容策略 |
| P0 后计划复核 | 已完成 | 平台桥接前移至 P1，P2/P6/P7/P8 边界已调整 |
| P1 工程实现 | 已完成 | workspace、CLI/D-Bus、双 backend、doctor、CI 和安装脚本 |
| P1 自动验证 | 已完成 | 21 个测试及 fallback/systemd/并发冷启动端到端检查通过 |
| P1 实机验收 | 已完成 | 19 项全部通过，记录见 `docs/p1-validation.md` |
| P2 UI 外壳与会话路由 | 已完成 | 会话状态机、动作面板、分层 Esc，实机验收通过 |
| P3 插件协议与运行时 | 已完成 | 协议 v1、SDK、监管与熔断、hello 插件实机通过 |
| P4 launch | 已完成 | 应用索引、搜索、frecency、Shell 激活，实机验收通过 |
| P5 plugin 管理 | 已完成 | 安装器、状态与授权、管理命令、CLI 与模板插件，实机验收通过 |
| P6 clip-stack | 已完成 | 剪贴板历史、粘贴回原窗口、扩展 v10，实机验收通过 |

当前下一步：P7 剩余项：性能、24 小时常驻、可访问性、诊断导出、会话恢复和威胁模型。

## 14. 进度日志

日志按倒序维护。每条必须说明阶段、变化、验证结果和遗留问题。

### 2026-11-25（插件多命令）

- 计划外需求：一个插件提供多个命令。不保留旧写法：顶层 `aliases`/`argument_mode`
  移除，改为必填的 `[[commands]]`（1–16 个，id 与别名在插件内唯一）。
- 完成：manifest `CommandSpec` 与 `command_id`；`query`/`invoke`/`submit` 带
  `command`；运行时每个命令一个 `ExternalCommand` provider，共用同一
  `ExternalPlugin` 进程、设置、存储与授权；`PluginHost::providers` 展开所有命令；
  SDK `Query::command`，`invoke`/`submit` 增加 `command` 参数；`plugin` 命令显示
  命令数、列出各命令及快捷键并逐个提供打开动作；hello 拆为 `hello.greet` 与
  `hello.counter`，模板改为 `word-count.count`。
- 验证：fmt、严格 clippy、136 个测试通过，新增覆盖多命令解析、重复 id/别名与空
  名称拒绝、缺少 `[[commands]]` 拒绝、两个命令的 id/别名/参数模式/图标继承、
  两个命令共用同一进程且插件收到正确的命令名。
- 阻塞：多命令在启动器中的表现待用户实机验证。

### 2026-11-25（插件设置）

- 计划外需求：插件级设置（为大模型类插件的网关 URL、模型、API Key 做准备）。先调研
  Raycast/Alfred/Ulauncher 的密码类配置存储，结论与设计见 `docs/design.md` 6.6。
- 完成：manifest `[[settings]]`（五种类型及校验）、`initialize.settings`、
  `settings` 通知与 `live_settings`；`askoala-plugin-runtime::settings`
  （`PluginSettings`、`SecretStore`，文件/内存/不可用实现）；`ExternalPlugin` 必填
  引导、追加“Plugin Settings…”、保存后通知或重启；`PluginHost`/`plugin` 命令入口；
  `askoala-platform-linux::keyring`（Secret Service，plain 会话，zbus 直接调用）；
  表单新增 `password` 字段（圆点显示、禁止复制/剪切）；新设置
  `plugins.allow_plaintext_secrets`；doctor 与 Desktop Integration 显示密钥存储；
  hello 与模板插件加入示例设置。
- 验证：fmt、严格 clippy、135 个测试通过，新增覆盖设置声明解析与拒绝、默认值、
  必填与范围校验、密钥不写入设置文件、表单不带回密钥且留空保留、删除、手工错误
  类型回退、文件存储 0600、不可用存储的报错、必填项未填时不启动插件、动作追加、
  `live_settings` 下不重启而普通插件重启。实机：钥匙串写入、覆盖、读取、按插件
  删除的往返测试通过并已清理。
- 实机：用户确认必填引导、密码框、保存后立即生效、管理命令入口；钥匙串条目经
  `secret-tool` 确认（“密码和密钥”需另装 seahorse，文档已注明）。
- 阻塞：无。

### 2026-11-25（设置页）

- 计划外需求：全局设置页。设计见 `docs/design.md` 10.1；插件设置以后放在插件内部。
- 完成：`askoala_core::settings` 描述表（13 项）与 `AppConfig::set_value`/`value`
  （按键名改一行、删除即恢复默认、写前校验）；`askoala-platform-linux::hotkey`
  （读取 GNOME 自定义与内置快捷键、冲突检测、复用已有 Askoala 条目）；内置
  `settings` 命令；daemon 新增 `ConfigChanged`（立即应用可热更新的设置）与
  `Restart`，呼出时检查 `config.toml` 修改时间；剪贴板设置可热更新（记录开关、
  条数/天数/大小限制、跳过与排除）。
- 验证：fmt、严格 clippy、130 个测试通过，新增覆盖每项设置都存在于配置、各类型
  解析与显示、写回保留注释与校验失败不写入、快捷键解析/显示/GVariant 转义/识别
  Askoala 条目、设置命令的切换/表单校验/恢复默认/需重启提示/确认开关。实机只读
  检查：识别出用户现有的 Alt+Space 条目，Ctrl+Space 报告被 Ulauncher 占用，
  Super+A 报告被 GNOME 占用。
- 阻塞：设置页界面与快捷键修改待用户实机验证。

### 2026-11-25（主题）

- 计划外需求：亮色/暗色主题（参考 Raycast）与自定义主题，设计见 `docs/design.md`
  5.4。
- 完成：`askoala_ui::theme`（语义颜色与尺寸、内置 Light/Dark、高对比度叠加、自定义
  文件解析与范围检查、模板生成、`resolve` 回退）；界面全部改用主题：同行标题与副标
  题、悬停、按键小方块、主题圆角与字号/字体、1.5 px 闪烁光标与主题选区色、表单控件
  底色；表单页面改用固定像素宽度（滚动容器内的百分比宽度会塌成内容宽度，Name 字段
  曾因此缩成小方块）。daemon 跟随 GNOME `color-scheme` 与高对比度，新增 `themes`
  命令与 `AppConfig::set_theme`（只改一行）；doctor 输出 `appearance.theme`。
- 验证：fmt、严格 clippy、123 个测试通过，新增覆盖颜色解析、继承与错误拒绝、模板
  往返、system/内置/自定义/损坏/缺失主题的解析与回退、写回配置保留其余内容。
- 修复：输入时每个字符出现多次。调试日志显示输入法的一次 `CommitString` 被重复
  收到三次：GPUI 在 Wayland seat 重新通告键盘能力（如新增虚拟或外接键盘）时新建
  `zwp_text_input_v3` 却不销毁旧的，输入法把提交发给每一个对象。vendor gpui 第二处
  补丁：新建前销毁旧对象（`vendor/gpui-askoala.patch`、`vendor/README.md`）。
- 阻塞：两套主题与自定义主题的视觉效果待用户确认。

### 2026-11-25（Quicklinks 与通用表单）

- 计划外需求：Quicklinks（关键词 → URL，默认浏览器打开），讨论后定为新内置命令
  加入根搜索，支持 `{query}` 占位符，在启动器内新增/编辑/删除。
- 完成：协议新增声明式表单（`Form`/`FormField`/`FieldKind`：text、checkbox、
  select）、动作 `kind = form` 与 `submit` 请求（字段错误保持表单），限制检查
  覆盖表单；`Provider::submit`、SDK `Plugin::submit`、运行时转发；UI 新增
  `FormPage`（焦点、Tab 切换、必填检查、错误显示、提交中状态、确认式空表单），
  输入框支持紧凑尺寸；launch 新增 `RootSource`，与应用索引合并排序；新 crate
  `askoala-quicklinks`；扩展 v12 新增 `uri-open-v1`（`OpenUri`）；hello 插件加入
  “Change Greeting…”表单作为第三方示例。
- 验证：fmt、严格 clippy、118 个测试通过，新增覆盖 URL/关键词校验与编码、手工
  文件的稳定 id、表单创建/校验失败/编辑/打开/删除、根搜索命中名称与关键词、
  `docs serde json` 参数条目与编码、根搜索中的表单经 launch 提交、手工改文件后
  即时生效、外部插件表单提交与字段错误、表单 JSON 形态与限制。
- 阻塞：扩展 v12 需重新登录；表单样式与交互待实机确认。

### 2026-11-24（P7 性能测量、诊断导出与可访问性）

- 完成：daemon 与 UI 输出 debug 级延迟日志（请求到窗口打开、查询到最终结果）；
  `packaging/bench/measure` 测冷启动、呼出、查询与内存；`packaging/bench/soak`
  无干扰采样常驻 daemon（RSS、线程、fd、插件、告警/错误、重启）；
  `install-dev` 支持 `ASKOALA_PROFILE=release`。`askoala doctor --export <文件>`
  写出 0600 的诊断报告（doctor 输出、config、最近 400 行 daemon 日志与 Shell
  相关日志，不含剪贴板库）。`docs/threat-model.md`：资产、信任边界、18 项威胁
  与验证、剩余风险、插件发布检查清单。输入框随光标横向滚动并裁剪，修正 IME
  候选框定位；跟随 GNOME 高对比度设置（不透明面板、加强对比）。扩展 v11 声明
  `session-modes` 含 `unlock-dialog`，锁屏不再结束受监管 daemon，锁屏期间不转发
  剪贴板、不粘贴、不启动应用。
- 性能（release，锁屏下自动测量）：daemon 就绪 15.6 ms、索引 126 ms；呼出到窗口
  打开 P50 17.6 ms / P95 22.5 ms（目标 < 100 ms）；查询 P50 2.3 ms / P95 2.8 ms
  （目标 < 50 ms）；RSS 空闲 103 MiB，30/100/1000 次呼出后 123/125/126 MiB，
  无持续增长；22 个线程。
- 进行中：24 小时常驻采样（`askoala-soak.service`，每 5 分钟写
  `~/.local/state/askoala/soak.csv`）。
- 恢复测试（实机，扩展 v11）：结束受监管 daemon 后扩展重新拉起并恢复记录；
  禁用扩展时 daemon 随之退出，期间请求经 D-Bus 激活非监管 daemon（只读历史）；
  重新启用后移交给受监管 daemon 并恢复剪贴板记录（`wl-copy` 探针写入）；重新
  登录（Wayland 下即 Shell 会话重启）后恢复受监管状态。协议版本不符时
  `GnomeExtension::connect` 拒绝连接，daemon 按无扩展运行。
- 内存上限测试会触发真实的 cgroup OOM 并写入内核日志，改为 `#[ignore]`，按需运行。
- 阻塞：锁屏后 daemon 存活、高对比度与长输入待实机确认；24 小时采样进行中。

### 2026-11-24（P7 沙箱、资源限制与数据库自愈）

- 阶段：P7 安全、性能与可靠性，状态从“待开始”更新为“进行中”。
- 完成：`sandbox` 模块：插件经 `systemd-run --user --scope`（独立 slice、内存/
  任务/CPU 权重限制）和 `bwrap --unshare-all --die-with-parent --new-session
  --clearenv` 启动，只读 `/usr` 与必要 `/etc` 文件、只读插件目录、私有 `/tmp`，
  无 home/D-Bus/Wayland/网络；`network` 授权时共享网络并绑定 DNS 配置；doctor
  与 Desktop Integration 显示沙箱状态。`--die-with-parent` 依赖 Linux
  `PR_SET_PDEATHSIG`，它跟随创建子进程的线程而非进程：插件曾在发起首个查询的
  后台线程结束时被立即杀掉，现改为由一个常驻线程统一 spawn。`askoala-core::sqlite`
  统一打开 SQLite：0600、快速完整性检查，损坏或非数据库文件改名为
  `.corrupt-<时间>` 后重建，权限错误原样上报；状态库迁移前 `VACUUM INTO` 备份。
- 审计：进程启动点只有 `gio launch`（经 systemd-run）、插件（经 systemd-run 与
  bwrap）、doctor 的只读诊断命令、`gsettings` 读取图标主题和 D-Bus 激活回退的
  自身二进制；全部用参数数组，无 shell。
- 验证：fmt、严格 clippy、111 个测试通过，新增覆盖沙箱内读不到 home、只有 `lo`
  网卡、HOME 为 `/tmp`、可读自身目录、`network` 授权后可见主机网卡、64M 内存
  限制结束失控插件并计为崩溃、插件在启动线程结束后存活、损坏文件隔离重建、
  不可写目录报错、磁盘满识别、状态库损坏自愈。实机 hello 插件运行于
  `app-askoala-plugins.slice` 下的独立 scope。
- 发现：锁屏时 GNOME 停用扩展，扩展的 `disable()` 结束受监管 daemon，期间请求由
  D-Bus 激活非监管 daemon，解锁后再移交；列入后续“Shell 会话恢复”检查。
- 阻塞：无。

### 2026-11-24（P6 clip-stack 完成）

- 阶段：P6 clip-stack 与 GNOME 增强能力，状态从“待开始”更新为“已完成”。
- 完成：扩展 v9 新增 `clipboard-v1`（owner-changed 监听，按 PID 只把文本单播给
  受监管 daemon，密码管理器标记内容不带文本）与 `paste-v1`（跟踪最后一个非
  Askoala 普通窗口，激活后等焦点再注入 Shift+Insert，超时只保留剪贴板）；
  `askoala-platform-linux` 新增 `ClipboardWatch`（独立连接、只接受扩展名当前
  owner 的信号、扩展重现时重新订阅）与 `paste`/`paste_target`；新 crate
  `askoala-clip-stack`（历史库、`clip-stack` 命令、`Paster` 抽象）；配置新增
  `[clipboard]`；doctor 输出 `clipboard.history`/`clipboard.paste`/数据库路径。
- 验证：fmt、严格 clippy、104 个测试通过，新增覆盖去重与次数、空白/超大跳过、
  条数与保留期裁剪、文件 0600、暂停与清空持久化、密码标记与排除应用跳过、
  多词筛选、粘贴/复制主动作切换、删除、暂停/恢复、二次确认清空。
- 实机：用户重新登录后确认记录、来源与时间、粘贴回文本编辑器/终端/Chrome、
  复制/删除/暂停/恢复/二次确认清空、锁屏后继续记录。另验证 daemon 被结束后由
  扩展拉起并重新订阅、扩展禁用再启用后恢复记录（`wl-copy` 探针写入后删除）。
- 修复：无桌面文件的窗口来源为 GNOME 占位 id `window:<n>`，扩展 v10 改报 WM
  class，daemon 也忽略该占位值；plugin 命令新增“Desktop Integration”条目列出
  扩展协议与 capability、剪贴板记录、粘贴和 blur 状态。
- 修复：`config.toml` 解析失败时 daemon 曾以状态 10 退出，扩展 1 分钟内重启 5 次
  后放弃，D-Bus 激活同样失败，启动器完全不可用。现在 daemon 记录错误并使用默认
  配置继续运行（不覆盖文件），页脚提示配置无效，doctor 输出 `config.status`。
- 实机：用户确认 `appearance.mode` 为 auto/blur/translucent 时模糊开关与
  Desktop Integration 状态一致。
- 阻塞：无。

### 2026-11-19（P5 plugin 管理完成）

- 阶段：P5 plugin 管理插件，状态从“待开始”更新为“已完成”。
- 完成：`askoala-plugin-runtime` 新增安装器（目录/`.tar.gz`、staging、`.store`
  加符号链接原子切换、残留清理）、`plugin_state` 表、`PluginHost`（发现、按
  状态与授权建立实例、未变化的插件保留进程）；`ExternalPlugin` 授权与 manifest
  分离，新增健康信息、重启和退役。新 crate `askoala-plugin-manager` 实现内置
  `plugin` 命令；launch 支持运行时替换命令条目；daemon 收到 `PluginsChanged`
  （管理命令或 D-Bus `ReloadPlugins`）后重建命令集合；CLI 新增 `askoala plugin
  list|install|uninstall|enable|disable`，客户端命令默认只输出警告日志。
  `examples/plugin-template`（word-count，独立 Cargo workspace 与 `package`
  打包脚本）；`install-dev` 改用正式安装器安装 hello，并结束旧 daemon。
- 验证：fmt、严格 clippy、97 个测试通过，新增覆盖目录与归档安装、升级原子
  切换与旧版清理、`..`/绝对路径/符号链接/硬链接/FIFO 归档被拒且无残留、
  setuid 被去掉、保留 id、不可执行入口、开发符号链接只解除链接、授权与启用
  状态、管理命令的安装预览/安装/撤销/禁用/卸载/错误提示、声明但被撤销的
  storage 返回 `-32001`、重启跳过退避、退役后不再启动。隔离 XDG 环境下用 CLI
  跑通模板插件：拒绝授权取消安装、安装、升级、禁用、启用、卸载并删除数据；
  实机 daemon 对 `disable`/`enable` 立即重载（命令数 8 → 9）。
- 实机反馈修复：从路径安装成功后清空参数回到插件列表（新增动作结果
  `ClearArguments`，安装失败仍保留路径）；输入框新增 Ctrl+U、Ctrl+W、按词移动与
  删除等 readline/GTK 编辑键。已进入命令且输入为空时 Backspace 退出命令。新增内置 `shortcuts` 命令（Ctrl+/）查阅按键。
- 实机：用户确认插件列表与明细、撤销/授予 storage、禁用/启用、从路径安装模板
  插件并调用、卸载、新增编辑键与快捷键查阅均符合预期。
- 阻塞：无。

### 2026-11-18（P4 launch 完成）

- 阶段：P4 launch 插件，状态从“进行中”更新为“已完成”。
- 实机反馈修复：扩展 v8 的 `LaunchApp` 改用
  `activate_full(-1, get_current_time_roundtrip())`，D-Bus 调用没有输入事件，
  `activate()` 的旧时间戳会被 Mutter 防抢焦点降级为“已就绪”通知；动作运行中
  失焦时等待动作结果再决定关闭原因，否则被激活的应用先抢走焦点，窗口按“失焦”
  关闭并保留了输入。
- 验证：fmt、严格 clippy、81 个测试通过；用户实机确认终端与 Chrome 已运行时
  被调到前台、无“已就绪”通知，“Open New Window”打开新窗口，打开应用后输入
  清空，Esc/失焦关闭仍保留输入。
- 注意：`install-dev` 后需结束旧 daemon（扩展会用新二进制重新拉起）。
- 阻塞：无。

### 2026-11-17（P4 launch 实现）

- 阶段：P4 launch 插件，状态从“待开始”更新为“进行中”。
- 完成：新增 `askoala-launch`：Desktop Entry 解析（本地化、转义、`\;` 列表）、
  可见性规则、按 desktop file ID 去重扫描、Icon Theme 解析与缓存、
  `nucleo-matcher` 模糊匹配（名称加权）、7 天半衰期 frecency 与 SQLite
  `launch_usage`、`notify` 监听加 500 ms 去抖和 5 分钟兜底重建、`gio launch`
  经 `systemd-run --scope` 启动。daemon 根命令改为真实 launch；fake 只保留演示
  命令。
- 验证：fmt、严格 clippy、79 个测试通过；release 查询 P95：1k 0.3 ms、10k 2.9 ms、
  50k 17.8 ms；集成测试覆盖 NoDisplay 不泄漏、新增/删除 entry 后自动更新。实机
  索引 80 项（73 个可见应用与独立脚本计数一致，加 7 个命令），构建 351 ms。
- 实机反馈修复：执行动作后清空输入，Esc/失焦关闭的输入 90 秒内恢复
  （`window.restore_query_seconds`，替代 `clear_query_on_hide`）；打开已运行应用
  改为与 Dash 一致的聚焦现有窗口，经扩展 v7 `app-launch-v1` 调用 Shell，消除
  `gio launch` 无激活令牌导致的“已就绪”通知，动作面板新增“Open New Window”。
- 阻塞：扩展 v7 需重新登录后实机复验（已于 2026-11-18 完成）。

### 2026-11-17（P3 插件协议、SDK 与运行时完成）

- 阶段：P3 插件协议、SDK 与运行时，状态从“待开始”更新为“已完成”。
- 完成：新增 `askoala-protocol`（视图模型从 core 移入、manifest v1 校验、
  JSON-RPC 消息、Content-Length framing、限制检查）、`askoala-plugin-runtime`
  （发现、按需启动常驻进程、只转发当前 query 的 render、invoke 超时、stderr 转
  日志、退避重启与熔断、capability broker 与 `storage`）、`askoala-plugin-sdk`
  和示例插件 `plugins/hello`；UI 的插件动作改为后台执行；`doctor` 列出插件；
  `install-dev` 安装示例插件。
- 验证：fmt、严格 clippy、65 个测试通过，其中 13 个用 mock 插件覆盖乱序响应、
  崩溃退避、熔断、无效 JSON、超大消息/视图、协议不兼容、初始化与 invoke 超时、
  权限允许与拒绝；锁屏状态下实机确认 daemon 发现并启动 hello，daemon 退出后
  插件随之退出。
- 实机：用户确认 hello 插件的列表与明细、流式结果、storage 计数跨窗口保留、
  未授权能力被拒绝（-32001）均符合预期。
- 阻塞：无。

### 2026-11-17（P2 UI 外壳与会话路由完成）

- 阶段：P2 UI 外壳与会话路由，状态从“待开始”更新为“已完成”。
- 完成：`askoala-core` 新增 `view`（List/Detail/Action/Status/ViewUpdate）、
  `provider`（进程内 `Provider`、`QueryContext` 取消、`ProviderSet`）、`router`
  （首 token alias 路由）和 `session`（选择、动作面板、Esc 分层、参数模式、过期
  结果丢弃）。新增 `askoala-fake-providers`：launch、10k 条列表、长文本明细、
  独立明细、流式、交替失败、必填参数。UI 改为虚拟滚动列表、明细分栏、动作面板、
  加载/空/错误/过期状态和固定 720×460 布局；输入框只在提交文本（非 IME 组字）时
  触发查询。
- 验证：fmt、严格 clippy、38 个测试通过；实机 7 种入口命令返回 0，gnome-shell 无错误。
- 实机反馈：列表行未铺满宽度（`uniform_list` 不拉伸子元素，改为外层占满）；
  键盘移动时整页跳动（改为仅在越界时滚动到对应边缘，与 Raycast/VS Code 一致）。
  修复后用户确认通过。
- 阻塞：无。

### 2026-11-15（窗口生命周期改为销毁/新建）

- 阶段：P1 已完成后的架构修正，P2 待开始。
- 背景：扩展 v4 崩溃后暂停开发，调研同类项目（`docs/research-wayland-launchers.md`）
  与 `spikes/remap-spike` 验证表明：主流启动器隐藏即销毁窗口，新窗口无需 token
  即获得焦点，隐藏期间不进 Dock；GPUI 只需去掉“最后一个窗口关闭即退出事件循环”。
- 完成：`vendor/gpui` 固定一行补丁；daemon 改为单一常驻模式，等待事件队列而非
  16 ms 轮询，失焦和 Esc 由 GPUI 侧处理；删除最小化、`RegisterWindow`、启动即
  隐藏和进程重启 fallback。扩展 v6（协议 2）只保留监管 daemon、创建时排除出窗口
  列表、居中和模糊；daemon 监听扩展上线并移交给受监管实例。
- 验证：fmt、严格 clippy、20 个测试、扩展检查通过；锁屏状态下命令链路与 60 次
  toggle 通过。2026-11-17 重新登录后 3.10 全部复验通过：220 次 toggle 无 gnome-shell
  错误且开销不累积，崩溃重启、扩展禁用/启用移交、空闲零 CPU 均正常。

### 2026-11-10（v4 导致 gnome-shell 崩溃，撤销 Dock 隐藏）

- 阶段：P1 已完成后的增强，P2 待开始。
- 问题：用户快速连按 toggle 快捷键后 gnome-shell CPU 飙高并 SIGABRT 崩溃，会话
  注销。abrt 与 journal 确认由扩展 v4 的 `_minimize` 引起：每次 hide 临时切换
  skip-taskbar，触发 Shell 概览 `Workspace._doAddWindow` 增删窗口克隆并泄漏；
  50 次 toggle 累积约 13 万条 JS 错误，最终 `g_binding_constructed: assertion
  failed (source != NULL)`。
- 完成：扩展 v5 移除 `hide_from_window_list` 与列表切换，恢复已验收的最小化隐藏；
  保留 daemon 监管与 blur。Dock 隐藏暂缓，限制和备选方案记录在 `docs/design.md`。
- 验证：扩展检查通过；需重新登录加载 v5 后复核。

### 2026-11-10（修复受监管窗口无法隐藏）

- 阶段：P1 已完成后的增强，P2 待开始。
- 问题：扩展 v3 重新登录后 `window.list=hidden` 生效，但窗口登录即显示且无法
  隐藏。gnome-shell 日志为 `cannot be minimized, but something tried anyways`：
  Mutter 48 对 skip-taskbar 窗口清除 `has_minimize_func` 并拒绝最小化。
- 完成：扩展 v4 最小化前临时恢复窗口列表项、完成后再隐藏，并按真实状态上报；
  daemon 在 hide 后窗口仍可见时拒绝请求，不再误报成功。
- 验证：fmt、严格 clippy、22 个测试、扩展检查通过；需重新登录加载 v4 后实机复核。

### 2026-11-10（扩展监管 daemon 与提前加入 blur）

- 阶段：P1 已完成后的增强，P2 待开始。
- 完成：扩展包版本 3 新增 `launcher-supervisor-v1`，通过 `Meta.WaylandClient`
  启动并监管 daemon，并对其窗口调用 `hide_from_window_list`，使 Askoala 不再出现
  在 Dock、Alt+Tab 和概览；D-Bus 名称改为受监管实例可替换其他实例；systemd unit
  去掉登录自启，仅服务 D-Bus 激活。从 P6 提前加入 `blur-v1` 与
  `appearance.mode` 配置；面板铺满窗口，模糊/半透明分别使用 0.55/0.88 alpha；
  `doctor` 报告外观模式、模糊状态和 daemon 是否受监管。
- 验证：fmt、严格 clippy、22 个测试、扩展检查通过；实机验证受监管实例接管名称后
  原实例退出、重复 daemon 退出码 10、无扩展 fallback 正常。
- 决策：纯 GPUI 在 GNOME 上只能半透明，无法真实模糊或隐藏窗口列表项，扩展保留。
- 阻塞：扩展 v3 需重新登录加载，之后验证 Dock 隐藏、模糊效果和监管重启。

### 2026-11-10（标识迁移到 askoala.lonestack.com）

- 阶段：P1 已完成后的命名调整，P2 待开始。
- 完成：反向域名标识由 `io.askoala` 改为用户拥有域名 `askoala.lonestack.com`
  对应的 `com.lonestack.askoala`：app ID `com.lonestack.askoala`，D-Bus
  `com.lonestack.askoala.App` 与 `com.lonestack.askoala.Platform.Gnome`，扩展 UUID
  `askoala@askoala.lonestack.com`；开发安装脚本自动移除旧 D-Bus 激活文件和旧扩展。
- 验证：fmt、严格 clippy、21 个测试和扩展检查通过；新名下 fallback 的 D-Bus
  激活、show、hide 后退出正常，旧名已不可激活。
- 决策：P0 spike 和历史日志保留原标识。
- 阻塞：新扩展 UUID 需重新登录加载，之后复核 GNOME backend 常驻链路。

### 2026-11-10（P1 验收通过，阶段完成）

- 阶段：P1 工程基础、单实例与平台桥接，从“进行中”更新为“已完成”。
- 完成：窗口焦点反馈排查确认 compositor 焦点正常，缺失的是可编辑元素；将 P0
  `TextInput` 移入 `askoala-ui` 作为查询输入框，show/toggle 后聚焦。
- 验证：`docs/p1-validation.md` 3.1–3.5 共 19 项全部通过；fmt、严格 clippy、
  21 个测试和扩展检查通过。
- 决策：查询输入框提前自 P2 引入；P2 范围其余部分不变。
- 阻塞：无；下一步进入 P2。

### 2026-11-10（P1 自动验收与两处修复）

- 阶段：P1 工程基础、单实例与平台桥接，状态保持“进行中”。
- 完成：修复 `doctor` 在中文 locale 下无法读取扩展版本/状态；修复扩展断连后
  CLI 等待旧实例退出时被 D-Bus activation 误导而超时。
- 验证：3.1 由用户确认；3.2、3.4、3.5 及 3.3 的 20 次 toggle 由命令验证通过，
  记录见 `docs/p1-validation.md` 3.7；fmt、严格 clippy 和 19 个测试通过。
- 阻塞：3.3 的焦点、无动画、失焦隐藏和双显示器位置需用户人工确认。

### 2026-11-09（P1 首轮实机反馈修复）

- 阶段：P1 工程基础、单实例与平台桥接，状态保持“进行中”。
- 完成：修复重新登录后服务 `inactive`（linger 下 `WantedBy=default.target` 不会
  随新会话启动，改为 `graphical-session.target`）；无窗口 fallback 在启动宽限期内
  探测扩展并升级为 resident；扩展在 GPUI 设置 app ID 后再执行启动隐藏，daemon
  对无请求的可见窗口兜底隐藏。
- 验证：fmt、严格 clippy、19 个测试和扩展检查通过；实机确认启动后 `minimized`、
  show/hide 同 PID、扩展晚于 daemon 上线时自动切换 resident 且 toggle 正常。
- 决策：P1 代码从主 checkout 合入 `lonisletend/dev` 分支继续开发；许可证统一为 MIT。
- 阻塞：新扩展需重新登录加载，按 `docs/p1-validation.md` 3.1–3.5 完成人工验收。

### 2026-08-05（P1 实现完成，等待人工验收）

- 阶段：P1 工程基础、单实例与平台桥接，状态保持“进行中”。
- 完成：建立四个正式 crate、XDG/SQLite/config/tracing、CLI 和 `io.askoala.App`；
  实现有界串行请求 broker、D-Bus/systemd 激活、GNOME 常驻与进程重启 fallback；
  提炼包版本 1/协议版本 1 的正式 GNOME 扩展；实现 owner 监听、协议/capability
  协商、断连重启、登录竞态二次探测、`doctor`、开发安装脚本和 Fedora 42 CI。
- 验证：workspace fmt、严格 clippy、build、19 个 Rust 测试、GJS/脚本/扩展打包
  全部通过；fallback 同 PID show/toggle/退出/再激活通过；systemd/D-Bus activation
  通过；16 个并发冷启动请求全部成功且只有一个主进程和 D-Bus owner。
- 决策：P1 最小 GPUI 仅用于验证请求与 backend，真实 input/result 留在 P2；扩展
  首次安装的新 UUID 受 Shell 会话缓存限制，按既定设计要求重新登录后验收。
- 阻塞：无开发阻塞；正式 GNOME backend 的登录无闪现、无动画隐藏、焦点、断连
  fallback 和双显示器行为等待用户按 `docs/p1-validation.md` 统一实机反馈。

### 2026-08-05（P1 启动）

- 阶段：P1 工程基础、单实例与平台桥接，状态从“待开始”更新为“进行中”。
- 完成：冻结应用和平台 D-Bus 标识、双窗口 lifecycle、扩展基础 capability 与
  P1/P6 边界，开始 workspace 和正式平台实现。
- 验证：分模块持续执行 format、严格 clippy 和 unit test。
- 决策：GNOME backend 保持单 GPUI 窗口常驻；fallback 首次请求前不创建窗口，
  hide 时退出并由下次 D-Bus/systemd 调用重新激活。
- 阻塞：无。

### 2026-08-05（根据 P0 结论调整后续计划）

- 阶段：P0 已完成，P1 保持“待开始”。
- 完成：将正式 GNOME 窗口桥接从 P6 前移至 P1；P2 增加常驻最小化状态机和
  无扩展退出/重新激活 fallback；P6 收敛为 clipboard、paste 和 blur 增强。
- 决策：主程序 D-Bus 与平台扩展 D-Bus 分离；扩展包版本、协议版本和 capability
  独立管理；基础断连检测在 P1 完成，恢复和升级测试分别纳入 P7/P8。
- 影响：P1 调整为 1.5-2 周，P6 调整为 1.5-2 周，总工期仍保持 10-14 周。

### 2026-08-05（GNOME 窗口改为无动画隐藏）

- 阶段：P0 完成后的桌面交互修正，不改变阶段结论。
- 完成：扩展 v3 在最小化和恢复前调用 `Main.wm.skipNextEffect`，统一覆盖失焦、
  显式 hide/toggle、自动粘贴及恢复显示。
- 验证：重新登录后扩展 v3 为 `ACTIVE`、协议 `Ping` 返回 2；人工确认失焦后立即
  隐藏，不再出现缩向 Dock 的动画，GPUI 进程保持存活。
- 决策：仍使用可靠的最小化/取消最小化生命周期，不引入托盘或窗口 actor 隐藏。

### 2026-08-05（P0 失焦策略通过，阶段完成）

- 阶段：P0 高风险技术验证，从“进行中”更新为“已完成”。
- 完成：重新登录加载扩展 v2，人工验证默认失焦自动最小化；调用关闭和恢复
  自动隐藏的配置接口，最终恢复默认开启。
- 验证：扩展为 `ACTIVE`、版本 2，`Ping` 返回 2，两次配置调用均返回 true；失焦
  自动隐藏符合预期，GPUI 进程保持存活。
- 决策：常驻生命周期固定为最小化/取消最小化，不关闭并重复创建唯一 GPUI 窗口。
- 遗留：无 P0 阻塞项；下一步进入 P1。

### 2026-08-05（P0 失焦自动隐藏实现）

- 阶段：P0 高风险技术验证，保持“进行中”。
- 完成：扩展 v2 监听 GNOME `notify::focus-window`，默认在 Askoala 失焦后最小化；
  新增 D-Bus `SetHideOnFocusLoss` 和 CLI `--auto-hide`/`--no-auto-hide`。
- 验证：脚本语法检查和扩展打包通过，安装目录源码与工作区一致；当前 Shell 的
  D-Bus introspection 仍为 v1，确认会话级 ES module 缓存尚未刷新。
- 决策：常驻窗口使用最小化/取消最小化；不关闭唯一 GPUI 窗口，因为这会终止
  Linux event loop，关闭/重复创建不作为合法常驻生命周期。
- 阻塞：需用户重新登录以加载扩展 v2，再完成人工焦点行为和重复调用验收。

### 2026-08-05（P0 后台剪贴板信号通过）

- 阶段：P0 高风险技术验证，保持“进行中”。
- 完成：使用 `gdbus monitor` 监听扩展，并从 Zed、Chrome 和 Ptyxis 复制文本。
- 验证：三类外部应用均触发 `ClipboardChanged`；多行换行和普通文本内容正确，
  source app 分别为 `dev.zed.Zed`、`google-chrome` 和 `org.gnome.Ptyxis`。
- 决策：GNOME 扩展后台 clipboard feed 通过，可作为 `clip-stack` 历史输入源。
- 阻塞：仅剩默认失焦自动隐藏和窗口关闭/重复创建生命周期需要验证。

### 2026-08-05（P0 无扩展 fallback 通过）

- 阶段：P0 高风险技术验证，保持“进行中”。
- 完成：禁用 GNOME 扩展后验证 GPUI 兼容模式，再重新启用扩展。
- 验证：半透明 UI 和 copy-only 剪贴板保持可用；blur、确定性 toggle 和自动粘贴
  可检测地降级，主程序不崩溃。
- 决策：无扩展 fallback 路径通过，GNOME 扩展继续作为可选增强后端。
- 阻塞：失焦自动隐藏、窗口重复创建和后台 `ClipboardChanged` 信号仍待验证。

### 2026-08-05（P0 输入框键盘导航通过）

- 阶段：P0 高风险技术验证，保持“进行中”。
- 完成：人工验证输入框光标移动、选区、Home/End、全选、Delete 和 grapheme 边界。
- 验证：上述键盘编辑行为均正常。
- 决策：输入框键盘导航路径通过；当前失焦保持显示符合原型实现，最终产品默认
  采用失焦自动隐藏，并保留设置项关闭该行为。
- 阻塞：失焦自动隐藏、窗口重复创建、后台 clipboard 信号和无扩展 fallback
  仍待验证。

### 2026-08-05（P0 稳定性观察通过）

- 阶段：P0 高风险技术验证，保持“进行中”。
- 完成：检查当前 GPUI 进程、扩展状态、扩展错误列表及 user/kernel journal。
- 验证：进程连续运行 15 分钟，CPU 1.8%、RSS 128540 KiB、14 线程、66 FD；扩展
  `ACTIVE`、错误列表为空，未发现 panic、segfault、OOM、GPU hang、device-lost
  或持续渲染错误。
- 决策：用户认为 P0 观察时长足够并人工接受该项；不虚报为 30 分钟，更长时间
  稳定性测试移入 P7 的既定 24 小时验收。
- 阻塞：失焦策略、窗口重复创建、输入框键盘导航、后台 clipboard 信号和无扩展
  fallback 仍待验证。

### 2026-08-05（P0 连续 toggle 通过）

- 阶段：P0 高风险技术验证，保持“进行中”。
- 完成：先强制隐藏窗口，再以 2 秒间隔循环调用 20 次 `--toggle`，最后恢复显示。
- 验证：20 次调用均返回 true，奇数次显示、偶数次隐藏严格交替；最终窗口恢复后
  输入框直接获得焦点。测试后 GPUI 进程存活、扩展状态 `ACTIVE`、journal 无相关
  错误。
- 决策：GNOME 扩展控制的常驻 toggle 路径通过 P0 压力验证。
- 阻塞：失焦策略、窗口重复创建、输入框键盘导航、后台 clipboard 信号、无扩展
  fallback 和 30 分钟稳定性仍待验证。

### 2026-08-05（P0 桌面交互验证通过）

- 阶段：P0 高风险技术验证，保持“进行中”。
- 完成：人工验证中文 IME、外部应用剪贴板互操作、双显示器当前屏选择和 125%
  混合 DPI。
- 验证：preedit、候选框、提交、退格和中英文混输正常；Ctrl+C/V/X 可与外部
  应用互相复制；HDMI-1/eDP-1 唤醒居中正确；100%/125% 下尺寸、渲染和候选框
  位置正常。
- 决策：输入法、基础剪贴板和多显示器/DPI 路径通过 P0 验证。
- 阻塞：连续 toggle/失焦、窗口重复创建、输入框键盘导航、后台 clipboard 信号、
  无扩展 fallback 和 30 分钟稳定性仍待验证。

### 2026-08-05（P0 自动粘贴通过）

- 阶段：P0 高风险技术验证，保持“进行中”。
- 完成：以文本编辑器为原焦点窗口执行延迟 show/paste 完整链路。
- 验证：扩展成功写入 `P0 paste probe`，隐藏 Askoala、恢复编辑器焦点并自动插入
  文本，证明 clipboard 写入和虚拟键盘 Shift+Insert 注入成功。
- 决策：GNOME 扩展自动粘贴路径通过；失败时保留 clipboard 的 fallback 设计不变。
- 阻塞：后台 owner-change 监听、外部应用复制互操作、中文 IME、混合 DPI、连续
  toggle 和稳定性仍待验证。

### 2026-08-05（P0 基本剪贴板读写通过）

- 阶段：P0 高风险技术验证，保持“进行中”。
- 完成：在 GPUI 窗口聚焦并产生有效按键 serial 后执行 clipboard probe。
- 验证：硬件渲染正常，枚举两块显示器，最终输出
  `ASKOALA_P0_CLIPBOARD_PROBE=ok`，证明 Wayland selection 写入和回读成功。
- 决策：GPUI 基本剪贴板读写路径通过；后台历史仍由 GNOME 扩展提供。
- 阻塞：外部应用互操作、扩展自动粘贴、中文 IME、混合 DPI、连续 toggle 和
  稳定性仍待验证。

### 2026-08-05（P0 blur A/B 通过）

- 阶段：P0 高风险技术验证，保持“进行中”。
- 完成：使用 0.58 alpha 半透明面板完成 `--blur`/`--no-blur` 实机 A/B。
- 验证：两个 D-Bus 调用均返回 true；截图确认 no-blur 时背景文字清晰，blur 时
  整个主体内的背景文字和界面边界被模糊，前景 GPUI 内容保持清晰。
- 决策：GNOME 48 `Shell.BlurEffect` 背景模糊路径通过 P0 验证，保留半透明
  fallback；主体 alpha 0.58 作为后续视觉设计的验证基线，不作为最终主题常量。
- 阻塞：中文 IME、自动粘贴、混合 DPI、连续 toggle 和稳定性仍待验证。

### 2026-08-04（P0 扩展首次实机验证）

- 阶段：P0 高风险技术验证，保持“进行中”。
- 完成：重新登录后启用 GNOME 扩展，实机调用基础 toggle 和 blur；将 GPUI 面板
  alpha 从 0.86 降至 0.58，并增加 `RemoveBlur` 和扩展禁用时的 effect 清理。
- 验证：扩展状态 `ACTIVE`，`Ping` 返回版本 1，`ShowWindow` 和 `ApplyBlur` 均返回
  true；用户确认基础 `--toggle` 可正常调用。
- 决策：首次 blur 只在边缘明显是高不透明填充遮蔽效果，并非 D-Bus 调用失败；
  后续使用半透明主体和 blur/no-blur A/B 验收整体区域。
- 阻塞：GNOME Shell 缓存已加载 ES module，新增 `RemoveBlur` 方法需下一次 Shell
  会话加载；中文 IME、自动粘贴、混合 DPI、连续 toggle 和稳定性仍待验证。

### 2026-08-04（P0 spike 实现）

- 阶段：P0 高风险技术验证，保持“进行中”。
- 完成：创建 Rust 1.92/GPUI 0.2.2 Wayland workspace、IME 输入框、透明窗口、
  延迟多显示器/剪贴板/渲染诊断，以及 GNOME 48 Shell 扩展和 D-Bus 控制脚本。
- 验证：`cargo fmt`、clippy、test 通过；Intel Mesa 与 llvmpipe 均成功渲染；
  Wayland 协议确认 alpha surface、xdg_toplevel、text-input-v3、两块显示器和
  xdg-activation；扩展可由 `gnome-extensions pack` 打包。
- 决策：GPUI 有条件 GO；目标 GNOME 平台使用 Shell 扩展完成确定性 toggle、
  blur、clipboard history feed 和 paste；首版不维护 GPUI fork。
- 阻塞：当前 GNOME Wayland 会话不热发现新安装扩展，需要注销并重新登录；
  中文 IME、焦点剪贴板、混合 DPI、自动粘贴及 30 分钟稳定性仍待人工实机验证。

### 2026-08-04（P0 启动）

- 阶段：P0 高风险技术验证，状态从“待开始”更新为“进行中”。
- 完成：开始 Fedora 42、GNOME Wayland、GPUI 和系统依赖盘点。
- 验证：待补充。
- 决策：先验证构建、透明窗口和激活链路，再扩展到 Shell blur 与 clipboard。
- 阻塞：无。

### 2026-08-04

- 阶段：规划。
- 完成：保存可行性与总体架构设计；建立 P0-P8 开发计划和阶段门槛。
- 验证：确认当前工作目录尚无项目代码，后续从 P0 最小工程开始。
- 遗留：GPUI revision、透明窗口、xdg-activation、GNOME blur 和 clipboard
  实现路径需要通过 Fedora 42 实机 spike 决策。

## 15. 阶段更新模板

开始或结束阶段时，在进度日志顶部增加：

```markdown
### YYYY-MM-DD

- 阶段：P<n> <名称>，状态从“待开始”更新为“进行中”。
- 完成：<具体交付物或任务>。
- 验证：<命令、测试结果、实机结果或性能数据>。
- 决策：<设计变化及原因；没有则写“无”>。
- 阻塞：<阻塞和下一步；没有则写“无”>。
```
