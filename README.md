# Askoala

Askoala 是面向 GNOME Wayland 的 Raycast 风格桌面启动器，使用 Rust 与 GPUI 构建。

## 核心功能

- **应用搜索与快速启动**：支持中英文、拼音全拼/首字母模糊检索、频率加权排序与新窗口打开。
- **内联计算器与单位换算**：在主搜索框直接输入算式或常见单位换算（长度、重量、温度、面积、体积、二进制存储容量、进制等），回车复制结果。
- **剪贴板历史（`clip` / `clip-stack`）**：支持文本与图片记录、缩略图预览、来源筛选、自动跳过密码管理器敏感内容，并可直接粘贴回上一个活动窗口。
- **快速链接（`ql` / `quicklinks`）**：支持关键词、URL 模板参数（`{query}`）以及自动抓取缓存站点 Favicon。
- **内置 AI 插件（`ai` / `tr` / `aip`）**：
  - 统一多协议大模型基座（OpenAI Chat Completions、OpenAI Responses API、Anthropic Messages API、Google Gemini API）；
  - 插件级支持维护多套命名 Provider 配置（独立 Test / Save 按钮与耗时提示），API Key 存入 GNOME Keyring；命令级可快速选择覆写；
  - `ai.chat`（`ai`）：多轮流式对话、Markdown 渲染、消息时间戳、自动滚底；
  - `ai.translate`（`tr`）：自适应中英互译（单词剑桥词典风格、单句译文+简注、段落直译），支持划词快捷键（`PRIMARY → CLIPBOARD → 手动输入` 降级链）。
- **外观与设置（`settings` / `themes`）**：内置深浅主题及自定义 TOML 主题、紧凑模式、垂直位置调节、全局快捷键与划词翻译快捷键管理。
- **外部插件系统（`plugin`）**：独立进程沙箱运行（Bubblewrap）、按需授权能力（`storage`、`network`、`ai`、`clipboard`），附带 Rust SDK（`askoala-plugin-sdk`）与插件模板（`examples/plugin-template`）。

## 安装

### 从 GitHub Releases 安装（推荐）

前往 [Releases](https://github.com/lonisletend/askoala/releases) 下载最新版本的安装包与 `SHA256SUMS`：

- **用户级压缩包（无需 root，支持自动更新）**：
  ```bash
  sha256sum -c SHA256SUMS --ignore-missing
  tar -xzf askoala-vX.Y.Z-linux-x86_64.tar.gz
  ./askoala-vX.Y.Z-linux-x86_64/install.sh
  ```
- **Fedora RPM 系统包**：
  ```bash
  sudo dnf install ./askoala-X.Y.Z-1.*.x86_64.rpm
  gnome-extensions enable askoala@askoala.lonestack.com
  ```

### 从源码构建安装

固定工具链为 Rust 1.92.0。Fedora 系统依赖：

```bash
sudo dnf install clang cmake libxkbcommon-devel libxkbcommon-x11-devel mesa-libEGL-devel wayland-devel
```

编译并安装到用户目录（含 GNOME Shell 扩展）：

```bash
packaging/install-dev
extensions/gnome/install-dev
```

> 首次安装或升级 GNOME 扩展后，请注销并重新登录一次以加载新版扩展。

## 更新与发布

- **自动检查更新**：默认每 24 小时在后台静默检查 GitHub Releases（可在 **Askoala Settings → Check for Updates Automatically** 关闭）。有新版本时底部状态栏会提示，可在 Settings 的 **Check for Updates** 中查看发布说明并一键升级（用户级安装支持 SHA-256 校验后原地覆盖安装；RPM 安装会提示通过 `dnf` 或 Release 页面更新）。
- **命令行更新**：
  ```bash
  askoala update --check   # 仅检查更新
  askoala update           # 检查并在用户级安装下自动下载校验升级
  ```
- **本地打包与推送发布**：
  ```bash
  packaging/release.sh     # 在 dist/ 下生成 tar.gz、GNOME 扩展包、RPM 与 SHA256SUMS
  ```
  更新 `Cargo.toml` 中 `[workspace.package].version` 后，推送对应版本的 `vX.Y.Z` tag 即可触发 `.github/workflows/release.yml` 自动构建并发布 GitHub Release。

## 常用 CLI

```bash
askoala --toggle
askoala --show --query firefox
askoala --toggle --plugin ai.translate --selection
askoala --hide
askoala update --check
askoala update
askoala plugin list
askoala doctor
```

## 文档

- [架构与设计说明](docs/design.md)
- [安全与威胁模型](docs/threat-model.md)
- [外部插件模板](examples/plugin-template/README.md)
