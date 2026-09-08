<div align="center">
  <img src="v2/assets/branding/cca-transparent-master.png" width="112" alt="CCA 图标" />
  <h1>CCA</h1>
  <p>Claude Code · Codex · Antigravity 账号与 API 配置管理器</p>
  <p>Rust / Tauri · React / TypeScript · Windows / macOS</p>
  <p><a href="https://github.com/maoka233/CCA/releases">下载安装包</a> · <a href="https://github.com/maoka233/CCA/issues">反馈问题</a> · <a href="docs/BUILD.md">从源码构建</a></p>
</div>

## 简介

CCA 把常用 AI 编程工具的账号、API 配置、切换和状态查看集中在一个桌面界面中。账号与 API 分开管理，避免混淆登录状态和调用线路；支持浅色、深色界面以及系统托盘。

这是 **V2 的首个公开测试版 `0.2.0-beta.1`**，不是稳定版。当前公开源码仅包含 Rust/Tauri 后端与 React/TypeScript 前端，不包含旧版 Python/Qt 应用。安装后的 CCA 不依赖 Python、Node.js 或开发服务器；相应的官方客户端仍须自行安装。

## 当前功能

| 平台 | 公开测试范围 |
| --- | --- |
| Codex | 账号授权与管理、API 配置、双击智能切换、客户端发现与重启、额度和状态查询、上游模型同步、思考强度配置、会话维护 |
| Claude Code | 官方 CLI 登录与账号管理、API 配置和切换、状态查看 |
| Antigravity | 浏览器授权、账号管理与热切换、运行身份和额度状态、维护工具 |
| 通用 | 本地配置与凭据存储、操作状态、旧数据导入、窗口与托盘入口、浅色／深色主题 |

本版主要验收组合为 **Codex 桌面端、Claude Code CLI、Antigravity 桌面端**。并不代表每种工具的 CLI／桌面组合均已实现。外部客户端更新、网络环境或账号权限可能影响特定能力；没有安装客户端不等于该项验证通过。

## 下载与安装

在 [Releases](https://github.com/maoka233/CCA/releases) 选择 `v0.2.0-beta.1`。本版提供 Windows x64 和 macOS Apple Silicon（arm64）安装包；不提供 Linux、Windows arm64 或 Intel Mac 安装包。

**Windows：** 普通使用选择 `windows-x64-setup.exe`；另提供 MSI 和便携 ZIP。便携版解压后运行 `cca-v2.exe`。Windows 需要 WebView2 Runtime；安装器可在缺失时下载，因此该步骤可能需要联网。不要把仅运行开发用 `cargo build` 得到的程序当作独立发行包。

**macOS：** Apple Silicon 用户打开 arm64 DMG，将 `CCA V2.app` 复制到应用程序目录。也可使用 App ZIP。本版只有 ad-hoc 签名，尚未取得 Apple Developer ID 签名或公证，系统可能阻止首次打开；请先核对来源和校验和，并按系统提供的隐私与安全设置处理。不要全局关闭系统安全保护。macOS 26 可能为旧格式 ICNS 自动加底板；源码附带可选的本地 Finder 图标设置脚本，发行包保持干净签名状态，详见 [构建说明](docs/BUILD.md)。

**发行签名说明：** 本版 Windows 未做 Authenticode 发行签名，macOS 未公证。系统警告不代表已做完安全审计，也不能把本版宣传为受信任发行者签名版本。每个附件的 SHA-256 见同一 Release 的 `SHA256SUMS.txt`。

## 开始使用

1. 安装需要管理的官方客户端，首次使用前备份重要配置和会话。
2. 选择对应工具：添加账号时走浏览器／官方 CLI 授权；添加 API 时填写自己的地址和密钥。
3. 保存后检查账号和 API 标识，再执行切换；以操作结果、磁盘配置及运行状态分别判断是否生效。

CCA 会按所选操作修改本机客户端配置，部分切换需要重启客户端。只管理自己拥有或获得授权的账号，遵守相应服务条款。CCA 不提供模型服务、共享账号、破解或额外额度，不承诺规避服务限制。

## 隐私与反馈

公开仓库和发行包不包含开发者账号、API 密钥、聊天记录、个人配置或本机验收截图。程序本身仍需按选定功能访问对应服务和用户配置的 API；“本地管理器”不代表没有网络请求。

提交 Issue 时提供系统版本、CCA 版本、客户端版本、复现步骤和脱敏提示。**不要上传 token、API key、密码、完整授权回调地址、真实账号导出文件或未脱敏日志。** 安全问题请遵循 [SECURITY.md](SECURITY.md)。

## 开发

源码在 `v2/`。构建需要 Node.js 24、Rust 和平台对应的 Tauri 前置依赖；安装后的应用不需要这些开发工具。

```sh
cd v2
npm ci
npm run build
cargo test --manifest-path src-tauri/Cargo.toml --locked
npm run tauri -- build
```

自动更新在本版保持关闭：没有配置真实更新端点和更新签名，不会假装已经支持自动升级。后续测试版请从 Releases 手动获取。

## 许可与声明

项目代码采用 [MIT License](LICENSE)。第三方依赖继续遵循各自许可证，见 [第三方依赖清单](THIRD_PARTY_INVENTORY.md) 和 [NOTICE](NOTICE)。该清单不等同于完整法律或安全认证。

CCA 是独立项目，与 OpenAI、Anthropic、Google 及其产品没有官方隶属或背书关系。产品名称仅用于说明兼容对象。
