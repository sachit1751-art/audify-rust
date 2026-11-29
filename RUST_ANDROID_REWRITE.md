# Audify Rust rewrite

## Objective

Rebuild the Android Audify application in Rust while preserving its existing screens, visual design, interactions, playback behaviour, data and integrations. The original Android implementation is a reference only and remains intact until Rust parity is verified.

## Hard release gate — no APK before parity

**Do not build, package, publish or deliver another APK until the complete original app UI and all original integrations have been migrated to Rust and their behaviour has been validated.** The existing development APK is only a historical engineering checkpoint, not a release candidate.

The gate requires all of the following:

1. Every original screen, component, dialog, sheet, navigation flow, theme, loading/empty/error state and interaction has a Rust implementation with verified parity. No placeholder routes or inert controls remain.
2. Every original integration is migrated or has a documented, explicitly approved replacement, including playback service/MediaSession/notifications, audio focus and device routing, providers and authentication, lyrics, downloads, widgets, Quick Settings, Android Auto, Cast, Wear OS and Listen Together.
3. The shipped Android package has no dependency on the legacy Kotlin/Compose application implementation. Kotlin source may remain in this repository as read-only reference and compatibility evidence.
4. Database migration, permissions, lifecycle, background playback, device behaviour and supported Android ABIs pass the defined validation suite.

Until all four conditions are met, work is limited to Rust source, tests, static analysis and non-packaging compile checks. Do not run `cargo apk build`, Gradle APK/AAB packaging, release publishing or equivalent packaging commands.

## Repository boundaries

- Rewrite repository: `D:\New folder\Audify`.
- Original repository `D:\Audify` is read-only and must never be modified.
- The root `Cargo.toml` and `crates/` are the Rust workspace.
- `core/app`, `shared`, `sharedUi`, `platforms/tv` and `platforms/wearos` are reference implementations, not shipped Rust code.
- `desktop/` contains existing Rust domain/provider/audio code that may be reused after Android compatibility review. Its GPUI desktop UI is not the Android UI.

## Rust workspace

- `audify-core`: track identity, playback state, occurrence-aware queue, lyrics timeline, typed navigation.
- `audify-audio`: Symphonia file decoding, lock-free PCM handoff, CPAL host output, Android AAudio output.
- `audify-playback`: queue/audio orchestration, local-file source mapping, repeat and shuffle controls.
- `audify-storage`: SQLite persistence and compatibility import from the existing Room v2 database.
- `audify-app`: Slint Android NativeActivity entry point with data-backed Home/Library/Search/Explore surfaces and an Android MediaStore adapter. It is still an incomplete UI port, not full Audify parity.

## Compatibility rules

1. Existing Android Room database: `audify-library.db`, schema version 2. Do not change `PRAGMA user_version` or overwrite Room-owned tables.
2. Rust-owned tables use the `rust_` prefix. On opening the same database, import Room `songs`, `favorites`, `history`, `playlists` and `playlist_songs` once, transactionally. Existing Room tables remain intact.
3. Rust import APIs now parse the `audify_settings.xml` primitive settings, search-history JSON and add-on query JSON. Sensitive keys containing token/cookie/password/secret/credential/auth/session markers are excluded from plaintext import. The Android startup adapter still needs to read the actual preference file and invoke these APIs.
4. Preserve package ID `com.music.audify` and signing identity for upgrades only after the existing release key is verified. Use a separate development package until then.
5. Keep all Kotlin/Compose source intact as a reference. It must not be packaged into the final Rust app.
6. No feature may be marked migrated until its Rust implementation and Android behaviour are tested.

## Original app parity inventory

### Navigation

- Primary bottom tabs: Home, Explore, Library, Settings.
- Listen Together is an optional bottom-bar item that opens a route.
- Search is a header action/page, not a primary bottom tab.
- Detail/release pages interleave with pushed routes in one back stack.
- Existing Rust navigation models the typed tabs, routes, release depth, back order and reset behaviour. `Search` is represented as a route.

### Screens and components

- Home: personalized shelves, top picks, recent items, mood and podcast entry points, loading skeletons, pull-to-refresh, search and account actions.
- Explore: mood/genre catalogue grid, pull-to-refresh and error/loading states.
- Library: pinned playlists, replay, links, on-device content, artists/albums/playlists, smart playlists and configurable shelf order.
- Search: query, provider results, entity recents, query history and add-on search history.
- Player: mini-player, expanded player, artwork/backdrop, synchronized lyrics, queue, controls, audio output, equalizer, mix/loop controls and supporting sheets/dialogs.
- Settings and nested routes: account/scrobbling, sources, Wear OS, Listen Together, equalizer/presets, replay, history, Discord, Spotify, downloads, smart playlists, podcasts, moods and settings sections/choices.
- Additional app integrations include widgets, Quick Settings, Android Auto, Cast, Wear OS and Listen Together.

This inventory is a starting parity map, not proof that every component or interaction has been ported. A source-by-source checklist and screenshot/device comparison are still required.

## Current progress - 2026-11-28

