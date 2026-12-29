# Repository Guidelines

## Project Overview

Kestrel is a local-first, capability-aware Linux desktop utility host written in Rust with GTK4/libadwaita. It provides one window for system monitoring, audio, clipboard, and desktop integrations while preserving the existing desktop environment.

- Wayland is primary; X11 is a compatibility path.
- The normal application window is always available. Tray/SNI and global shortcuts are optional enhancements, never the only entry point.
- Support is per capability, not a blanket Linux claim. Keep unavailable features visible with status, evidence, and remediation.
- Run as an unprivileged graphical-session user. Do not add root daemons, setuid helpers, silent privilege escalation, or broad input-device access.
- `docs/REQUIREMENTS.md` defines product/security boundaries; `docs/ARCHITECTURE.md` defines implementation boundaries. Phase 0 feasibility evidence is recorded in closed issues #2–#8.

## Architecture & Data Flow

The workspace has four production packages with one-way dependency flow, plus
`apps/kestrel-record`, the GStreamer recording helper that the app starts on
demand:

```text
apps/kestrel -> kestrel-services -> kestrel-platform -> kestrel-core
       |               |                   |                |
   GTK shell      policy/state       Linux adapters    domain contracts

apps/kestrel-record -> kestrel-platform
```

The app and services also depend directly on lower layers where needed. Preserve these responsibilities:

- `crates/kestrel-core`: portable models and validation. No GTK, D-Bus, Linux I/O, or runtime policy.
- `crates/kestrel-platform`: read-only capability probes and narrow Linux adapters for PulseAudio, clipboard/logind, `/proc`, and `/sys`. No widgets or product enablement policy.
- `crates/kestrel-services`: feature lifecycle, commands, bounded state, sampling/retention policy, and backend-generic orchestration.
- `apps/kestrel`: composition root, XDG configuration, GTK event loop, view models, window rendering, and optional SNI integration.

Startup flow:

