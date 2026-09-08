# 构建与测试

## 环境

采用 Node.js 24 和 Rust 1.98.1。Windows 需要 MSVC C++ 构建工具、Windows SDK 和 WebView2；macOS 需要 Xcode Command Line Tools。详细依赖见 [Tauri 官方说明](https://v2.tauri.app/start/prerequisites/)。

## 开发与测试

在仓库根目录执行：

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
```

`npm run tauri -- dev` 启动开发环境，`npm run tauri -- build` 生成内嵌前端的桌面安装包。

## 打包

**Windows：** 在 `v2/` 中执行 `npm run tauri -- build --bundles nsis,msi --ci`。MSI 使用数字产品版本 `0.2.0.1`，对应应用版本 `0.2.0-beta.1`。

**Apple Silicon：** 在 `v2/` 中执行 `npm run tauri -- build --bundles app,dmg --ci`。当前 macOS 配置使用 ad-hoc 签名；Developer ID 签名与公证需另行配置。

## 客户端集成

Antigravity 登录和令牌刷新需要读取本机官方客户端的 OAuth 配置。请安装或更新官方客户端后测试相关功能。有效访问令牌可直接用于请求，刷新时才读取客户端配置。

## 图标

仓库已包含 PNG、ICO、ICNS 与 RGBA 图标资源。修改图标时，在开发环境安装 Python 和 Pillow 11.3.0，然后从仓库根目录执行：

```sh
python v2/scripts/generate-icons.py
python v2/scripts/generate-icons.py --check
```

资源变化由 `build.rs` 跟踪，重新构建即可更新程序图标。

macOS 26 可能为 ICNS 添加系统底板。需要保留圆形轮廓时，可为已安装的 CCA 设置 Finder 自定义图标：

```sh
swift v2/scripts/apply-macos-icon.swift "/Applications/CCA V2.app" v2/assets/branding/cca-transparent-master.png
```

Finder 自定义图标会添加 FinderInfo／资源叉元数据，触发 `codesign --verify --deep --strict` 的额外元数据检查。设置后可用 `codesign --verify --deep` 检查签名。发行包应从干净的构建目录签名、打包。

## 发布

测试版使用 prerelease 标签。发布前核对源码提交、安装包内容与 SHA-256；自动更新的端点和签名需单独配置。

`SOURCE_MANIFEST.json` 记录对应源码树的文件哈希，Release 中的 `BUILD_INFO.json` 记录安装包的构建提交与检查结果。查阅某个版本时，以该版本标签下的文件为准。

第三方依赖的许可见 `THIRD_PARTY_INVENTORY.md` 和 `NOTICE`。
