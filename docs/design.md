# Askoala 设计与可行性报告

文档状态：已评审基线  
最后更新：2026-11-15  
目标平台：Fedora 42、GNOME、Wayland  
主要技术栈：Rust、GPUI

## 1. 目标

Askoala 是面向 Linux GNOME Wayland 桌面的常驻启动器，交互形式接近
Raycast。主程序只负责窗口、输入、展示、插件生命周期和受控的系统能力；
搜索、应用启动、剪贴板历史和插件管理等用户功能均通过插件提供。

核心目标：

- 使用全局快捷键低延迟唤醒输入窗口。
- 提供简洁、半透明、可选真实背景模糊的 GPUI 界面。
- 支持输入框以及列表、明细、面板、加载、错误和刷新状态。
- 建立版本化、可取消、可流式更新的插件交互协议。
- 支持用 Rust SDK 开发并安装第三方插件。
- 内置 `launch`、`clip-stack` 和 `plugin` 三个插件。
- 以 Fedora 42 的 GNOME Wayland 会话作为首要验收环境。

## 2. 可行性结论

整体可行，但完整功能不能由一个普通 Wayland 客户端独立实现。

| 能力 | 结论 | 关键约束 |
| --- | --- | --- |
| GPUI 输入、列表、明细和面板 | 已验证可行 | GPUI API 变化较快，需要固定 revision |
| 半透明窗口 | 已验证可行 | GPUI alpha surface 在 Fedora 42 正常合成 |
| 窗口后方真实模糊 | 已验证有条件可行 | GNOME 没有标准协议，由 Shell 扩展实现 |
| `askoala --toggle` 唤醒 | 已验证可行 | 常驻进程，隐藏时销毁窗口、显示时新建；GPUI 需一行补丁 |
| XDG 应用发现和启动 | 可行 | 应遵循 Desktop Entry 规范并通过 GIO 启动 |
| Rust 第三方插件 | 可行 | 应使用独立进程协议，不加载 Rust 动态库 |
| 后台剪贴板历史 | 已验证有条件可行 | GNOME 扩展监听 selection，缺失时仅 copy-only |
| 自动粘贴回原窗口 | 已验证有条件可行 | GNOME 扩展恢复焦点并注入，失败时保留 clipboard |

结论是采用双层实现：

1. 主程序、插件和 SDK 使用 Rust；界面使用 GPUI（`vendor/gpui` 带一行补丁）。
2. GNOME Shell 扩展是可选增强：把窗口排除出 Dock 和 Alt+Tab、居中、真实模糊，
   以及后续的剪贴板监听和粘贴注入。窗口的显示、隐藏和焦点不经过扩展。

没有扩展时：窗口仍然常驻唤醒，显示期间出现在 Dock 中，位置由 Mutter 决定，
背景为半透明纯色；剪贴板插件只读取当前可用内容，选择历史后只写入剪贴板。

## 3. 设计原则

- **常驻优先**：主进程登录后常驻；隐藏即销毁窗口，显示时新建，与 GTK4/Qt
  启动器在 GNOME Wayland 上的做法一致（`docs/research-wayland-launchers.md`）。
- **插件隔离**：内置与第三方功能都走同一套协议，插件崩溃不带崩主程序。
- **宿主渲染**：插件返回声明式数据，不能注入 GPUI 组件或任意宿主代码。
- **能力代理**：应用启动、剪贴板、存储、通知等敏感操作由宿主授权并执行。
- **渐进增强**：无 Shell 扩展时核心启动器仍然可用。
- **规范优先**：使用 D-Bus、XDG、Desktop Entry、GIO 和 systemd user service。
- **先验证高风险点**：GPUI 窗口、Wayland 激活、模糊和剪贴板必须先做 spike。

## 4. 系统架构

```text
GNOME custom shortcut
  -> askoala --toggle [--plugin ID] [--query TEXT]
  -> D-Bus: com.lonestack.askoala.App
  -> resident daemon / GPUI window
       |-- session and input router
       |-- declarative view renderer
       |-- plugin supervisor
       |     |-- launch plugin process
       |     |-- clip-stack plugin process
       |     `-- plugin-manager process
       |-- host capability broker
       |-- SQLite / cache / settings
       `-- Linux platform adapter
             |-- XDG / GIO / xdg-activation
             `-- optional GNOME Shell extension
