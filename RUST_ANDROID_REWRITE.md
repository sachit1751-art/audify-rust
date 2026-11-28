# Audify Rust rewrite â€” architecture and execution plan

## Objective

Rebuild the Android Audify application in Rust while preserving the existing app's screens, visual design, interactions, playback behaviour, data, and integrations. The Kotlin application is the behavioural and visual reference. It remains intact until the Rust replacement reaches verified feature parity.

## Repository boundaries

- The Rust workspace is at the root of this copied repository: `Cargo.toml` and `crates/`.
- `D:\New folder\Audify` is the only rewrite target. Do not modify the original `D:\Audify` checkout.
- `desktop/` is the existing GPUI desktop application and is a source of reusable Rust domain/audio logic only; do not repurpose its desktop UI.
- `core/app`, `shared`, `sharedUi`, `platforms/tv`, and `platforms/wearos` are parity references. Do not delete them before parity and migration are verified.

## Architecture

- `crates/audify-core`: provider-neutral domain types, queue, library contracts, lyrics timeline, playback state, and the typed tab/route/detail navigation stack.
- `crates/audify-audio`: Symphonia decoding, lock-free PCM handoff, CPAL host output, Android AAudio output.
- `crates/audify-playback`: queue-to-engine orchestration and local source mapping.
- `crates/audify-storage`: SQLite persistence for library metadata, playlists, settings, and download progress.
- `crates/audify-app`: Rust-owned Slint Android UI shell and public access to the Rust navigation/playback session. The current UI is a prototype and is not yet a visual/feature port of the existing Compose UI.

Android audio uses AAudio directly through a narrow Rust FFI adapter (API 26+). This avoids a Kotlin playback implementation. Android lifecycle, audio focus, MediaSession/notification controls, file-picker access, and foreground-service integration still need Rust-native/platform adapter implementations.

## Non-negotiable parity requirements

1. Preserve the existing visual layout, navigation, themes, typography, player surfaces, animations, settings, accessibility, and responsive behaviour. No simplified substitute UI is accepted as the final app.
2. Preserve user data: Room entities/migrations, playlists, queue, library metadata, settings, downloads, provider sessions, and offline data.
3. Preserve production package ID `com.music.audify` and signing identity for in-place upgrades. Use a distinct development package until the release signing identity is validated.
4. Preserve background playback, MediaSession/MediaLibraryService, notifications, Bluetooth/media buttons, audio focus, audio routing, lifecycle and interruption recovery.
5. Preserve all current providers, authentication flows, stream resolution, lyrics, downloads, EQ/DSP, gapless playback, crossfade, bit-perfect/USB, casting, widgets, Auto, Listen Together, TV and Wear OS.
6. Validate arm64-v8a first, then armeabi-v7a and x86_64. Check native libraries for 16 KB page-size compatibility.
7. Kotlin reference code stays until each replacement feature passes parity tests and device acceptance checks.

## Current progress - 2026-11-28

- Rust workspace moved to repository root. The copied repository is the Rust rewrite; there is no permanent nested `android-rust/` project.
- `audify-core`: playback state, occurrence-aware queue, provider-neutral library/search, lyrics timing/offset/speed. 13 tests pass.
- `audify-storage`: SQLite schema v1 for tracks, ordered playlist entries, settings and download-progress metadata. Playlist creation, insertion, removal and deletion are implemented. 3 tests pass.
- `audify-audio`: local-file Symphonia decoding for MP3, AAC, FLAC, Ogg/Vorbis, WAV/PCM; lock-free SPSC PCM buffer; pause/resume/stop state; sample-rate conversion; CPAL host backend behind `cpal-output`; Android AAudio low-latency float output via Rust FFI. 3 tests pass, including decoding a generated PCM WAV packet and checking resampling duration.
- `audify-playback`: maps queue occurrences to local-file paths and coordinates play, next, pause, resume, stop and removal. 3 tests pass.
- `audify-core/navigation`: ports the existing `AppNavigator` semantics: typed tabs/routes, detail-stack interleaving, route identity, push/reset/clear, back ordering, and route rebasing when detail pages disappear. 5 tests pass.
- All portable crates: 27/27 unit tests pass offline.
- `audify-audio` successfully cross-compiles for Android arm64-v8a, armeabi-v7a and x86_64 with NDK 28.2.13676358 and API 26 linker targets. This is a library compile, not an APK or device playback verification.
- `audify-app` currently has only a Slint prototype screen. The existing Compose UI has not yet been ported screen-for-screen.
- Storage is not yet wired to app startup/UI. The audio engine is not yet wired to the real player screen, Android file picker, Android audio focus, MediaSession, or background service.
- Slint Android dependency resolution is still blocked by unavailable crates.io packages (previous offline failure: `android-properties`; online transfers stalled). Consequently the Slint app has not compiled and no APK exists.
- No physical ADB device was connected during this checkpoint. Android output has not been heard or tested on a phone.

## Next implementation sequence

1. Bind the ported Rust `AppNavigator` to the Slint shell, then port the actual app shell, floating navigation, mini player and player overlay from `MainActivity.kt` and existing Compose components. Preserve visual measurements and interaction states.
2. Wire Rust library/storage into startup, scan local media through Android Storage Access Framework, and restore existing data compatibly.
3. Connect the Rust player UI to `PlaybackSession`; add seeking, metadata, artwork, queue controls, repeat/shuffle, and full decoder/codec parity.
4. Implement Android audio focus, lifecycle, foreground playback service, MediaSession/MediaLibrary, notification actions, Bluetooth/media buttons, and interruption recovery in Rust/native adapters.
5. Port provider resolution/authentication, lyrics, downloads, DSP/EQ, gapless/crossfade, bit-perfect output, Cast, widgets, Auto, Listen Together, and other integrations.
6. Build/install on device, compare every screen and feature with the Kotlin reference, validate data migration and upgrade signing, then produce release APKs.

## Working rules

- Work only in `D:\New folder\Audify`.
- Keep the existing Kotlin application intact as the reference until parity is proven.
- Run formatting, portable tests, relevant Android target checks, and whitespace checks before each checkpoint.
- Commit and push only green, independently useful milestones. Record build limitations honestly; never label a library cross-compile as an APK/device test.
