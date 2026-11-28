# Audify Rust rewrite

## Objective

Rebuild the Android Audify application in Rust while preserving its existing screens, visual design, interactions, playback behaviour, data and integrations. The original Android implementation is a reference only and remains intact until Rust parity is verified.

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
- `audify-app`: Slint Android NativeActivity entry point. The current screen remains a minimal prototype and is not yet an Audify UI port.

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

- Root Rust workspace and six crates exist. The copied repository is the rewrite target.
- `audify-core`: track/library identity, occurrence-aware queue, navigation and synchronized lyrics timeline.
- `audify-audio`: Symphonia decoding for MP3, AAC, FLAC, Ogg/Vorbis, WAV/PCM; SPSC PCM ring buffer; CPAL output feature; Android AAudio output. Playback elapsed time now counts samples consumed by the output callback rather than samples merely decoded into the buffer.
- `audify-playback`: local queue occurrence-to-file mapping, play/pause/resume/stop, previous/next, repeat Off/One/All and shuffle with original-order restoration.
- `audify-runtime`: UI-thread application controller owning database, navigation and playback; view-state snapshots, tab/route/back actions, favorite toggles, case-insensitive local catalogue search, search history, playlists, queue, restored current-track/position display, persisted repeat/shuffle and the synchronized lyrics timeline with persisted offset/speed controls.
- `audify-storage`: SQLite tracks, artwork URLs, Room provider metadata, playlists, settings, downloads, favorites, play history, entity/query search history and playback state. Rust tables are namespaced; Room v2 tables and `user_version` are preserved. Both Room v2 import and legacy Rust v1 schema upgrades have dedicated tests. Import parsers cover primitive types and string sets in `audify_settings.xml`, plus the two JSON search-history values. `open_android_app_data` targets the existing `databases/audify-library.db` path and the SharedPreferences importer reads `shared_prefs/audify_settings.xml`; the Android startup adapter is drafted but not yet compiled.
- Latest isolated portable test run: 52/52 tests passed offline across audio, core, playback, runtime and storage. The isolation excludes the Android Slint app and the provider adapter while their external dependency graphs are unresolved.
- The portable Rust stack (`audify-core`, `audify-audio`, `audify-playback`, `audify-runtime`, `audify-storage`, including bundled SQLite) cross-compiles for arm64-v8a, armeabi-v7a and x86_64 with NDK 28.2.13676358. These are library checks, not final `.so` page-size audits, APK builds or device tests.
- `audify-app` source now opens the Room-compatible database, imports legacy preferences and delegates navigation/playback state to `audify-runtime`. A Rust navigation/mini-player shell is drafted locally. This app source and Slint markup have not compiled or been pushed because the dependency graph is unavailable; no complete UI parity is claimed.
- Slint's Android backend pulls `i-slint-renderer-skia` and its bindgen/Skia dependency chain. Offline Cargo resolution currently fails because `cexpr` is missing from the local registry cache. Online crates.io and rsproxy transfers stalled/failed in this environment. Slint default features have been narrowed explicitly, but this does not remove the backend's required Skia dependency.
- The Android app has not compiled; no APK exists. `cargo-apk2`/`cargo-apk` are not installed, and no ADB device is connected. The NDK 30 folder contains installer metadata only; an installation step is open with the user. No phone playback or lifecycle validation has occurred.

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
