# 构建与测试

## 环境

采用 Node.js 24 和 Rust 1.98.1。Windows 需要 MSVC C++ 构建工具、Windows SDK 和 WebView2；macOS 需要 Xcode Command Line Tools。Tauri 平台依赖以官方说明为准：<https://v2.tauri.app/start/prerequisites/>。

正常构建和运行均不调用 Python。Python/Pillow 仅用于开发者修改图标时重新生成图片。

```sh
cd v2
npm ci
npm run build
cargo test --manifest-path src-tauri/Cargo.toml --locked
node scripts/status-details-unit.mjs
node scripts/test-native-login-flow.mjs
node scripts/test-native-maintenance.mjs
node scripts/test-antigravity-login-flow.mjs
node scripts/check-ui-ipc.mjs
npm run tauri -- build
```

`npm run tauri -- dev` 使用 Vite 开发服务器；`npm run tauri -- build` 把前端嵌入程序，是独立安装包构建方式。不能用开发服务器的可用性代替独立包验收。

Windows 打包：`npm run tauri -- build --bundles nsis,msi --ci`。MSI 不接受带字母的预发布版本，因此 Windows WiX 产品版本单独设为 `0.2.0.1`；应用、源码和 Release 版本仍为 `0.2.0-beta.1`。

Antigravity 登录和过期令牌的额度查询从本机安装的官方客户端读取 OAuth 客户端配置，不在源码或发行包中内置厂商客户端凭据。缺少官方客户端时，过期令牌无法靠内置回退凭据刷新，会返回明确的安装／更新提示。尚未过期的访问令牌不会因此强制扫描客户端文件。

Apple Silicon 打包：`npm run tauri -- build --bundles app,dmg --ci`。本版 macOS 配置为 ad-hoc 签名，没有开发者发行签名或公证。不要把本机安装后的 Finder 自定义元数据复制到干净的发行包内。

## 图标

图标资源已提交，不需要每次构建重生成。重新制作时在开发环境安装 Pillow 11.3.0，执行：

```sh
python v2/scripts/generate-icons.py
python v2/scripts/generate-icons.py --check
```

原图仅作为生成来源；应用使用移除四周背景和轨道内空隙背景后的透明 PNG、ICO、ICNS 与 RGBA。`build.rs` 显式追踪图标变化，防止 EXE 图标沿用旧缓存。

macOS 26 可能为旧格式 ICNS 自动添加圆角底板。本地用户可选择用系统 Finder 自定义图标保留圆形透明轮廓：

```sh
swift v2/scripts/apply-macos-icon.swift "/Applications/CCA V2.app" v2/assets/branding/cca-transparent-master.png
```

目标必须是 CCA 应用。该步骤只改变所选应用的 Finder 图标，不改变全局系统设置，不是 CCA 运行依赖。它会添加 FinderInfo/资源叉元数据，导致 `codesign --verify --deep --strict` 的额外 detritus 检查失败；设置前的干净 App 必须通过严格验证，设置后可用 `codesign --verify --deep` 检查正常签名。发行者应始终从干净构建目录签名、打包。

## 发布边界

首次公开版标记为 prerelease。手动核对源码提交、附件内容与 SHA-256 后才发布，不因标签推送自动公开未检查的包。自动更新需要另行配置端点和签名，本版不启用。

源码清单 `SOURCE_MANIFEST.json` 记录分发文件的哈希。`THIRD_PARTY_INVENTORY.md` 记录锁定依赖的许可标识；实际依赖许可证随项目上游适用。禁止把 `node_modules`、Cargo target、本机配置、账号导出、聊天内容、临时截图或授权日志加入公开仓库。