```

### 4.1 主进程

主进程负责：

- 获取唯一 D-Bus well-known name，保证单实例。
- 管理 GPUI 主线程、窗口状态、输入状态和焦点。
- 解析插件命令并维护当前插件 session。
- 启动、监控、停止和重启插件进程。
- 校验插件输出并将声明式视图映射为统一 UI。
- 实施权限、超时、消息大小、并发和资源限制。
- 持有配置、公共状态、使用频率以及数据库迁移。
- 通过平台适配层调用桌面能力。

### 4.2 CLI 与单实例

建议命令面：

```text
askoala daemon
askoala --toggle
askoala --show [--plugin ID] [--query TEXT]
askoala --hide
askoala plugin list|install|remove|enable|disable
askoala shortcut command [--plugin ID]
askoala doctor
```

`askoala --toggle` 只作为短生命周期 D-Bus 客户端。服务未运行时由 D-Bus
或 systemd user service 激活。主程序拥有 `com.lonestack.askoala.App`；正式 GNOME 扩展使用
独立的 `com.lonestack.askoala.Platform.Gnome`，避免应用单实例接口和平台特权接口耦合。
扩展包版本、D-Bus 协议版本和 capability 集合分别管理。

所有窗口命令和平台事件进入同一个有界队列，由 GPUI 主线程按到达顺序处理；
主线程等待队列而非轮询，空闲时不唤醒。

扩展具备 `launcher-supervisor-v1` 时由扩展通过 `Meta.WaylandClient` 启动并监管
daemon（环境变量 `ASKOALA_SUPERVISOR=gnome-shell`），崩溃后 1 秒重启，60 秒内最多
5 次。只有这样启动的 daemon，其窗口才能被排除出 Dock 和 Alt+Tab。没有扩展时
daemon 由 D-Bus/systemd 在首次调用时激活，之后同样常驻。systemd unit 不随登录
自启：

- 受监管 daemon 以 `ReplaceExisting` 获取 `com.lonestack.askoala.App`；其他 daemon
  以 `AllowReplacement` 获取，收到 `NameLost` 后退出。
- 未受监管的 daemon 在启动时以及扩展取得总线名时调用 `EnsureLauncher`，随后
  10 秒内对请求回复 `restart-required`；CLI 等待原回复者释放名称后重发，由受监管
  daemon 处理。10 秒内未被接管则继续以未受监管方式运行。
- 扩展禁用（含锁屏）时结束受监管 daemon；重新启用时再次启动。

GNOME 自定义快捷键可绑定：

```bash
askoala --toggle
askoala --toggle --plugin clip-stack
askoala --toggle --plugin plugin
```

### 4.3 窗口模型

使用无边框普通 `xdg_toplevel`。不以 `wlr-layer-shell` 为基础，因为 GNOME
不原生支持该协议。daemon 最多持有一个窗口：

| 请求 | 无窗口 | 有窗口 |
| --- | --- | --- |
| show / invoke | 新建窗口并聚焦输入框 | 应用请求并重新聚焦 |
| toggle | 新建窗口 | 销毁窗口 |
| hide | 无操作 | 销毁窗口 |

Esc 和失焦（`window.hide_on_focus_loss`，默认开启）同样销毁窗口。执行动作
（启动应用、复制等）后输入清空；Esc、失焦或 hide 关闭时 daemon 保存输入，若
`window.restore_query_seconds`（默认 90，0 表示总是清空）内再次显示则恢复，便于
误关后继续。

选择这一模型的依据：

- 销毁窗口后 Mutter 不再有对应 `MetaWindow`，隐藏期间不出现在 Dock、Alt+Tab 和
  概览。
- 新建窗口在 Mutter 默认 `smart` 焦点模式下直接获得焦点，不需要 xdg-activation
  token；GNOME 48 的自定义快捷键本来也不传 token。
- 不使用最小化：GPUI 无法恢复已最小化窗口的焦点，Mutter 也禁止最小化
  skip-taskbar 窗口。在扩展 v4 中每次最小化前后切换 skip-taskbar 导致 gnome-shell
  泄漏概览克隆并 abort。

GPUI 0.2.2 在 Linux 上关闭最后一个窗口时停止事件循环。`vendor/gpui` 去掉了这一
行为，`App::quit` 仍然退出；补丁记录在 `vendor/gpui-askoala.patch`。实测见
`spikes/remap-spike/README.md`：显示到首帧 p50 约 50–70 ms，到获得焦点约
75–100 ms，300 次 toggle 后 gnome-shell 无错误、开销不累积。

## 5. UI 设计

### 5.1 布局

- 窗口固定 720×460 px。Wayland 客户端改变尺寸会触发重新 configure，导致跳动，
  因此不随结果数量调整高度。
- 顶部固定输入区域；下方为结果区域，避免输入时布局跳动。
- 列表模式用于高频搜索；明细模式采用列表和预览分栏；面板模式用于管理、
  表单、状态和操作。
- 宿主统一管理选中态、滚动、键盘导航、loading、empty 和 error。
- 图标、行高、按钮和面板使用稳定尺寸，动态内容不能改变主要交互位置。

### 5.2 玻璃效果

三档外观能力：

- `auto`：检测 Shell 扩展，存在时启用真实模糊，否则使用半透明 fallback。
- `blur`：要求 GNOME 扩展支持，不满足时报告诊断错误。
- `translucent`：仅 GPUI alpha 合成，不承诺背景模糊。

不能通过屏幕截图模拟实时模糊，因为 ScreenCast Portal 会引入授权、延迟和
隐私问题。Shell 扩展实现依赖 GNOME/Mutter API，需要按 GNOME 主版本维护。

纯 GPUI 无法在 GNOME 上实现背景模糊：GPUI 的 `Blurred` 依赖 KDE
`org_kde_kwin_blur_manager`，GNOME 48 不提供该协议，也不提供标准背景效果协议；
GNOME 48 原生 `Shell.BlurEffect` 无法直接做圆角裁切。因此界面不做背景模糊和半透明，
使用 GPUI 透明表面绘制不透明圆角面板加多层阴影（四周留出透明阴影边距），保证在
其他窗口上方有清晰层次感；扩展的 `window-style-v1` 仅负责将窗口居中到当前显示器。

### 5.3 键盘交互

- 上下键移动选择，PageUp/PageDown 翻页，Enter 执行主动作。
- Ctrl+K 打开当前项的动作面板，面板内上下选择、Enter 执行。
- Tab 进入选中项指向的命令。
- Escape 依次关闭动作面板、返回列表、退出命令回到 launch，最后隐藏窗口。
- 已进入命令且输入为空时，Backspace 退出命令回到 launch 根搜索。
- 内置 `shortcuts` 命令（别名 `keys`，或 Ctrl+/ 直接进入）列出全部按键，可按名称或
  按键筛选；列表与实际绑定由同一张 `keymap!` 表生成，不会不一致。没有动作时页脚
  提示 Ctrl+/。全局呼出键由 GNOME 设置绑定 `askoala --toggle`，也列在其中。
- Ctrl+R 请求当前插件刷新。
- 输入框编辑：GTK 与 readline 常用键。Ctrl+U 删到行首，Ctrl+Shift+Delete 删到
  行尾，Ctrl+W/Ctrl+Backspace/Alt+Backspace 删前一个词，Ctrl+Delete/Alt+D 删后一
  个词，Ctrl+←/→ 与 Alt+B/F 按词移动（加 Shift 选择），Ctrl+B/F 按字符移动，
  Ctrl+E/End 到行尾，Home 到行首（Shift+Home/End 选择），Ctrl+H/Ctrl+D 删字符，
  Shift+Insert 粘贴。词按 Unicode 分词，汉字逐字成词。Ctrl+A 仍是全选、Ctrl+K
  仍是动作面板、Ctrl+N/P 仍是列表上下，因此不提供 Emacs 的同名行为。
- 动作可返回“清空参数”：保留当前命令、清空其参数并重新查询（如从路径安装插件
  后回到插件列表）。
- 插件切换后输入参数是否保留由路由规则和插件 manifest 共同决定。

### 5.4 主题

界面只引用主题里的语义名，不直接写颜色：背景与浮层、三级文字与占位符、强调色及其
上的文字、危险/成功/警告、边框、分隔线、选中与悬停、光标、文字选区、按键小方块、
命令标签、输入框底色；尺寸有窗口圆角、行圆角、基础字号（整个界面随之缩放）、
字体、光标宽度、模糊时与半透明时的面板不透明度、图标色块亮度。

- 内置 Light 与 Dark，风格参考 Raycast：中性灰，选中行只略亮于背景，标题与副标题
  同行，页脚按键用小方块，1.5 px 闪烁光标，12 px 窗口圆角、8 px 行圆角。
  面板采用不透明圆角背景搭配多层阴影，不启用合成器模糊或半透明。
- `[appearance] theme = "system" | "light" | "dark" | <名字>`，默认 `system`，跟随
  GNOME 外观（`org.gnome.desktop.interface color-scheme`，`gsettings monitor`
  监听，已打开窗口立即重绘）。GNOME 高对比度在任何主题上叠加：不透明、强轮廓。
- 自定义主题：`$XDG_CONFIG_HOME/askoala/themes/<名字>.toml`，`extends` 指定
  `dark` 或 `light`，`[colors]` 用 `#rrggbb`/`#rrggbbaa`，`[metrics]` 有范围检查；
  未知键、错误颜色或越界数值使整个文件无效，回退到其 `extends`（或系统选择），并在
  页脚、Themes 命令和 doctor 中提示。每次呼出重新读取，改文件即生效。