- Root Rust workspace and seven crates exist. The copied repository is the rewrite target.
- `audify-core`: track/library identity, occurrence-aware queue, navigation and synchronized lyrics timeline.
- `audify-audio`: Symphonia decoding for MP3, AAC, FLAC, Ogg/Vorbis, WAV/PCM; SPSC PCM ring buffer; CPAL output feature; Android AAudio output. Playback elapsed time now counts samples consumed by the output callback rather than samples merely decoded into the buffer.
- `audify-playback`: local queue occurrence-to-file mapping, play/pause/resume/stop, previous/next, repeat Off/One/All and shuffle with original-order restoration.
- `audify-providers`: provider registry and Subsonic REST adapter for search, stream resolution and cover-art resolution. Credential material is held in memory only; protected credential persistence and a configuration screen are not implemented.
- `audify-runtime`: UI-thread application controller owning database, navigation, provider registry and playback; view-state snapshots, tab/route/back actions, favorite toggles, case-insensitive local catalogue search, provider search/stream/artwork dispatch, search history, playlists, queue, restored current-track/position display, persisted repeat/shuffle and the synchronized lyrics timeline with persisted offset/speed controls.
- `audify-storage`: SQLite tracks, artwork URLs, Room provider metadata, playlists, settings, downloads, favorites, play history, entity/query search history and playback state. Rust tables are namespaced; Room v2 tables and `user_version` are preserved. Both Room v2 import and legacy Rust v1 schema upgrades have dedicated tests. Import parsers cover primitive types and string sets in `audify_settings.xml`, plus the two JSON search-history values. `open_android_app_data` targets the existing `databases/audify-library.db` path and the SharedPreferences importer reads `shared_prefs/audify_settings.xml`. Stable local `content://` media sources now have a separate Rust-owned table and round-trip validation.
- Latest full workspace test run: 61/61 portable unit tests passed offline across audio, core, playback, providers, runtime and storage. The app crate currently has no unit tests. `cargo fmt --all -- --check` and `git diff --check` pass.
- Android application `cargo check` passes for arm64-v8a and x86_64 with the installed NDK 28.2.13676358 and the required Skia renderer. The armeabi-v7a app check previously failed because the matching Skia prebuilt was unavailable (HTTP 404); Skia's source-build fallback then hit a Windows symlink privilege error while unpacking fontations. The pending NDK r30 request remains open and has not been installed or marked complete.
- A full optimized arm64 APK now builds with `cargo apk build --release --target aarch64-linux-android` using NDK 28.2.13676358. Cargo successfully downloaded and compiled the previously missing Slint/Skia dependencies (`const-field-offset`, `android-properties`, `scoped-tls-hkt`) without changing the renderer. The generated artifact is `target/release/apk/Audify.apk` (about 9.3 MB), package `com.music.audify`, version `0.1.0`, min SDK 26 and target SDK 35. `apksigner` v2/v3 signature verification and `zipalign -c -P 16` pass. The embedded ELF is arm64 and all LOAD segments are 16 KiB aligned.
- The APK is currently signed with the local Android debug keystore, not the original Audify release key. It is a development install artifact only and cannot be assumed to update an existing signed Audify installation. Do not uninstall an existing app or overwrite user data to test it. ADB currently reports no connected devices, so installation, launch, audio output and lifecycle remain unverified.
- `audify-app` opens the Room-compatible database, imports legacy preferences and delegates navigation/playback state to `audify-runtime`. Its data-backed surfaces include persisted Home/Library/Search/Explore content, favorites, recent history, provider status, navigation and mini-player; a first functional Now Playing route exposes play/pause, previous/next, repeat, shuffle, Queue and Lyrics navigation. Queue and timestamped lyric rows are bound to runtime state, with the active lyric highlighted. Android requests audio-read permission, queries MediaStore, persists metadata plus stable content URIs, opens those URIs as detached file descriptors and hands them to Symphonia for local playback. Host and Android arm64 app checks pass offline. Limitations remain: previous/next only work when the playback session has valid local sources for those queue entries; no seek bar, audio speed/EQ controls, provider setup UI, actual lyrics fetch, artwork loading, SAF picker, async/reconciled MediaStore scan, full playlist/settings/dialog/sheet screens, or Android background service is integrated. This remains far from screen-for-screen Compose parity.
- The earlier missing-`cexpr` dependency failure is resolved: crates.io downloads completed and `Cargo.lock` pins the dependency graph. The Skia Android renderer remains enabled; no renderer was substituted or disabled. The APK build uses the already installed NDK 28.2; the separate NDK r30 installation request remains a user-owned pending step and is not required to continue independent Rust work.
- `cargo-apk` is installed and the APK packaging path is working for arm64. No device is currently connected. No phone playback, permission-flow, background-service or lifecycle validation has occurred.

## Remaining implementation sequence

1. Port the actual Compose app shell and all screens/components into Rust, starting with the original Home/Explore/Library/Search and bottom-bar/player layouts. Match design tokens, spacing, typography, themes, transitions and responsive behaviour from source and screenshots.
2. Verify the Android database startup/import adapter; add SAF/media indexing, artwork/cache and offline file handling.
3. Complete the audio engine: accurate seek, speed, volume/EQ/DSP, robust codec handling, gapless/crossfade and device routing. Wire playback events to the runtime, queue advancement and persisted state.
4. Implement Rust-native Android lifecycle/service adapters: foreground playback, MediaSession/MediaLibrary, notification and lock-screen actions, audio focus, interruptions, headset/Bluetooth, permissions and SAF. Avoid a parallel Kotlin implementation.
5. Migrate every provider, authentication/session compatibility, stream resolution, metadata, lyrics, downloads, cache, Cast, widgets, Auto, Wear and Listen Together.
6. Recover reproducible Cargo dependency resolution, build all supported ABIs, package a NativeActivity APK, install on a connected device and compare screen/feature behaviour.
7. Validate migration from a real Room v2 database copy, upgrade signing, 16 KB page-size compatibility, crash-free background playback and all required integration tests before release.

## Verification and checkpoint rules

- Run `cargo fmt --all -- --check`, portable workspace tests, relevant Android target checks and `git diff --check` before each checkpoint.
- If app dependency resolution blocks workspace Cargo commands, isolate portable crates for tests without changing the committed workspace membership.
- Do not claim an individual crate cross-compile is an APK build or device test.
- Commit and push only coherent, tested milestones to `origin/main`.
- Keep upstream license files and third-party notices.
