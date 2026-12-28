# Squid

**中文** | [English](README.en.md)

一款面向 macOS 与 Windows 的本地系统清理与维护工具。底层 Rust，桌面端使用 React + Tauri 2，桌面、CLI 与 TUI 共用同一套扫描、删除与安全引擎。

## 特性

- **空间清理**：内置 macOS 38 条 / Windows 30 条规则，覆盖缓存、日志、崩溃报告、开发文件、升级安装包与废纸篓；支持重复文件、大文件，以及带项目年龄保护的构建产物、磁盘镜像和陈旧下载。
- **应用卸载与系统维护**：把应用本体、偏好、缓存、容器或 AppData 残留组成同一份卸载计划；Windows 另提供一键修复、隐私清理与系统优化。
- **安全与权限管理**：读取 XProtect / Defender 状态，支持快速、全盘与自定义扫描，按「已确认 / 可疑 / 提示」分级，并可逆隔离或加入信任白名单；启动项、后台程序与 Windows 右键菜单、弹窗规则按归属管理。
- **实时监控与悬浮工具栏**：查看 CPU、内存、GPU、网络、磁盘、电池和进程，进程列表附带签名状态与启动项来源；运行状态可收进不抢键盘焦点的桌面悬浮工具栏。
- **历史、恢复与更新**：真实删除写入本地账本，仍在废纸篓或回收站中的内容可以还原；应用内更新会校验文件大小与 SHA-256。
- **本地与私密**：不依赖云端服务，不需要 root，不安装后台服务、内核扩展或常驻特权 helper；文件名、哈希、扫描结果与隔离文件不会上传。

界面默认跟随系统语言，可在设置中切换简体中文或 English。

## 下载与安装

安装包发布在 [GitHub Releases](https://github.com/VulpineLiu/squid/releases) 与 [origin 发布目录](https://git.unissense.tech/mula/nex_squid/src/branch/releases)：

- macOS 12+：`Squid-<版本>-macOS-universal.dmg`（Intel + Apple Silicon 通用包）
- Windows 10/11 x64：`Squid-Setup-<版本>-win-x64.exe`

GitHub 仓库镜像源码且不承载 `releases` 分支；安装包会同步附到 GitHub Releases，应用内更新仍从 origin 发布通道检查。两个平台目前均提供未签名构建：macOS 首次打开如被 Gatekeeper 拦截，请右键应用 →「打开」；Windows SmartScreen 提示时选择「更多信息」→「仍要运行」。完整说明见[使用帮助](docs/USAGE.zh-CN.md)。

## 文档

- 使用帮助：[中文](docs/USAGE.zh-CN.md) · [English](docs/USAGE.md)
- 更新日志：[中文](CHANGELOG.md)
- 架构：[中文](docs/ARCHITECTURE.md)
- 桌面端：[中文](docs/DESKTOP.md)
- 安全说明：[中文](docs/SECURITY.md)
- 发布与更新：[中文](docs/RELEASE.md)
- 设计规范：[中文](docs/DESIGN.md)

## 从源码构建

前置依赖：

- 通用：Node.js 20+、pnpm、Rust stable、Git
- macOS：Xcode Command Line Tools
- Windows：MSVC Build Tools、WebView2 Runtime

```bash
pnpm install
pnpm desktop:dev      # 开发模式
pnpm desktop:build    # 生成当前平台安装包
```

CLI / TUI：

```bash
cargo build --release -p squid-cli
```

## 项目结构

```text
src/            React 桌面界面
src-tauri/      Tauri 壳、系统命令、托盘、权限与更新器
crates/         Rust 核心、平台适配、规则、监控、安全、CLI 与 TUI
docs/           使用帮助、架构、桌面端、安全与发布文档
scripts/        构建、验证与双平台发布脚本
```

## 许可

本项目以 [GPL-3.0-only](LICENSE) 协议开源，版权归 [mula.liu](https://github.com/VulpineLiu) 所有。完整署名见 [`COPYRIGHT`](COPYRIGHT)。