- 内置 `themes` 命令（别名 `theme`）：列出 System、Dark、Light 与自定义主题及
  主要颜色；回车应用并写回 `config.toml`（只改 `theme` 一行，保留其余内容），窗口
  保持打开以便对比；“Create Custom Theme from This”写出带全部设置注释的模板。
- 插件视图是声明式的，自动跟随主题。

## 6. 插件系统

### 6.1 为什么不用动态库

Rust 没有稳定 ABI。直接加载 `.so` 会绑定编译器和依赖版本，插件还可在宿主
地址空间内崩溃或产生未定义行为。因此所有插件均为独立可执行程序，通过
stdio 上的版本化协议通信。内置插件可以预启动并保持常驻，以满足性能要求。

### 6.2 插件包

```text
<plugin-id>/
  plugin.toml
  bin/<executable>
  assets/
  LICENSE
```

示例 manifest：

```toml
manifest_version = 1
id = "hello"
name = "Hello"
description = "Example plugin"
version = "0.1.0"
protocol = 1
entrypoint = "bin/askoala-hello"
icon = "H"                 # 命令的默认图标
capabilities = ["storage"]

[[commands]]               # 1–16 个；宿主注册为 <插件 id>.<命令 id>
id = "greet"
name = "Hello"
aliases = ["hi"]
argument_mode = "optional" # none | optional | required

[[commands]]
id = "counter"
name = "Greeting Counter"
aliases = ["hic"]
argument_mode = "none"
icon = "#"                 # 覆盖插件图标
```

一个插件可声明多个命令（2026-11-25 起，不兼容旧的顶层 `aliases`/`argument_mode`）。
每个命令在根搜索中单独出现、可单独绑定快捷键（`--plugin hello.counter`），
`query`/`invoke`/`submit` 带 `command` 字段；同一插件的命令共用一个进程、设置、
存储与授权。

校验规则：`id` 与命令 `id` 为小写字母、数字和 `-`，命令 id 在插件内唯一，别名在
插件内不重复，插件 `id` 不能与内置命令重名；`entrypoint` 必须
是插件目录内的相对路径且可执行；`protocol` 必须在宿主支持范围内；未知能力名
视为错误。

搜索顺序（先找到的 `id` 生效）：`ASKOALA_PLUGIN_PATH`（冒号分隔，开发用）、
`$XDG_DATA_HOME/askoala/plugins/<id>/`、`$XDG_DATA_DIRS/*/askoala/plugins/<id>/`。
以 `.` 开头的目录不参与发现。

安装布局（P5）：Askoala 只安装到 `$XDG_DATA_HOME/askoala/plugins`。安装包是插件
目录或其 `.tar.gz`（可带一层顶级目录），先解到同目录的 `.staging-*`，校验后移入
`.store/<id>-<version>-<n>`，`<id>` 是指向它的符号链接，用一次 `rename` 替换，
并发发现只会看到旧版或新版；旧版本随后删除，中断留下的残留在下次启动时清理。
包内只允许普通文件和目录，最多 10 000 个文件、256 MiB；拒绝绝对路径、`..`、
符号/硬链接和设备文件；文件权限归一为 0644/0755（去掉 setuid）。

### 6.3 通信协议

协议 v1 是 stdio 上带 `Content-Length` framing 的 JSON-RPC 2.0；stdout 只承载
协议，stderr 由宿主按行转为日志。每个插件一个常驻进程，首次查询时启动；宿主
退出时管道关闭，插件读到 EOF 后退出。

