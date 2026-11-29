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

## 构建与安装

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

## 常用 CLI

```bash
askoala --toggle
askoala --show --query firefox
askoala --toggle --plugin ai.translate --selection
askoala --hide
askoala plugin list
askoala doctor
```

## 文档

- [架构与设计说明](docs/design.md)
- [安全与威胁模型](docs/threat-model.md)
- [外部插件模板](examples/plugin-template/README.md)
