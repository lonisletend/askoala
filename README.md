# Askoala

Askoala 是面向 Fedora GNOME Wayland 的 Raycast 风格启动器，使用 Rust 和
GPUI。当前 P1 已实现工程基础、单实例、D-Bus 激活和 GNOME 窗口桥接，等待实机
验收；搜索 UI 和插件运行时分别从 P2、P3 开始实现。

## 构建

固定工具链为 Rust 1.92.0。Fedora 42 需要：

```bash
sudo dnf install libxkbcommon-x11-devel
cargo build --workspace
```

如果暂时不能安装 devel 包，可继续使用 P0 的本地链接 workaround：

```bash
LIBRARY_PATH=/tmp/askoala-p0-libs cargo build --workspace
```

## P1 开发安装

```bash
LIBRARY_PATH=/tmp/askoala-p0-libs packaging/install-dev
extensions/gnome/install-dev
```

首次安装新的 GNOME 扩展 UUID 后需要注销并重新登录一次。开发安装会启用
`askoala.service`，登录时启动但不显示窗口；扩展不可用时进程等待首次请求，
不会提前创建 GPUI 窗口。

常用命令：

```bash
askoala --show --query firefox
askoala --toggle
askoala --hide
askoala --invoke clip-stack --query example
askoala doctor
```

`--show`、`--hide`、`--toggle` 和 `--invoke` 都通过 `com.lonestack.askoala.App` 发往唯一主
进程。GNOME 扩展可用时使用常驻窗口和无动画隐藏；扩展缺失时隐藏会退出，下一次
调用通过 D-Bus/systemd 重新激活。

## 文档

- [架构与可行性设计](docs/design.md)
- [分阶段开发计划](docs/development-plan.md)
- [P0 技术验证报告](docs/p0-spike-report.md)
- [P1 验证记录与人工清单](docs/p1-validation.md)