| 方向 | 消息 | 类型 | 说明 |
| --- | --- | --- | --- |
| 宿主 → 插件 | `initialize` | 请求 | 协议版本、宿主版本、已授权能力；5 秒内应答 |
| 宿主 → 插件 | `query` | 通知 | `query_id`、`text`；新查询隐含取消旧查询 |
| 宿主 → 插件 | `cancel` | 通知 | 显式取消 `query_id` |
| 宿主 → 插件 | `invoke` | 请求 | `item_id`、`action_id` → `close`/`keep_open`/`refresh`；5 秒超时 |
| 宿主 → 插件 | `submit` | 请求 | `form_id`、`values` → `outcome` 与按字段 id 的 `errors`；5 秒超时 |
| 宿主 → 插件 | `shutdown` | 请求 | 正常退出 |
| 插件 → 宿主 | `render` | 通知 | `query_id`、完整 `view`（可空）、`status`；可多次，最后一次非 loading |
| 插件 → 宿主 | `host/call` | 请求 | `capability`、`method`、`params` |

宿主只接受当前 `query_id` 的 `render`。限制：单条消息 4 MiB，列表 20 000 项，
单个文本字段 16 KiB，每项 16 个 action；超限的 framing 视为协议错误并结束插件，
超限的视图显示为错误。插件异常退出后当前查询显示错误，下次查询按 1、2、4…秒
退避重启；60 秒内崩溃 5 次则熔断 60 秒。

host call 只允许 manifest 声明过的能力，否则返回错误码 `-32001`。首版能力：

- `storage`：`get`/`set`/`delete`，插件私有 JSON 键值，存于
  `$XDG_DATA_HOME/askoala/plugin-data/<id>/storage.json`，总量 1 MiB。

### 6.4 声明式视图

首版支持：

- `ListView`：item ID、图标、标题、副标题、匹配片段、状态和 actions。
- `DetailView`：标题、元数据、纯文本或受限 Markdown、预览和 actions。
- `PanelView`：P5 插件管理器用列表加明细栏已能满足，暂不引入。
- 表单（`Form`）：由动作 `kind = form` 携带，宿主渲染并管理焦点，提交时调用
  `submit`。内置命令与外部插件共用同一套定义和渲染。
  - 字段：`text`（单行，可带 `value`/`placeholder`）、`checkbox`、`select`
    （`options` 为 `value`/`title`）；每个字段有 `label`、`required`、`info`。
  - 表单：`id`（回传给 `submit`，可编码编辑对象，如 `edit:<id>`）、`title`、
    `description`、`submit_title`、`destructive`（红色提交按钮）。没有字段的
    表单即确认对话框。
  - 提交结果：`errors` 非空时表单保持打开，错误显示在对应字段下，键 `""` 显示在
    表单顶部；否则表单关闭并执行 `outcome`。宿主先检查必填项。
  - 布局：标签右对齐在左（140 px），控件在右，帮助与错误在控件下；聚焦控件用强调
    色边框，出错用危险色；右下角提交按钮。标题栏显示表单标题，页脚显示提交、Tab、
    Esc 提示。
  - 键：Tab/Shift+Tab 切换字段，Enter 或 Ctrl+Enter 提交，Esc 返回列表；复选框
    Space 切换，选择框 ←/→ 切换；都列在 `shortcuts` 中。
  - 限制：每个表单 32 个字段，每个选择框 256 个选项，文本字段同样 16 KiB。
- `RenderState`：loading、ready、empty、error、stale。
- `RefreshPolicy`：manual、interval、source-change。

内置插件实现进程内 `Provider` 接口：宿主在后台线程调用 `query`，插件通过
回调推送一次或多次 `ViewUpdate`（流式），每次带 `query_id`；宿主只接受当前
`query_id` 的结果，新查询开始时旧查询被视为取消。P3 的外部插件进程适配到同一
接口。

宿主负责样式、可访问性、焦点、滚动和键盘操作。插件输出需要设置节点数、
文本长度、图片大小和消息总大小上限。

### 6.5 Rust SDK

SDK 提供：

- `Plugin` trait 和默认异步 runtime。
- 所有协议类型、manifest 类型和能力封装。
- stdio framing、取消、日志和错误转换。
- mock host、协议一致性测试和插件模板。
- 与宿主版本兼容性检查。

### 6.6 插件设置

插件在 `plugin.toml` 用 `[[settings]]` 声明设置项，宿主渲染、校验和保存，插件不写
设置界面。字段：`id`（小写、数字、下划线）、`title`、`description`、`required`、
`type` 及其参数：`text`（`default`、`placeholder`）、`secret`（`placeholder`）、
`number`（`default`、`min`、`max`）、`checkbox`（`default`）、`select`
（`options` 为 `value`/`title`，`default`）。每个插件最多 32 项，安装时校验。

- 入口：插件视图里每个条目的动作面板末尾由宿主追加“Plugin Settings…”（不超过
  16 个动作时）；`plugin` 管理命令中每个插件也有该入口。全局设置页不显示插件设置。
- 必填项缺值时宿主不查询插件，而是显示“Set up <插件>”和设置表单。
- 存储：普通值在 `$XDG_CONFIG_HOME/askoala/plugins/<id>.toml`（可手工编辑，类型
  不符时用默认值）；`secret` 存入系统钥匙串（Secret Service：GNOME Keyring、
  KeePassXC、KWallet），每项一个条目，属性 `application=askoala`、
  `askoala-plugin`、`askoala-setting`，标签 `Askoala: <插件> <设置项>`。图形化查看需
  另装“密码和密钥”（`seahorse`，Fedora 默认未装），或用
  `secret-tool search --all application askoala`。没有可用钥匙串时拒绝保存，除非开启
  `[plugins] allow_plaintext_secrets`（存入 0600 文件，需确认，doctor 标出）。
  密码字段输入时显示圆点、不可复制；表单从不带回已存的值，留空保留，只输入空格
  清除。密钥不进入日志、诊断导出、明细栏或复制动作。
- 交付：`initialize` 的 `settings` 带全部值（含密钥，只给声明它的插件）；保存后若
  插件在 `InitializeResult` 声明 `live_settings`，宿主发 `settings` 通知，否则重启
  插件。SDK 总是声明 `live_settings`，提供 `Host::setting`/`setting_str` 与
  `Plugin::settings_changed`。
