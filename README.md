<div align="center">
  <img src="v2/assets/branding/cca-transparent-master.png" width="92" alt="CCA icon" />
  <h1>CCA</h1>
  <p>A desktop profile manager for Claude Code, Codex, and Antigravity on Windows and macOS.</p>
  <p><a href="https://github.com/maoka233/CCA/releases/tag/v0.2.0-beta.1">Download the beta</a> · <a href="README.zh-CN.md">简体中文</a> · <a href="docs/BUILD.md">Build guide (中文)</a></p>
</div>

Switching from a Codex account to an API endpoint usually means editing client settings, checking which models the endpoint offers, and confirming that the running client picked up the change. CCA puts those steps in one desktop window. It also manages Claude Code CLI profiles and Antigravity desktop accounts from the same dashboard.

## Try the desktop app

Install the official client you want to manage, then choose a package for your machine.

| Platform | Installer | Other packages |
| --- | --- | --- |
| Windows x64 | [EXE installer](https://github.com/maoka233/CCA/releases/download/v0.2.0-beta.1/CCA-0.2.0-beta.1-windows-x64-setup.exe) | [MSI](https://github.com/maoka233/CCA/releases/download/v0.2.0-beta.1/CCA-0.2.0-beta.1-windows-x64.msi) or [portable ZIP](https://github.com/maoka233/CCA/releases/download/v0.2.0-beta.1/CCA-0.2.0-beta.1-windows-x64-portable.zip) |
| macOS Apple Silicon | [DMG](https://github.com/maoka233/CCA/releases/download/v0.2.0-beta.1/CCA-0.2.0-beta.1-macos-arm64.dmg) | [App ZIP](https://github.com/maoka233/CCA/releases/download/v0.2.0-beta.1/CCA-0.2.0-beta.1-macos-arm64-app.zip) |

These are the **0.2.0-beta.1** builds. The Windows installer can download WebView2 when needed. Windows packages are unsigned. The macOS app is ad-hoc signed and has yet to be notarized. The release includes [SHA-256 checksums](https://github.com/maoka233/CCA/releases/download/v0.2.0-beta.1/SHA256SUMS.txt) and [build metadata](https://github.com/maoka233/CCA/releases/download/v0.2.0-beta.1/BUILD_INFO.json).

For a first switch, open CCA, select your installed client, and add an account you control or an authorized API endpoint. Select the saved profile and check the result in the status panel. Some switches update live configuration files and restart the client. Back up important configuration and sessions before the first switch.

## What each client supports

| Client | Workflow |
| --- | --- |
| Codex desktop | Switch accounts or API profiles, discover upstream models, set reasoning effort, inspect quota, and maintain local sessions. |
| Claude Code CLI | Use the official CLI login, manage accounts and API profiles, and inspect the active configuration. |
| Antigravity desktop | Authorize an account in the browser, switch accounts, and check the running identity and quota. |

## How CCA checks a switch

A saved profile and a running client's identity can disagree. CCA tracks them separately. Its [status regression tests](v2/scripts/status-details-unit.mjs) cover a profile written to disk, a client that has not reloaded, and an identity confirmed at runtime. Its [model discovery tests](v2/src-tauri/src/providers/model_discovery_tests.rs) use a local HTTP server to exercise model catalogs, authentication failures, rate limits, and unexpected HTML responses.

The backend uses Rust and Tauri. The interface uses React and TypeScript. The [Windows and macOS build workflow](.github/workflows/ci.yml) builds the interface, checks the frontend-to-backend command bindings, and runs the Rust tests on both platforms. To run the same checks locally, install Node.js 24, Rust 1.98.1, and the [platform prerequisites](https://v2.tauri.app/start/prerequisites/), then run the following commands.

```sh
cd v2
npm ci
npm run build
node scripts/status-details-unit.mjs
cargo test --manifest-path src-tauri/Cargo.toml --locked
```

Use the [issue tracker](https://github.com/maoka233/CCA/issues) for bugs and [security reporting instructions](SECURITY.md) for sensitive reports. The project uses the [MIT License](LICENSE). Third-party notices are listed in the [dependency inventory](THIRD_PARTY_INVENTORY.md) and [NOTICE](NOTICE). CCA is an independent project.
