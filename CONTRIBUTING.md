# Contributing to Streambert-RS

Thanks for taking the time to contribute! This guide covers how to set up a development environment, run the checks CI runs, and open a pull request that can be merged without surprises.

By participating in this project you agree to follow our [Code of Conduct](CODE_OF_CONDUCT.md). For security issues, follow [SECURITY.md](SECURITY.md) instead of opening a public issue.

## Before You Start

- Search [existing issues](https://github.com/Vhierly/Streambert-RS/issues) and pull requests to avoid duplicate work.
- For large features, architectural changes, or storage schema changes, open an issue first so the approach can be discussed.
- Read the architecture spec at [`docs/superpowers/specs/2026-12-06-streambert-rust-spec.md`](docs/superpowers/specs/2026-12-06-streambert-rust-spec.md) and `CLAUDE.md` for project invariants when touching core crates, IPC, playback, or release configuration.

## Development Setup

### Prerequisites

- **Rust 1.95** — `rust-toolchain.toml` pins `1.95.0` with `clippy` and `rustfmt`. Commands in this repo use `cargo +1.95.0`.
  - **Windows:** Visual Studio 2022 Build Tools with the C++/MSVC toolchain. Run `vcvars64.bat` (or use a Developer PowerShell) before invoking `cargo`.
  - **Linux:** Tauri v2 system dependencies (WebKitGTK and related development packages) plus `patchelf`/AppImage tooling for bundle builds.
- **Node.js 24+** and `npm` (`engines.node` in `apps/desktop/package.json`).
- **FFmpeg** for manual testing on macOS/Linux. On Windows the app can fetch a SHA-256-verified static `ffmpeg.exe` itself.

### First build

`tauri::generate_context!()` embeds `apps/desktop/dist` at compile time, so build the frontend **before** compiling or testing the desktop crate:

```bash
npm --prefix apps/desktop ci
npm --prefix apps/desktop run build
cargo +1.95.0 build --workspace --locked
```

Run the app in development mode:

```bash
npm --prefix apps/desktop run dev
cargo +1.95.0 run -p streambert-desktop
```

Preview the UI in offline Demo Mode without a TMDB token:

```bash
npm --prefix apps/desktop run preview -- --port 4173
# open http://localhost:4173/?demo=1
```

## Verification

Run the checks relevant to your change before opening a PR. CI runs all of these on Windows, macOS, and Linux.

| Area | Commands |
| :--- | :--- |
| Frontend | `npm --prefix apps/desktop run typecheck`, `npm --prefix apps/desktop run test`, `npm --prefix apps/desktop run build` |
| Rust format & lints | `cargo +1.95.0 fmt --all -- --check`, `cargo +1.95.0 clippy --workspace --all-targets --locked -- -D warnings` |
| Rust tests | `cargo +1.95.0 test --workspace --locked` (loopback `wiremock` tests need local `127.0.0.1` TCP) |
| Desktop custom protocol | `cargo +1.95.0 check -p streambert-desktop --features custom-protocol --locked` |
| Release scripts | `node --test scripts/verify-updater-pubkey.test.mjs scripts/verify-version-parity.test.mjs scripts/capture-screenshots.test.mjs scripts/verify-licenses.test.mjs scripts/audit-rust.test.mjs` |
| Parity & audits | `node scripts/verify-version-parity.mjs`, `node scripts/verify-updater-pubkey.mjs`, `node scripts/verify-licenses.mjs`, `node scripts/audit-rust.mjs --check-graph-only` |

Notes:

- Use `--locked` on Cargo commands; `Cargo.lock` drift fails CI. If you intentionally update dependencies, commit the updated `Cargo.lock`.
- Do not weaken or delete tests to make a check pass. If a test encodes buggy behavior, explain the contract change in the PR.
- Timing-sensitive tests must use bounded condition waits, generous margins, or `tokio::time::pause` — not tight sub-second sleeps.
- Use `--maxWorkers=4` with Vitest if your machine struggles with default concurrency (`npm --prefix apps/desktop run test -- --maxWorkers=4`).

## Coding Guidelines

- Match the existing structure and style of the crate/page you are editing; keep diffs focused and avoid unrelated refactors or formatting churn.
- Rust 2021, MSRV 1.95, zero warnings under the workspace Clippy command above.
- **Mirror IPC:** every new or changed Tauri command in `apps/desktop/src-tauri/src/commands.rs` must have a matching argument contract in `apps/desktop/src/lib/ipc.ts`. The `ipc_command_parity` integration test enforces this.
- **Secrets:** never log, `Debug`-format, or bake credentials into source, fixtures, `.git/config`, or logs. Use `SecretStore` (or `InMemorySecretStore` in tests). Tests must not hit live external APIs or the real OS keychain.
- **Privacy & security invariants:** preserve the strict CSP in `apps/desktop/src-tauri/tauri.conf.json`, `UrlPolicy::PublicOnly` guards, `GPL-3.0-only` license metadata across manifests, and the single-source updater pubkey. Do not add piracy scrapers, unlicensed torrent indexers, or telemetry.
- **Storage & migrations:** add schema migrations in order and keep existing data readable; never run destructive migrations without tests. Add restore/import regression tests for legacy data paths.
- **Changelog:** add user-facing features, fixes, security changes, or breaking changes under `## [Unreleased]` in [CHANGELOG.md](CHANGELOG.md), following the Keep a Changelog format used there.
- **Version numbers:** do not bump versions in feature PRs. Maintainers align `Cargo.toml`/`Cargo.lock`, `package.json`, `package-lock.json`, `tauri.conf.json`, and `README.md` together for releases; `scripts/verify-version-parity.mjs` checks parity.

## Pull Requests

1. Fork the repository and branch from `main` (for example `fix/downloads-retry` or `feat/library-filter`).
2. Use [Conventional Commit](https://www.conventionalcommits.org/) style subjects where practical (`fix(downloads): ...`, `test(media): ...`, `docs(readme): ...`).
3. Open the PR against `main` and fill in the repository PR template:
   - **Summary** — what changed and which issue it resolves (`Closes #<issue>`).
   - **Verification** — the checks and tests you ran after the final edit.
   - **Checklist** — CHANGELOG updated (or why no entry applies) and applicable checks executed.
4. Keep each PR focused. Split unrelated changes into separate PRs.
5. Ensure CI is green. Required checks are **Build & Test** on Windows, macOS, and Linux, **MSRV (Rust 1.95.0)**, **Dependency Security Audit**, and **CodeQL**; the branch must be up to date with `main` before merging.
6. Address review comments with new commits (or ask if you prefer squashing). Maintainers merge when the review and required checks pass.

## Release Process (Maintainers)

1. Update the version in all workspace manifests, `Cargo.lock`, `apps/desktop/package.json`, `package-lock.json`, `apps/desktop/src-tauri/tauri.conf.json`, and the README version badge + `What's New in v<version>` heading.
2. Update `CHANGELOG.md` and tag `vX.Y.Z` on a commit reachable from `main`.
3. Pushing the tag triggers `.github/workflows/release.yml`: preflight (versions, signing key, updater pubkey), 3-OS verification, installer builds with signed updater artifacts, and publishing behind the protected `release` environment approval.

## License

By contributing, you agree that your contributions are licensed under the **GNU General Public License v3.0 only (`GPL-3.0-only`)**, matching [LICENSE](LICENSE). No separate contributor license agreement is required.