- 卸载并删除数据时同时删除设置文件和钥匙串条目。

调研（2026-11-25）：Raycast 把 `password` 类偏好存在本地加密库、密钥在 macOS
钥匙串；Alfred 只把变量标为不导出；Ulauncher 明文存在配置目录。Linux 上对应
Raycast 的做法是 Secret Service；它防磁盘与备份泄露，不防同用户的其他进程。
插件在沙箱中无法访问会话总线，只能拿到宿主交给它的自身设置。

## 7. 输入路由

- 普通输入和空输入默认交给 `launch`。
- `launch` 结果同时包含应用和可调用插件。
- 选择应用后执行 launch action 并隐藏窗口。
- 选择插件后创建该插件 session；参数模式决定立即展示还是继续输入。
- `clip foo` 通过 alias 进入 `clip-stack`，并将 `foo` 作为初始参数。
- 有选中项时 Enter 调用其主 action；无选中项时可调用插件 default submit。
- CLI 的 `--plugin` 绕过 alias 解析，适合系统快捷键和脚本。

路由语法首版只解析第一个空白分隔 token，剩余内容原样传入插件，避免过早
引入复杂 shell quoting 语义。

## 8. 内置插件

### 8.1 launch

`launch` 是内置的进程内 `Provider`（crate `askoala-launch`），也是根命令，负责
应用和命令索引。

数据源：

- `$XDG_DATA_HOME/applications` 和 `$XDG_DATA_DIRS/*/applications`（Fedora 默认
  包含用户与系统 Flatpak export），子目录中的 entry 以 `-` 连接成 desktop file ID；
  同一 ID 以先出现的目录为准，被遮蔽的 entry 即使 `Hidden` 也会隐藏系统同名项。
- 内置命令和 P3 发现的外部插件，作为“命令”条目。

行为要求：

- 只收录 `Type=Application`；遵守 `Hidden`、`NoDisplay`、`OnlyShowIn`、
  `NotShowIn`（对照 `$XDG_CURRENT_DESKTOP`）和 `TryExec`（在 `PATH` 中可执行）。
- 本地化字段按 `LC_MESSAGES`/`LANG` 选取，如 `Name[zh_CN]` → `Name[zh]` → `Name`。
- 使用 `notify` 监听所有数据源目录，变更后 500 ms 去抖重建；另每 5 分钟兜底重建。
  首版为内存索引，daemon 启动时后台构建。
- 使用 `nucleo-matcher` 模糊匹配名称、通用名称、关键词、可执行名和命令 alias；
  名称命中优先于其他字段。
- 排序分数 = 匹配分 + frecency 加成；frecency 为每次使用按 7 天半衰期衰减后的
  和，空查询时按 frecency 排序。使用记录存 SQLite `launch_usage` 表。
- 按 Freedesktop Icon Theme 规范解析图标：绝对路径直接使用；否则在当前主题
  （`gsettings org.gnome.desktop.interface icon-theme`）及其 `Inherits`、`hicolor`、
  `/usr/share/pixmaps` 中查找，优先 SVG 和接近 48 px 的尺寸，结果缓存。
- 打开应用与 Dash 一致：已运行则聚焦现有窗口，否则启动；动作面板中的
  “Open New Window”请求新窗口。扩展具备 `app-launch-v1` 时经 `LaunchApp` 调用
  `Shell.App.activate_full(-1, get_current_time_roundtrip())`/`open_new_window()`：D-Bus 调用没有输入事件，必须显式取新的服务器时间戳，否则 Mutter 的防抢焦点
  机制只会弹出“已就绪”通知而不把窗口调到前台。
- 无扩展时执行 `systemd-run --user --scope --collect -- gio launch <desktop file>`：GIO
  负责字段码、`DBusActivatable` 和 startup 通知，不经过 shell；scope 让应用脱离
  daemon 所在 cgroup，daemon 重启不会结束应用。缺少 `systemd-run` 时直接执行
  `gio launch`。

性能目标：常驻唤醒到可输入低于 100 ms；常见规模下查询 P95 低于 50 ms；
索引刷新不阻塞 UI。

### 8.1.1 quicklinks

内置命令 `quicklinks`（别名 `ql`）。一个链接有名称、可选关键词和 URL：

- 存储：`$XDG_CONFIG_HOME/askoala/quicklinks.toml`（`[[link]]`，含 `id`、`name`、
  `keyword`、`url`），可手工编辑；每次查询检查修改时间，改动立即生效。文件有错时
  继续使用上次有效的链接，并在 `ql` 列表顶部提示。保存用临时文件加 rename。
- 根搜索：链接作为 launch 的 root source 与应用、命令一起排序（名称、关键词、
  主机名参与匹配，使用频率同样加权）。URL 含 `{query}` 时，输入 `<关键词> <文本>`
  在最前给出“名称: 文本”，文本经百分号编码后替换占位符。
- 管理：`ql` 列出全部链接与“Create Quicklink”；动作为打开、复制 URL、编辑
  （表单）、删除（确认表单）。根搜索中的链接也带这些动作，表单经 launch 转交。
- 打开：只允许 `https`、`http`、`mailto`（保存与打开时都检查）。有扩展
  `uri-open-v1` 时经 Shell 的 launch context 打开，浏览器获得焦点；否则
  `systemd-run --scope gio open`。

launch 的 root source 接口（`askoala_launch::RootSource`）：前缀、版本号、条目、
按整段输入生成的参数条目、`invoke`、`submit` 与使用记录键。其他内置命令也可用它
把条目放进根搜索。

### 8.2 clip-stack

首版保存文本历史，使用 SQLite WAL 和内容 hash 去重。配置包括最大条数、
保留期、最大单项大小、暂停记录和应用排除列表。

P6 实现：

