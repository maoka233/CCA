<div align="center">
  <img src="v2/assets/branding/cca-transparent-master.png" width="112" alt="CCA 图标" />
  <h1>CCA</h1>
  <p>Claude Code · Codex · Antigravity 账号与 API 配置管理器</p>
  <p>Windows / macOS · <a href="README.md">English</a></p>
  <p><a href="https://github.com/maoka233/CCA/releases">下载安装包</a> · <a href="https://github.com/maoka233/CCA/issues">反馈问题</a> · <a href="docs/BUILD.md">从源码构建</a></p>
</div>

## 简介

CCA 是一款 AI 编程工具账号与 API 配置管理器。在一个桌面界面中管理 Claude Code、Codex 和 Antigravity，切换账号或 API 配置、查看额度与运行状态。

账号和 API 分开管理，支持浅色／深色主题与系统托盘，方便在不同账号和服务之间切换。

## 功能

| 工具 | 功能 |
| --- | --- |
| Codex | 账号授权、API 配置、双击切换、客户端发现与重启、额度查询、上游模型同步、思考强度配置、会话维护 |
| Claude Code | 官方 CLI 登录、账号管理、API 配置与切换、状态查看 |
| Antigravity | 浏览器授权、账号管理、热切换、运行身份与额度查询、维护工具 |
| 通用 | 本地配置与凭据存储、数据导入、操作状态、浅色／深色主题、系统托盘 |

目前支持 **Codex 桌面端、Claude Code CLI 和 Antigravity 桌面端**。使用前请先安装相应的官方客户端。

## 下载与安装

当前版本为 **`0.2.0-beta.1` 公开测试版**，安装包见 [Releases](https://github.com/maoka233/CCA/releases/tag/v0.2.0-beta.1)。

| 系统 | 安装方式 |
| --- | --- |
| Windows x64 | 推荐使用 EXE 安装器；另提供 MSI 和便携 ZIP。便携版解压后运行 `cca-v2.exe`。 |
| macOS Apple Silicon（arm64） | 打开 DMG，将 `CCA V2.app` 拖入应用程序目录；另提供 App ZIP。 |

Windows 需要 WebView2 Runtime，安装器会在缺失时联网下载。

**首次运行提示：** Windows 安装包尚未做发行签名；macOS 应用使用 ad-hoc 签名，尚未公证。系统可能提示来源警告，请核对下载来源与 Release 中的 `SHA256SUMS.txt`。macOS 可按系统的“隐私与安全性”提示允许打开。

后续版本请从 Releases 手动下载更新。

## 开始使用

1. 打开 CCA，选择需要管理的工具。
2. 添加账号时按提示完成授权；添加 API 时填写服务地址和密钥。
3. 在列表中选择账号或 API 配置，执行切换并查看结果。

部分切换操作会修改客户端配置并重启客户端，首次使用前建议备份重要配置与会话。请使用自己拥有或获得授权的账号，并遵守对应服务的使用条款。

## 问题反馈

遇到问题请提交 [Issue](https://github.com/maoka233/CCA/issues)，附上系统版本、CCA 版本、客户端版本和复现步骤。截图与日志请先脱敏，隐藏密钥、token 和账号信息。安全漏洞请通过 [安全报告渠道](SECURITY.md) 反馈。

## 开发

CCA 使用 Rust / Tauri 构建后端，React / TypeScript 构建界面。源码位于 `v2/`，开发环境与打包步骤见 [构建说明](docs/BUILD.md)。

```sh
cd v2
npm ci
npm run build
cargo test --manifest-path src-tauri/Cargo.toml --locked
npm run tauri -- build
```

## 许可

项目采用 [MIT License](LICENSE)。第三方依赖及其许可见 [依赖清单](THIRD_PARTY_INVENTORY.md) 和 [NOTICE](NOTICE)。

CCA 是独立项目，与 OpenAI、Anthropic、Google 没有官方隶属关系。
