# Changelog

## 0.2.0-beta.1 — 2026-09-08

First public beta of the Rust/Tauri CCA V2 desktop application.

- Claude Code CLI, Codex desktop and Antigravity desktop account/API management.
- Local in-process migration and credential handling without a Python runtime.
- Account/API separation, switching and state inspection; light and dark themes.
- Transparent green check/orbit icon across bundled web/native assets.
- Explicit Cargo icon dependencies to prevent stale Windows executable icons.
- Antigravity token refresh reads OAuth client configuration from the locally installed official client, without embedding vendor client credentials; synthetic regression fixtures and file-stamp caching.
- MSI numeric product version `0.2.0.1` maps to the public SemVer `0.2.0-beta.1`.
- Windows x64 installers and portable package; Apple Silicon macOS packages.

Windows builds are unsigned; macOS builds are ad-hoc signed and not notarized. Automatic updates are not configured. This is a prerelease, not a claim of complete platform/client coverage or an independent security audit.