- 存储：独立文件 `$XDG_STATE_HOME/askoala/clipboard.sqlite`（0600），每次写入
  按 `max_items`（默认 1000）和 `retention_days`（默认 30）裁剪，启动时也裁剪；
  超过 `max_item_bytes`（默认 256 KiB）或纯空白的内容不记录。相同文本只更新
  最近时间和次数，因此从历史里复制或粘贴会把该条移到最前，而不是重复记录。
- 跳过：密码管理器带 `x-kde-passwordManagerHint` 的复制（`skip_secrets`，默认
  开启，扩展不发送其文本），以及 `exclude_apps` 中应用的复制；暂停状态持久化。
- 命令 `clip-stack`（别名 `clip`）：按空格分词全部包含筛选，明细栏显示全文
  （截断 8000 字符）与次数、来源、时间。主动作为“Paste to <应用>”，无扩展或无
  目标窗口时主动作为复制；动作面板含复制、删除、暂停/恢复、清空（需二次确认，
  清空后 VACUUM）。
- 粘贴：命令在后台线程调用扩展 `Paste`，扩展写入 CLIPBOARD 与 PRIMARY，以新的
  服务器时间戳激活目标，等目标获得焦点（最多 1 秒，30 ms 轮询，再等 60 ms）后
  注入 Shift+Insert；目标未获得焦点时只保留剪贴板内容。
- 无扩展、扩展缺 `clipboard-v1` 或 daemon 未受监管时历史只读，空列表说明原因。

GNOME 完整后端流程：

1. Shell 扩展监听 selection owner 变化，通过 D-Bus 发送文本。
2. 唤醒 Askoala 前保存最后一个非 Askoala 焦点窗口。
3. 用户选择记录后，宿主隐藏窗口并写入剪贴板。
4. 扩展恢复目标窗口并注入粘贴组合键。
5. 失败时保留剪贴板内容并退化为“已复制”。

剪贴板可能包含密码和令牌。数据库文件权限必须为用户私有；需要支持快速
暂停和清空。持久化加密、图片、文件列表和密码管理器集成不进入首个 MVP。
复制内容只单播给受监管 daemon，daemon 只接受扩展总线名当前 owner 发出的
`ClipboardChanged`。

### 8.3 plugin

内置 `plugin` 命令（别名 `plugins`）以列表加明细栏展示插件 ID、版本、来源
（user/system/development/built-in）、状态（运行/已启用/崩溃/熔断/禁用）、
进程、最近崩溃与最近 5 条错误、申请与已授予的能力、快捷键命令和 journal 查询
命令；动作包括启用、禁用、重启（清除退避与熔断）、逐项授予/撤销能力、复制
快捷键命令、复制日志命令、卸载（保留数据）和卸载并删除数据。动作结果显示在
列表首行。

- 安装：在命令中输入路径（`/`、`~/`、`./` 开头）出现安装/升级/重装条目，明细
  列出将授予的能力，回车即同意；CLI 为 `askoala plugin install <包> [--yes]`，
  对尚未授予的能力逐次询问。升级保留启用状态和已有授权。
- 管理 CLI：`askoala plugin list|enable|disable|uninstall [--purge]`，完成后经
  D-Bus `ReloadPlugins` 通知运行中的 daemon（不会因此启动 daemon）。
- 状态：`plugin_state` 表（id、enabled、granted）。未经 Askoala 安装而被发现的
  插件（系统包、手工复制、开发路径）首次发现时按 manifest 授权。
- 权限变化会替换插件实例：旧进程立即结束，下次查询以新授权启动；host call 按
  已授予能力判断，未授予返回 `-32001`。
- 保护：内置命令（launch、plugin、演示命令）只读，不可禁用或卸载；system 与
  development 来源的插件只能禁用，卸载只作用于用户目录，指向用户目录外的
  符号链接只解除链接。
- 已打开的窗口保留打开时的命令集合；插件变化后新窗口生效，被禁用或卸载的插件
  在旧窗口中报告“已禁用或已移除”。

首版输出可供 GNOME 设置绑定的命令。自动写入 `gsettings` 放在后续阶段，且
必须检测冲突、使用独立 custom-keybinding 路径，不能覆盖已有配置。

### 8.4 ai

内置 AI 插件（`crates/askoala-ai`）提供统一多协议大模型基座与上层 AI 命令：

- 支持协议：`openai-chat`（OpenAI Chat Completions）、`openai-responses`（OpenAI
  Responses API）、`anthropic-messages`（Anthropic Messages API）、`google-gemini`
  （Google Gemini API），统一通过流式 SSE 返回增量文本。
- 两级配置：插件级维护多套命名 Provider 配置（`[[profiles]]`，含协议、网关、模型、
  超时，支持保存前测试连接）且必须选定一个默认配置（`default_profile`）；命令级通过
  下拉列表仅从插件级已配置好的 Provider 中选择覆写（可选覆写 `temperature`/`max_tokens`），
  未选择时自动降级使用插件默认配置。普通配置存储在 `$XDG_CONFIG_HOME/askoala/ai.toml`，
  API Key 统一存于 `SecretStore`（GNOME Keyring）。
- `ai.providers`（别名 `ai-config`、`aip`）：可视化管理多套命名 AI Provider，支持新增、
  编辑（保存前默认测试）、单独测试、删除、设为插件默认或快速指定给各 AI 命令。
- `ai.chat`（别名 `ai`、`chat`）：流式多轮对话，支持停止、重新生成、新建对话、复制与
  粘贴回复，以及表单配置与连接测试。
- `ai.translate`（别名 `tr`、`trans`）：自适应中英互译（单词词典格式、单句译文+简注、
  技术段落直译）。支持快捷键 `askoala --toggle --plugin ai.translate --selection`
  读取当前选中文本（PRIMARY → CLIPBOARD → 手动输入降级链）并立即流式翻译，默认回车
  复制译文；快捷键可在 Askoala Settings 的“Translate Selection Shortcut”中直接配置。