1. `main.rs` loads `$XDG_CONFIG_HOME/kestrel/config.toml` (or `$HOME/.config/kestrel/config.toml).
2. `ApplicationRuntime` registers stable feature descriptors and runs non-interactive probes.
3. `FeatureRegistry` retains every feature and starts only entries that are enabled and `Supported`/`Limited`.
4. Services publish owned snapshots; `view_model/` converts registry/config state into presentation data; `window/` renders it.

Command flow is typed UI/tray command -> enablement/capability validation -> service -> platform adapter -> structured result/snapshot. Permission denial and missing dependencies are normal states, not process failures.

Stable namespaced feature IDs such as `audio.mixer`, `clipboard.history`, and `system.monitor` join configuration, probes, registry state, services, and UI. Changing an ID requires a configuration migration. A probe report whose ID differs from its `FeatureSpec` is a hard registry error.

Service lifecycle is `register -> probe -> configure -> start -> publish/refresh -> stop`. Stop must deterministically release threads, subscriptions, clipboard ownership, and platform resources. Registry `running` indicates lifecycle gating; use the service snapshot/error for actual resource state.

## Key Directories

- `apps/kestrel/src/`: executable shell and app composition. New end-to-end features usually touch one feature module each under `runtime/`, `view_model/`, `window/`, and `controller/` (plus a `window/settings/` group on the feature's sidebar page when it has settings).
- `apps/kestrel-record/src/`: the GStreamer helper, its pipelines, and its request loop.
- `crates/kestrel-core/src/`: cross-layer vocabulary, capability reports, feature specs, configuration models, and non-I/O validation.
- `crates/kestrel-platform/src/`: concrete Linux probes/adapters, one module per feature.
- `crates/kestrel-services/src/`: feature policy, state, commands, snapshots, and lifecycle, one module per feature.
- `crates/kestrel-services/tests/`: production-backend integration tests; currently clipboard lifecycle only.
- `scripts/`: packaging automation (the AppImage builder), the clipboard clean-session QA runner, the layer-shell smoke check, and the no-GStreamer startup smoke check.
- `data/`: desktop metadata and icons used by packaging, and `release-notes.toml`, the upcoming release's notes that Overview offers after an update. A user-visible change adds a one-sentence entry tagged with its feature ID (or `kestrel` for app-wide changes); the file is cleared after each release, so it only ever holds one release.
- `docs/`: user documentation (`features.md`, `privacy.md`, `configuration.md`, `development.md`), plus the product requirements and architecture contracts. `README.md` stays a short landing page; feature detail goes in `docs/features.md`.
- `packaging/aur/`: the AUR package, installed as `kestrel-desktop` because the AUR name `kestrel` is an unrelated package; the PKGBUILD builds and installs both `kestrel` and `kestrel-record`, and `.SRCINFO` is generated from it.
- `packaging/flatpak/`: the GNOME 50 Flatpak manifest with its per-permission comments, and `cargo-sources.json`, generated from `Cargo.lock` by `scripts/flatpak-sources.sh`; `scripts/flatpak-build.sh` builds the checkout into a bundle.

## Development Commands

Run from the repository root:

```bash
cargo run -p kestrel
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build --workspace --all-targets
cargo test --workspace --all-targets
```

Debug builds run as `io.github.kamleshkc2002.Kestrel.Devel` ("Kestrel (Development)") with `kestrel-devel` config/data folders (`kestrel_core::DEVELOPMENT_BUILD`), so `cargo run` never forwards to or shares state with the user's installed release. `bash scripts/install-local.sh` installs a release build from the checkout to `~/.local`.

Focused examples filter the workspace run rather than selecting a package, so dependencies build with the same features as CI and the shipped app (`cargo test -p <crate>` resolves features for that crate alone, which can change what a dependency compiles to):

```bash
cargo test --workspace --all-targets clipboard::
cargo test --workspace --all-targets clipboard::tests::stop_releases_owned_selection_and_joins_worker -- --exact
```

AppImage preview:

```bash
bash scripts/build-appimage.sh 0.1.0
ARCH=aarch64 bash scripts/build-appimage.sh 0.1.0
```

The packaging script performs a locked release build and writes `dist/Kestrel-<version>-<arch>.AppImage` plus its SHA-256 file.

## Code Conventions & Common Patterns

- Rust 2021 syntax; `rustfmt.toml` uses the 2024 style edition, Unix newlines, and default small-item heuristics.
- `snake_case` modules/functions, `UpperCamelCase` types/traits/enums, and exported `FEATURE_ID` constants for stable namespaced IDs.
- Use typed command/result/error enums, not string dispatch or formatted-error matching. Recoverable platform absence belongs in `CapabilityReport`, `Metric::Unavailable`, warnings, or typed errors—not panics.
- Reserve `expect` for asserted built-in invariants. Convert user, configuration, and platform failures with `Result`, `Option`, `map_err`, or feature-level diagnostics.
- Validate policy at constructors/boundaries. Use checked or saturating arithmetic for kernel counters and rates.
- Keep probes read-only and non-interactive. Separate discovery from actions; probes must not open consent UI, mutate configuration, or acquire long-lived resources.
- Dependency injection uses narrow traits: `CapabilityProbe`, `AudioBackend`, `SystemMonitorSource`, `ClipboardBackend`, and `PrivacyEventSource`. Tests use small deterministic fakes, not a mocking framework.
- There is no Tokio/async-std runtime. GTK uses GLib local futures; blocking platform work uses named OS threads and channels. GTK-only state uses `Rc`/`RefCell`/`Cell`; cross-thread runtime state uses `Arc<Mutex<_>>`.
- Pass owned snapshots/view models across boundaries. Keep live backend handles private to their service/runtime owner; widgets must not own service resources.
- Configuration failures are isolated: a malformed feature setting emits a warning and disables/ignores only that feature rather than blocking unrelated startup.
- Privacy is structural: capability evidence is sanitized; clipboard content is bounded, memory-only, zeroized, and never exposed in public snapshots. Preserve lock/sleep/stop wipe behavior and `clear_if_matches` ownership checks.
- Log through the `log` macros, with a feature ID as the target where one applies (`log::warn!(target: "audio.mixer", ...)`). Info and above are for warnings, errors, and lifecycle events; detail goes to `debug!`. Never pass clipboard, snippet, or note text, OCR or QR results, queries, window titles, command lines, or environments to a log call; the logger only scrubs home paths and network addresses.
- Repository files, Markdown included, never contain commit SHAs, PR links, or the names of external products used as feature references; describe scope, decisions, and audits in Kestrel's own terms. Commit messages, issues, and PRs follow the same rule for external reference products.

## Important Files

- `apps/kestrel/src/main.rs`: executable entry and process startup only: configuration loading and logging installation, single-instance and command-line handling, app scope, startup autostart, and starting GTK.
- `apps/kestrel/src/controller/`: the GTK controller split by feature, mirroring `runtime/`. `mod.rs` holds the shared `ApplicationController` and `ControllerState`, presenting, close handling, and action/channel dispatch; `tick.rs` the deferred-read tick and its pacing, `handoff.rs` the paste and snippet-insert handoff, and `tests.rs` their shared tests. Each feature file (`shelf.rs`, `scratchpad.rs`, `recording.rs`, `keep_awake.rs`, `overlay.rs`, `quick_panel.rs`, `processes.rs`, `audio.rs`, `snippets.rs`, `capture.rs`, `screen_tools.rs`, `clipboard.rs`, `url_cleanup.rs`, `updates.rs`, `monitor.rs`, `speed_test.rs`, `command_bar.rs`, `features.rs`, `settings.rs`, `logging.rs`, and `desktop_entry.rs`) holds that feature's `impl ControllerState` block, an `impl ApplicationController` block when the feature has GTK-side behaviour, its operation enum when it needs one (`ShelfOperation`), a `dispatch` for each nested command group (`ApplicationCommand::Shelf(ShelfCommand)`, matched exhaustively), and its tests.
- `apps/kestrel/src/runtime/`: authoritative feature composition, concrete backends, enablement, and runtime operations. `mod.rs` holds `ApplicationRuntime`, construction, configuration, presets, and resource reconciliation; each feature module (`audio.rs`, `capture.rs`, `clipboard.rs`, …) adds that feature's `impl ApplicationRuntime` block and tests; `probes.rs` holds the runtime-owned capability probes and `lifecycle.rs` the feature lifecycle log events.
- `apps/kestrel/src/config/`: configuration loading and saving with per-feature warning isolation. `mod.rs` holds load, save, import, export, and version dispatch; `paths.rs` the XDG paths; `migrate.rs` schema migration; `fields.rs` the `Section` reader every parser uses, so a new key is one `read`/`in_range` call with its warning text; one file per settings section (`audio.rs`, `capture.rs`, `clipboard.rs`, …) with its tests.
- `apps/kestrel/src/view_model/`: domain/service state to owned presentation state. `mod.rs` holds `ApplicationViewModel` and re-exports every view model, one file per feature (`audio.rs`, `monitor.rs`, `clipboard.rs`, …), and `features.rs` for feature-hub, capability, and quick-toggle presentation.
- `apps/kestrel/src/window/`: GTK rendering; no service ownership. `mod.rs` holds `WindowView`, the sidebar pages (`SidebarPage`), the shared sidebar search, and page assembly; one file per panel (`audio.rs`, `capture.rs`, `clipboard.rs`, …), `widgets.rs` for shared row/dialog helpers, and `settings/` for each page's settings groups. Settings groups return their rows and keywords (`FilterRows`) for the one search handler.
- `apps/kestrel/src/status_notifier.rs`: optional SNI adapter and fallback capability report.
- `apps/kestrel/src/logging.rs`: the process file logger behind the `log` facade, with daily and size rotation, retention pruning, and home-path and address scrubbing; installed once in `main.rs`.
- `crates/kestrel-core/src/lib.rs`: shared capability/configuration contracts and feature-ID validation.
- `crates/kestrel-services/src/lib.rs`: `FeatureRegistry`, registration invariants, lifecycle transitions.
- `crates/kestrel-platform/src/lib.rs`: platform boundary and `CapabilityProbe` seam.
- `Cargo.toml`: root workspace membership.
- `rust-toolchain.toml`, `rustfmt.toml`: pinned compiler/components and formatting policy.
- `.github/workflows/ci.yml`: canonical lint, build, test, idle-cost, recovery, and clean-session checks. `Lint`, `Quality and test`, `Idle cost`, and `Recovery checks` run in parallel, each with the dependencies it needs; `Quality and test` is the required build-and-test check.
- `.github/workflows/appimage.yml`: desktop metadata validation, packaging inspection, and Xvfb startup smoke test. It also builds on `main` pushes to fill the GTK stack and Rust caches, and only a release tag signs, uploads, and publishes.
- `.github/workflows/aur.yml`: builds the Arch package that users build with `makepkg` (not published to the AUR) in an Arch container, checks the packaged files and generated metadata, and runs namcap.
- `.github/workflows/flatpak.yml`: checks that `cargo-sources.json` matches `Cargo.lock`, builds the Flatpak bundle in the Flathub builder container, runs the manifest and AppStream lints, and starts the installed bundle headless; a `main` push on the same paths fills the flatpak-builder state cache.
- `.github/workflows/pr-evidence.yml`, `scripts/check-pr-evidence.py`, `.github/pull_request_template.md`: every pull request description has a `## Testing` section saying what was run and seen, and a `## Screenshots` section with an image for new or rearranged UI; the check flags `window/`, `view_model/`, `main.rs`, `controller/`, `status_notifier.rs`, `layer_shell.rs`, `data/icons/`, and CSS changes. The `no-screenshot-needed` label waives the image for smaller visible changes (wording, a value's format, a control's state) and for changes whose screenshot needs hardware, audio, or session setup out of proportion to them; the Testing section then states what was seen.
- `scripts/build-appimage.sh`: release artifact construction.
- `apps/kestrel/build.rs`, `apps/kestrel/src/layer_shell.rs`: optional gtk4-layer-shell link and the FFI shim behind the `kestrel_layer_shell` cfg.
- `scripts/layer-shell-smoke.sh`: opens the command bar on a private headless Sway and requires a layer-shell surface.

## Runtime/Tooling Preferences

- Required Rust toolchain: **1.98.0**, minimal profile, with `rustfmt` and `clippy`. Use Cargo; there is no Node/Bun package manager.
- Native compile/link prerequisites include GTK4, libadwaita, and libpulse development packages. CI installs `libadwaita-1-dev libgtk-4-dev libpulse-dev`.
- gtk4-layer-shell is optional: `build.rs` links it when pkg-config finds `gtk4-layer-shell-0`. CI and the AppImage build it from source (v1.3.0) and set `KESTREL_LAYER_SHELL=required`; `KESTREL_LAYER_SHELL=off` skips it, and the `Lint` job lints both builds. A binary linked against it needs the library at run time.
- Prefer standard portals/documented D-Bus APIs, then supported native user-session APIs, then bounded executable adapters with resolved paths, timeouts, bounded output, and structured errors.
- Never infer support solely from desktop/compositor/session names. Report observed backend evidence and remediation.
- Prefer event signals for D-Bus/PipeWire services and bounded configurable polling for `/proc`, `/sys`, and hardware.
- AppImage CI runs in an Ubuntu 22.04 container (glibc 2.35) so the artifact starts on Ubuntu 22.04, Linux Mint 21, and Debian 12; it builds the pinned GTK stack from source, validates `data/io.github.kamleshkc2002.Kestrel.desktop`, inspects bundled libraries/assets (including gtk4-layer-shell) and every ELF's glibc requirement, verifies checksums, checks layer-shell placement under headless Sway, and smoke-starts the artifact under Xvfb.
- CI caches dependency builds: `Swatinem/rust-cache` per job and the built GTK stack, the flatpak-builder state, all with `save-if: ${{ github.ref == 'refs/heads/main' }}`, so only `main` writes and pull requests restore. A job whose compiler flags differ (layer-shell on or off, debug versus release, container versus host) gets its own `shared-key`. `.github/actions/linux-gtk-deps` installs the shared toolchain and GTK stack for `ci.yml` jobs; a job adds its own packages through its `packages` input. Keep `CARGO_HOME` outside the checkout: the cache action keeps only packages whose manifest path is outside the workspace root, so a registry inside it makes every dependency look like a workspace crate and the save strips it.

## Testing & QA

- Tests use Rust's built-in `#[test]` harness. Most live beside code in `#[cfg(test)]` modules; use snake-case behavioral names such as `counter_resets_produce_missing_rates_instead_of_underflow`.
- Assert observable contracts: capability status, lifecycle transitions, snapshots, boundaries, privacy/redaction, cleanup, and real errors. Avoid tests of field forwarding, mock plumbing, or incidental text.
- Cover new code by extending or adjusting an existing test of the same behaviour (a new table case, an extra assertion, a wider fixture) before adding a test; add a new test only when none fits.
- Use trait fakes, queued deterministic samples, and `tempfile::TempDir` for `/proc`/`/sys` fixtures. Explicitly stop threaded services so workers join.
- Ordinary tests must tolerate unavailable desktop, audio, clipboard, and logind services. Do not assume a particular session backend.
- A test that returns early because a tool is missing (Xvfb, dbus-daemon, GStreamer, a PulseAudio server, gnome-keyring-daemon) reports it through `kestrel_platform::test_support::skip(reason)`, which prints `skipping: <reason>` and counts as passed. With `KESTREL_REQUIRE_TEST_TOOLS=1`, as `Quality and test` sets, it fails instead, so CI never passes a test that did not run. When checking a change that such a test covers locally, confirm it ran with `-- --nocapture`.
- Tests never touch the user's session bus, keyring, or clipboard. Keyring tests use `kestrel_platform::test_support::PrivateKeyring`, a throwaway `gnome-keyring-daemon` on a private bus, and connect with `SecretServiceKeyStore::connect_to`.
- `cargo test --workspace --all-targets` does not prove production clipboard ownership lifecycle; that integration test is environment-gated.
- `Quality and test` runs the suite with `cargo nextest` and the `ci` profile in `.config/nextest.toml` (per-test timeouts, leak checks, JUnit output, and a one-at-a-time group for the live X11 tests); the plain `cargo test --workspace --all-targets` command above still works locally.
- Run isolated clipboard QA with:

```bash
KESTREL_REQUIRE_CLEAN_SESSION=1 bash scripts/clipboard-clean-session.sh
```

This requires Xvfb and Sway. It creates fresh X11 (Xvfb on a free display) and headless Wayland sessions and never touches the user's live clipboard.
- GUI/package changes require the actual AppImage Xvfb startup scenario from `.github/workflows/appimage.yml`, not only unit tests.
- Floating-surface placement changes require `bash scripts/layer-shell-smoke.sh <kestrel-binary>` against a build linked with gtk4-layer-shell (`SWAY_FLAGS=--unsupported-gpu` on NVIDIA hosts).
- Pull request descriptions follow `.github/pull_request_template.md`; the PR evidence check fails without a filled `## Testing` section, or for window changes without a screenshot or the `no-screenshot-needed` label.
