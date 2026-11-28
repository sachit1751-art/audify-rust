# Audify Rust rewrite — architecture and execution plan

## Objective

Rebuild the Android phone application with Rust-owned UI and application/domain logic. Android APK is the primary deliverable. The current Kotlin application remains the behavioral reference and must continue to build until the Rust app reaches verified feature parity.

## Repository boundaries

- `android-rust/`: new Android-first Rust workspace.
- `desktop/`: existing GPUI desktop app; do not repurpose it as the Android app.
- `core/app`, `shared`, `sharedUi`, `platforms/tv`, `platforms/wearos`: current shipped implementations and parity references. Do not delete or mass-rewrite these during the initial phases.

## Architecture decision

Use Slint 1.19.x for the Rust-owned Android UI proof of concept. Its documented Android backend uses `android-activity` and `NativeActivity` (or a subclass), supports API 26+, and can be packaged using cargo-ndk plus Gradle or cargo-apk2. Keep portable application logic in `audify-core`; isolate Android APIs behind adapters. Do not import the desktop GPUI workspace wholesale: its windowing, tray, and audio dependencies are desktop-oriented.

References:
- https://docs.slint.dev/latest/docs/slint/guide/platforms/mobile/android/
- https://docs.slint.dev/latest/docs/rust/slint/android/

## Non-negotiable compatibility requirements

1. Preserve user data: playlists, queue, library metadata, settings, downloads, provider sessions, and Room data must remain recoverable and migratable.
2. Preserve the production package ID `com.music.audify` and signing identity for an in-place upgrade. Use a distinct dev package during the prototype; never ship a conflicting package/signature.
3. Preserve background playback, MediaSession/MediaLibraryService, notification controls, Bluetooth/media buttons, audio focus, and Android lifecycle behavior.
4. Preserve supported providers and stream resolution behavior; do not assume desktop provider implementations are Android-portable.
5. Validate arm64-v8a first, then armeabi-v7a and x86_64. Check every native dependency for 16 KB page-size compatibility.
6. Keep Android TV and Wear OS as separate later platform targets; do not claim parity until built and device-tested.

## Phases and push gates

### 0 — Foundation (current)
- Create isolated Rust workspace.
- Compile the Slint UI and portable domain crate on the host.
- Establish Android NDK/SDK toolchain and produce a minimal arm64 APK.
- Verify launch on a physical Android device before expanding the architecture.

### 1 — Android shell and lifecycle
- Establish NativeActivity subclass/platform adapter strategy.
- Implement app lifecycle, permissions, file access, navigation, theme, accessibility, and crash reporting.
- Prove MediaSession/foreground playback service interoperability before porting player screens.

### 2 — Data and library
- Map current Room entities and migrations without destructive schema changes.
- Add compatibility readers/writers and migration/rollback tests.
- Port local library, playlists, search, and downloads.

### 3 — Playback engine
- Define typed media/source/queue contracts.
- Port provider resolution and decoders behind tested traits.
- Implement audio output, focus, routing, gapless, crossfade, EQ, and restoration.
- Validate long-running background playback and interruption recovery on device.

### 4 — Product features
- Port lyrics, queue, player, discovery, authentication, settings, scrobbling, casting, widgets, Auto, and Wear integrations in dependency order.
- Each feature requires parity tests and a real-device acceptance checklist.

### 5 — Release cutover
- Compare feature matrix against the Kotlin app.
- Verify package/signature upgrade path and data migration on a copy of real test data.
- Produce universal and ABI APKs, verify 16 KB alignment, install/upgrade test, and publish release notes.
- Only then consider retiring Kotlin app implementation.

## Working cadence

- Keep each milestone independently buildable and testable.
- Commit and push after a green milestone; do not push broken intermediate states.
- Before each push, run `cargo fmt --check`, Rust unit tests, Android target build, and relevant Gradle/package checks.
- Record exact commands, outcomes, APK paths, and known gaps in this document.

## Current environment snapshot

- Rust/Cargo 1.99.1 installed.
- Installed Rust targets: `aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`, and `x86_64-pc-windows-msvc`.
- Android SDK detected at `C:\Users\HP\AppData\Local\Android\Sdk`.
- Installed NDKs: 27.0.12077973, 28.2.13676358, and 30.0.16248370 (r30 installed during this session).
- Java 21 is configured.
- `ANDROID_HOME`/`ANDROID_NDK_ROOT` are not globally configured; both were set per build command.
- No ADB device is currently connected. cargo-ndk/cargo-apk2 availability has not yet been confirmed.

## Progress log

- 2026-11-28: Confirmed isolated copy path `D:\New folder\Audify`; inspected the Android app, desktop Rust workspace, product/design docs, and local build tools. Created the isolated Rust workspace, Slint UI shell, and portable playback-state model. `cargo fmt --all -- --check` passes; all 13 core tests pass when compiled directly with rustc (playback state, queue, library/search, lyric timing/offset/speed).
- Installed Android NDK `30.0.16248370`. Rust Android targets and Java 21 are already installed. No ADB device is currently connected.
- Initial foundation pushed to `https://github.com/sachit1751-art/audify-rust` on `main` (latest checkpoint `0b2c1687`).
- Slint compilation and APK generation are not yet verified: Cargo cannot download `i-slint-core` from crates.io because transfers return zero bytes / time out. Retry dependency resolution when registry access is available. No APK has been produced.

- 2026-11-28: Added provider-neutral library and stream contracts, in-memory catalogue/search, and synchronized lyrics timeline with bounded speed and signed offset. 13/13 portable core tests pass; still not wired to Android UI, persistence, providers, or audio output.

- 2026-11-28: Moved the Rust workspace to the repository root (`Cargo.toml`, `crates/`). Added `audify-storage` using SQLite schema v1 for library metadata, ordered playlists (including repeated tracks), key/value settings, and download-progress metadata. Added playlist item removal and playlist deletion. Core + storage tests: 16/16 pass offline; formatting passes. Storage is not yet wired to app startup/UI, and no APK exists.
- Slint app dependency resolution remains blocked: offline Cargo resolution reports missing `android-properties` through `android-activity`/Slint Android backend. Earlier online resolution stalled on zero-byte crates.io transfers. The app UI cannot yet be compiled and no APK can be produced until dependencies are available.
- 2026-11-28: Cross-compiled `audify-storage` for `aarch64-linux-android` using NDK 28.2.13676358; `cargo check --offline --target aarch64-linux-android -p audify-storage` passed. This validates the storage crate's arm64 Android compilation, not the app or APK. The NDK 30 directory is incomplete; NDK 27 and 28 are the usable installations.