- `DetailView` 支持受限 Markdown 渲染（标题、列表、代码块、行内代码、粗体/斜体、
  引用、分割线）及 Up/Down/PageUp/PageDown 键盘滚动、`auto_scroll_bottom` 自动滚底。
- 面向三方外部插件的开放能力：
  - 表单协议支持可选次要按钮（`secondary_title` / `secondary_id`）及表单内成功提示
    `SubmitResult.notice`；
  - `host/call` 新增 `ai`（`profiles`、`complete`，不暴露密钥）和 `clipboard`
    （`read_selection`、`paste`、`paste_target`）两个能力，三方插件在 `plugin.toml`
    声明并获授权后即可经由 `askoala-plugin-sdk` 直接调用。

## 9. GNOME Shell 扩展

扩展是可选增强，不包含搜索或业务逻辑，也从不显示、隐藏或最小化 Askoala 窗口。
职责限制为：

- 通过 `Meta.WaylandClient` 启动并监管 daemon，并在其每个新窗口创建时调用一次
  `hide_from_window_list`，使窗口不进入 Dock、Alt+Tab 和概览。
- 在新窗口首次显示前将其居中到当前显示器，并按配置挂背景模糊。
- 监听剪贴板 owner 变化并把文本单播给受监管 daemon；记录最后一个非 Askoala 的
  普通焦点窗口；在明确请求后恢复该窗口并注入 Shift+Insert。
- 通过 `com.lonestack.askoala.Platform.Gnome` 暴露带版本号和 capability 的最小
  D-Bus 接口。

协议版本 2，扩展包版本 19：

| 方法 | 签名 | capability |
| --- | --- | --- |
| `Ping` | `() -> u` | 基础 |
| `GetCapabilities` | `() -> as` | 基础 |
| `EnsureLauncher` | `() -> b` | `launcher-supervisor-v1` |
| `GetLauncherState` | `(s app_id) -> (b running, s pid, s window)`，window 为 `missing`/`listed`/`hidden` | `launcher-supervisor-v1` |
| `ConfigureWindows` | `(s app_id, b blur) -> b` | `window-style-v1` |
| `SetWindowPosition` | `(u percent) -> b`，设置垂直位置百分比（0 顶部、30 默认、50 居中） | `window-position-v1` |
| `FocusWindow` | `(s app_id) -> b`，用 Shell 新时间戳将已打开的 Askoala 窗口重新置顶并聚焦（如表单切窗复制后切回） | `window-focus-v1` |
| `LaunchApp` | `(s desktop_id, b new_window) -> s`，结果为 `activated`/`launched`/`new-window`/`not-found` | `app-launch-v1` |
| `WatchClipboard` | `() -> b`；只接受扩展自己启动的 daemon（按调用方 PID 核对） | `clipboard-v1` |
| `OpenUri` | `(s uri) -> s`，`opened`/`locked`/`failed`；用 Shell launch context 打开默认程序 | `uri-open-v1` |
| 信号 `ClipboardChanged` | `(s text, s source_app, b secret)`，只发给 `WatchClipboard` 的调用方；secret 时 text 为空 | `clipboard-v1` |
| 信号 `ClipboardImageChanged` | `(s mime, ay data, s source_app, b secret)`，支持 PNG/JPEG/WebP，单张上限 8 MiB | `clipboard-image-v1` |
| `GetPasteTarget` | `() -> s`，目标应用名，无目标为空 | `paste-v1` |
| `Paste` | `(s text) -> s`，`scheduled` 或无目标时 `copied` | `paste-v1` |
| `CopyImage` | `(s mime, ay data) -> b`，将图片写回剪贴板 | `clipboard-image-v1` |
| `PasteImage` | `(s mime, ay data) -> s`，写回剪贴板后切回目标窗口并发送 Ctrl+V | `clipboard-image-v1` |
| `GetSelection` | `() -> (s text, s source)`，优先读取 PRIMARY 选区，为空时降级读取 CLIPBOARD（跳过密码管理器 secret） | `selection-v1` |

调用方不能只依赖扩展包版本判断能力，必须同时检查协议版本和 capability。daemon
监听扩展总线名的 owner 变化，扩展重新出现时重新配置并尝试移交给受监管 daemon。

扩展声明 `session-modes = ["user", "unlock-dialog"]`：锁屏时 GNOME 不再停用它，
受监管 daemon 因此不被结束；锁屏期间不转发剪贴板、不执行粘贴和应用启动。

扩展使用 GNOME 私有 API，必须声明支持的 Shell 版本。GNOME Shell 会缓存扩展
ES module；升级扩展后若无法热加载，安装流程必须明确提示重新登录。

## 10. 数据、目录与配置

```text
$XDG_CONFIG_HOME/askoala/config.toml
$XDG_STATE_HOME/askoala/state.sqlite
$XDG_CACHE_HOME/askoala/
$XDG_DATA_HOME/askoala/plugins/
$XDG_RUNTIME_DIR/askoala/
```

数据库使用显式 schema version 和向前迁移。公共库保存插件注册状态、权限和
使用频率；插件私有数据使用独立命名空间或独立数据库，卸载时由用户决定是否
保留。日志通过 `tracing` 输出至 user journal，并包含 plugin ID 和 request ID。

### 10.1 设置页

内置命令 `settings`（别名 `prefs`，名称 “Askoala Settings”）。每项设置由
`askoala_core::settings::SETTINGS` 中的一条描述驱动：配置键（`section.name`）、
分组、标题、说明、类型（开关、选项、整数及单位与范围与换算、systemd 大小、
字符串列表、跳转到其他命令）、生效方式（立即或重启后）和开启前的确认文字。

- 列表每行显示标题、分组和当前值，改过的标“Modified”；明细显示当前值、默认值、
  配置键与生效方式。开关回车即切换（带确认的开关先弹确认表单），其他类型回车打开
  单字段表单，校验错误显示在字段下；改过的项可“Reset to Default”（删除该行）。
- 写回：`AppConfig::set_value` 只替换或删除对应一行，保留注释与未知键，写入前用
  完整解析校验。daemon 收到 `ConfigChanged` 后重新加载：窗口行为、主题、背景效果
  与剪贴板设置立即生效；插件沙箱与资源限制标为重启后生效，并提供“Restart
  Askoala”（daemon 退出后由扩展或 D-Bus 激活重新启动）。手工修改 `config.toml`
  在下次呼出时生效。
- 全局快捷键：存为 GNOME 自定义快捷键。已有运行 `askoala --toggle` 的自定义
  快捷键时编辑它，否则新建 `custom-keybindings/askoala/`；其他条目从不修改。被
  GNOME 内置快捷键或其他自定义快捷键占用时拒绝并说明占用者；留空即取消。
- 关于：版本、配置文件路径、用默认编辑器打开 `config.toml`。
- 插件自己的设置以后放在各插件内部，进入插件后显示，不混入此页。

## 11. 安全与可靠性

- manifest 声明能力，安装时授权；未授权的 host call 返回结构化错误。
- 对文件、网络、剪贴板、粘贴、应用启动和通知分别授权。
- 外部插件通过 `bubblewrap` 按能力隔离；独立进程本身不等于沙箱。实现：
  `--unshare-all`，只读 `/usr`、必要 `/etc` 文件与插件目录，私有 `/tmp`，环境
  清空后只设 PATH/HOME=/tmp/语言变量；`network` 能力共享网络命名空间。外层
  `systemd-run --user --scope` 放入 `app-askoala-plugins.slice` 并限制
  `MemoryMax`（默认 512M，禁用 swap）、`TasksMax`（64）和 `CPUWeight=50`。
  bubblewrap 不可用时拒绝运行，除非 `[plugins] allow_unsandboxed = true`。
  插件由常驻线程 spawn，因为 `--die-with-parent` 跟随创建它的线程。
- 所有 SQLite 文件经 `askoala_core::sqlite::open` 打开：0600、`quick_check`，
  损坏文件改名为 `.corrupt-<时间>` 后重建；状态库迁移前备份为 `.bak-v<版本>`。
- 校验包路径穿越、文件 hash、可执行路径、协议版本和宿主版本范围。
- 插件设置启动超时、请求超时、退避重启和崩溃熔断。
- 限制 stdout 协议大小；stderr 单独采集，防止日志破坏协议流。
- 数据库迁移前备份关键元数据，刷新缓存使用事务和原子替换。
- 禁止通过 shell 执行 Desktop Entry、插件 action 或用户输入。

## 12. 建议 Cargo 工作区

```text
crates/askoala-app             CLI、D-Bus、进程生命周期
crates/askoala-ui              GPUI 窗口和声明式渲染
crates/askoala-core            session、路由、配置、公共模型
crates/askoala-protocol        JSON-RPC 类型和 framing
crates/askoala-plugin-sdk      第三方 Rust SDK
crates/askoala-plugin-runtime  进程监管、权限和 host calls
crates/askoala-platform-linux  XDG、GIO、Wayland activation
plugins/launch
plugins/clip-stack
plugins/plugin-manager
extensions/gnome
packaging/rpm
```

候选依赖包括固定 revision 的 `gpui`、`zbus`、`tokio`、`serde`、`rusqlite`、
`notify`、`nucleo-matcher`、`freedesktop-desktop-entry`、`gio/glib`、`tracing`、
`toml`、`semver`、`thiserror` 和 `anyhow`。依赖版本在技术验证后锁定。

## 13. 测试策略

- 单元测试：路由、manifest、协议序列化、权限、排序、Desktop Entry 过滤。
- 协议测试：取消、乱序响应、消息截断、超限、插件崩溃和自动重启。
- 集成测试：mock plugin、真实内置插件、数据库迁移和目录刷新。
- UI 测试：键盘导航、长文本、空状态、明细切换和多 DPI 截图对比。
- 平台测试：Fedora 42 GNOME Wayland 实机上的激活、无动画失焦隐藏、扩展断连、
  模糊和剪贴板。
- 平台协议测试：扩展缺失、版本不匹配、capability 缺失和 D-Bus owner 变化。
- 打包测试：全新用户环境安装、升级、卸载和 user service 生命周期。

关键验收指标：

- 任何插件崩溃不导致主程序退出。
- 过期查询响应永远不能覆盖新查询结果。
- 启动应用不经过 shell。
- Shell 扩展不可用时应用仍能通过退出/重新激活生命周期搜索和启动应用。
- 诊断命令能说明窗口、透明、模糊、clipboard 和 paste 后端的实际状态。

## 14. 主要风险与决策门槛

| 风险 | 影响 | 控制措施 |
| --- | --- | --- |
| GPUI Linux API 或透明窗口不满足要求 | 高 | 固定 revision，隔离 UI crate，阶段 0 验证 |
| xdg-activation 无法稳定传递 | 高 | 每次显示新建窗口，由 Mutter 焦点策略授予焦点，不依赖 token |
| GNOME blur 私有 API 变化 | 中高 | 扩展版本化，fallback 为半透明 |
| GNOME 扩展升级需重新登录 | 中 | 协议兼容检测、安装提示和升级验收 |
| 剪贴板监听或注入不稳定 | 高 | 多后端、copy-only fallback、阶段 0 验证 |
| 插件协议过度设计 | 中 | 首版只支持三种视图和必要 host calls |
| 第三方插件安全 | 高 | 权限代理、bubblewrap、限制和熔断 |

阶段 0 已确认 GPUI 0.2.2 不能独立完成 Linux 隐藏和可靠的跨进程激活。P1 后的
调研（`docs/research-wayland-launchers.md`）表明主流启动器都以销毁/新建窗口实现
隐藏，因此不再用扩展控制窗口，改为在 `vendor/gpui` 中维护一行补丁；上游提供
无窗口常驻能力后移除。输入法、透明窗口、多显示器、混合 DPI、模糊和剪贴板路径
已通过 Fedora 42 实机验证。
