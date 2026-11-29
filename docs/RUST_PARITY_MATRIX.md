# Rust Rewrite — Feature-Parity Matrix

This document is the release checklist for the Rust-only rewrite in this repository. The legacy Kotlin/Compose implementation is the behavioural and visual reference; it must remain unchanged until parity is proven.

## Release policy

**No APK, AAB, installer, release asset, or app-store package may be built or published until every applicable item below is implemented in Rust and validated.** A successful Rust compile or a development APK from an earlier checkpoint does not establish feature parity.

The Rust package must not depend on the legacy Kotlin/Compose application implementation. Platform glue may use Android system APIs only where necessary, but app behaviour and product logic must be Rust-owned. Any unavoidable platform shim must be narrow, documented, and covered by tests.

## Repository inventory (2026-11-29)

| Area | Legacy source inventory | Rust inventory | Status |
|---|---:|---:|---|
| Android app module | 4 Kotlin/Java files under `app/src/main/java` | Rust app crate | Partial |
| Core Android app | 377 Kotlin/Java files; 102 files contain `@Composable` | 16 Rust source files across 7 crates | Incomplete |
| Shared UI | 83 Kotlin files; 66 files contain `@Composable` | One Slint UI file | Incomplete |
| Android TV | 39 Kotlin/Java files; 22 files contain `@Composable` | No TV Rust app crate | Not migrated |
| Wear OS | 16 Kotlin/Java files; 7 files contain `@Composable` | No Wear OS Rust app crate | Not migrated |
| Rust tests | — | 88 unit tests across current crates after the 2026-11-29 JioSaavn response-validation work | Partial coverage only |

Counts are source-file indicators, not feature counts. They establish why the current Rust UI is not equivalent to the original app.

## UI and navigation

Reference roots:

- `core/app/src/main/java/com/music/audify/ui/`
- `sharedUi/src/jvmSharedMain/kotlin/com/music/audify/ui/`
- `platforms/tv/src/main/java/com/music/audify/ui/tv/`
- `platforms/wearos/src/main/java/com/music/audify/wear/ui/`

| Feature group | Legacy reference | Rust status |
|---|---|---|
| Home, editorial shelves, mixes, recent/history, discovery | `sharedUi/.../ui/screens/` | Partial; basic recent list only |
| Explore, search, paging, source discovery | `sharedUi/.../ui/screens/` and core search/source packages | Partial; local search only |
| Library, albums, artists, playlists, folders, sorting, pinning | `sharedUi/.../ui/screens/`, `core/.../ui/screens/` | Partial; Rust Slint exposes local tracks, local artist and album collections/details with track counts and play actions, a liked-music screen, playlist create/open/rename/confirmed delete, add-to-active-playlist, occurrence-aware removal/reorder; folders, sorting, pinning, artwork, metadata aliases and original shelf layout remain open |
| Full player, mini-player, landscape player, queue editing | `sharedUi/.../ui/player/` | Partial; basic transport controls and queue listing |
| Synchronized lyrics, provider selection, offset/speed, share, translation and presentation | `sharedUi/.../ui/player/`, `core/.../data/lyrics/` | Partial; timeline model and basic text view |
| Detail routes: album, artist, playlist, podcast, release | `core/.../ui/screens/DetailScreen.kt` and related screens | Not migrated |
| Settings categories, settings search, controls and dialogs | `core/.../ui/screens/SettingsSheet.kt` | Partial: Settings tab lists the original category structure but only Downloads, Playback, and Appearance are currently exposed as working category pages. Theme mode is persisted and changes Slint light/dark surfaces; Wi-Fi-only downloads, liked-song download preferences, and crossfade-on-skip are persisted controls only. Search, choice pages, theme packs/custom themes, all remaining categories, and the underlying download/crossfade execution are not migrated |
| Account, scrobbling, profile, Discord, Spotify auth | `core/.../ui/screens/` and `core/.../auth/` | Not migrated |
| Downloads, smart playlists, podcasts, history, equalizer, replay | `core/.../ui/screens/` and feature packages | Partial: local history screen (Home entry, recent-first local 500-item list, play action); smart-playlist rule engine, SQLite persistence, legacy SharedPreferences import, create/edit rule UI (liked, artist names, added/played/not-played windows, minimum plays, sort order, result limit), pause/resume, and confirmed delete. MediaStore `DATE_ADDED` and imported provider artist JSON now feed evaluation. Missing: richer source/library candidate aggregation, remote account history, history retry/error/long-press/swipe actions, recommendations, account sync, and the other listed features |
| Listen Together rooms, invites, members and host controls | `core/.../ui/screens/ListenTogether*` | Route/model only; no functional UI or service |
| Onboarding, permissions, update and feedback flows | `core/.../ui/` and `core/.../data/` | Not migrated |
| Design system, themes, typography, artwork, motion, accessibility, localization | `sharedUi/.../ui/components/`, `theme/`, `graphics/`, `motion/` | Not migrated |
| TV navigation, focus, dialogs and screen layouts | `platforms/tv/.../ui/tv/` | Not migrated |
| Watch onboarding, now playing, catalogue and settings | `platforms/wearos/.../wear/ui/` | Not migrated |

The current Slint UI in `crates/audify-app/ui/main.slint` exposes Home, Explore, Library, local Artists/Albums collections and details, Search with local results and asynchronous JioSaavn catalogue search, History, Favorites, a partial Settings hub with Appearance/Downloads/Playback pages, Now Playing, Queue, Lyrics, local Playlist, and basic Smart Playlists surfaces. This is still only a small subset of the original UI. Route labels in Rust are not evidence that the corresponding screen exists.

## Playback and audio

Reference roots: `core/app/src/main/java/com/music/audify/playback/` and `core/app/src/main/java/com/music/audify/download/`.

| Feature | Rust status |
|---|---|
| Local file decode and basic playback state | Partial implementation |
| Queue identity, shuffle, repeat and basic transport | Core implementation; needs parity validation |
| Background playback service and process recreation | Not migrated |
| Android MediaSession, notification controls and lock-screen metadata | Not migrated |
| Audio focus, noisy-route handling, Bluetooth and output device selection | Not migrated |
| Crossfade, gapless, replay gain, DSP/equalizer and spatial processing | Not migrated or not parity-verified |
| USB/bit-perfect/exclusive output and DAC capability negotiation | Not migrated |
| Playback speed, seek, skip segments and advanced queue editing | Not parity-verified |
| Podcasts and long-form playback | Not migrated |

## Providers, accounts and data

Reference roots: `core/app/src/main/java/com/music/audify/data/`, `auth/`, `sources/`, `scrobbling/`, `smb/`, `webdav/`, and `download/`.

| Feature group | Rust status |
|---|---|
| Local MediaStore indexing and content URI access | Basic implementation; needs lifecycle and permission validation |
| SQLite library, favourites, history, playlists, settings and legacy import | Partial implementation; basic migration tests exist |
| YouTube/Innertube, JioSaavn and other music providers | Partial: JioSaavn Rust adapter implements catalogue search, response mapping, DES-ECB/PKCS5 media URL decryption, catalogue-confirmed 320 kbps URL selection, and stream metadata resolution. Runtime registers JioSaavn by default and Slint Search exposes asynchronous catalogue results. Stream-to-audio-engine playback is not connected yet. Subsonic remains a separate adapter. YouTube/Innertube, add-ons and remaining providers are not migrated |
| Add-on/module sources, formats, runtime execution and source management | Not migrated |
| Spotify/YouTube Music authentication and encrypted account sessions | Not migrated |
| Lyrics sources, embedded lyrics, matching and caching | Not migrated beyond timeline model |
| Downloads, offline HLS/DASH, tagging, verification and storage budgets | Not migrated |
| SMB, WebDAV, remote libraries and sync | Not migrated |
| Last.fm/ListenBrainz scrobbling and Discord presence | Not migrated |
| Artwork, Canvas, metadata, credits and caches | Not migrated |
| Backups, listening statistics, smart discovery and recommendations | Partial smart-playlist engine and local rule persistence; full statistics aggregation, recommendation ranking, backup integration, and account sync not migrated |
| OTA update checks, verification and installation handoff | Not migrated |

## Device and companion integrations

| Integration | Legacy reference | Rust status |
|---|---|---|
| Android Auto media browser/session | `core/app/src/androidTest/.../AndroidAutoMediaLibraryTest.kt` and manifest/service declarations | Not migrated |
| Cast | `core/app/src/main/java/com/music/audify/cast/` | Not migrated |
| Home-screen widgets | `core/app/src/main/java/com/music/audify/widget/` | Not migrated |
| Quick Settings tiles | Legacy manifest and tile service declarations | Not migrated |
| Wear OS companion protocol and watch playback | `platforms/wearos/` and `platforms/tv/.../wear/` | Not migrated |
| Android TV app and remote-control flows | `platforms/tv/` | Not migrated |
| Listen Together network protocol and room lifecycle | `core/.../data/listentogether/` | Not migrated |

## Definition of done

An item moves to **implemented** only when all of these are true:

1. Rust owns the feature's state, business logic and user-visible behaviour; the old Kotlin implementation is not called as a hidden fallback.
2. All original user paths, edge cases, settings, errors, loading/empty states and accessibility/localization behaviour are represented.
3. Automated tests cover core logic, persistence and failure cases; platform-specific behaviour has Android integration tests.
4. UI parity is reviewed against the original screen at phone, tablet/landscape, TV or watch form factors where applicable.
5. The migration is recorded here with exact Rust source/test paths and evidence. A route enum, label, placeholder or compile success is insufficient.

Do not remove legacy source until the relevant feature group passes this definition of done. Do not start packaging while any applicable row remains partial or not migrated.

## Migration work log

### 2026-11-29 — Local playlist persistence operations

- Implemented `AudifyDatabase::rename_playlist` in `crates/audify-storage/src/lib.rs`. Names are trimmed, empty names are rejected, and missing playlist IDs return `false`.
- Implemented `AudifyDatabase::move_playlist_track` with a transaction and ordered row rewrite. It moves one zero-based playlist occurrence, preserving duplicate track entries and their independent positions; out-of-range positions return `false` without mutation.
- Exposed both operations through `AppRuntime` in `crates/audify-runtime/src/lib.rs`.
- Added runtime and SQLite tests for rename, duplicate occurrences, reordering, invalid names, missing IDs, and out-of-range positions.
- Added the Slint Library playlist manager and playlist-detail route. The UI now exposes create, rename, confirmed delete, open, add-to-active-playlist, move up/down, and remove actions, all dispatched to `AppRuntime` and SQLite rather than local-only placeholder state.
- Validation: `cargo fmt --all`, `cargo test --workspace --offline` (67 tests), and `git diff --check` passed on Windows.
- Added `scripts/check-rust-android.ps1` to configure NDK discovery, Android API 26 C/C++ compilers, and Rust linkers consistently for ARM64, x86_64, and ARMv7 non-packaging checks. The workspace cross-check passes for `aarch64-linux-android` and `x86_64-linux-android`. `armv7-linux-androideabi` needs an additional Skia fallback build because the matching prebuilt Skia archive returns HTTP 404; its initial attempts exposed missing `ANDROID_NDK`/target C compiler variables, which are now configured by the script. No APK/AAB packaging is involved.
- Remaining parity: the local playlist flow is implemented, but the Library still lacks the original album/artist browsing, folders, sorting, pinning, shelves, and complete responsive design. All other rows above remain open until their concrete Rust implementation and validation evidence are recorded.

### 2026-11-29 — Local listening-history screen

- Added a Home-to-History navigation action and a Rust-backed History route in `crates/audify-app/ui/main.slint` and `crates/audify-app/src/lib.rs`.
- The screen renders the persisted local listening history in most-recent-first order and allows a saved local track to be played again.
- `AppRuntime::view_state` now loads the legacy local-history retention limit of 500 records. The runtime test verifies route state, ordering metadata, and play-count preservation.
- Validation: `cargo fmt --all`, `cargo test --workspace --offline` (68 tests), and `git diff --check` passed. Remote YouTube Music history, retry/error states, swipe-to-queue, and long-press actions remain explicitly incomplete.

### 2026-11-29 — Smart-playlist rules and local UI

- Ported `SmartPlaylistDefinition`, sort modes, rule validation, and deterministic evaluation into `crates/audify-core/src/smart_playlist.rs`, including liked, artist, date-added, recent-history, play-window, minimum-play, sorting, explicit additions, pause, and result-limit semantics.
- Added the independent `rust_smart_playlists` SQLite table with save/list/delete operations and a 100-definition cap. Existing regular playlists remain separate.
- Added a one-time importer for the original `audify_smart_playlists.xml` SharedPreferences payload. Rust serialization uses the original camelCase field names and uppercase sort enum values.
- Added `AppRuntime` persistence, pause/delete, evaluation, and view-state integration. Added a basic Slint screen to create a liked-tracks rule, open its generated tracks, pause/resume, and confirm deletion.
- Validation at that checkpoint: `cargo fmt --all`, `cargo test --workspace --offline` (76 tests), `cargo clippy --workspace --all-targets --offline -- -D warnings`, and `git diff --check` passed. Android workspace checks passed for `aarch64-linux-android` and `x86_64-linux-android`. At that checkpoint added-date metadata and the full legacy editor were still missing; the 2026-11-29 editor/metadata work below closes part of that gap. Recommendations and account synchronization remain incomplete.

### 2026-11-29 — Smart-playlist editor and rule metadata

- Replaced the liked-only create shortcut with an editable Rust Slint rule form. It supports liked-only, comma-separated artist matching, added/played/not-played day windows, recent-history exclusion, minimum play count, sort mode, and result limit. Editing preserves the existing pause state and explicitly included track IDs.
- Added Rust-side number parsing and persistence validation; malformed numbers and invalid rules are rejected by the existing engine/storage validation instead of being silently accepted.
- Added `local_date_added_seconds` to Rust track metadata with an in-place SQLite migration. Added a targeted migration test proving existing metadata survives the new column.
- Android MediaStore indexing now reads `DATE_ADDED` and persists it. Smart-playlist evaluation now reads that timestamp and imported `artistsJson` names, so artist and added-date rules can match local indexed tracks.
- Added storage and runtime tests for metadata persistence, migration safety, artist aliases, and date-window evaluation.
- Validation: `cargo fmt --all`, `cargo test --workspace --offline` (81 tests), `cargo clippy --workspace --all-targets --offline -- -D warnings`, and `git diff --check` passed. Android target checks are being rerun for the changed JNI scanner. MediaStore permission-denied recovery, downloaded/provider candidate aggregation, recommendation ranking, and account sync remain incomplete.

### 2026-11-29 — Favorites screen

- Added a Library entry to a dedicated Favorites route in Slint. The screen lists persisted liked tracks with play and unlike actions; changes continue to flow through the Rust runtime and SQLite store.
- Added route/back-stack coverage for Favorites.
- Validation: `cargo fmt --all`, `cargo test --workspace --offline` (77 tests), and `git diff --check` passed. Full artwork, original row gestures, sorting, and accessibility parity remain open.

### 2026-11-29 — Local artist and album browsing

- Added Library entry points for Artists and Albums, generated grouped collection rows from the persisted Rust library, and added artist/album detail routes that list matching local tracks with direct play actions.
- Collection grouping is deterministic and reports track counts; album rows retain their primary artist label. Artist matching is case-insensitive against the persisted primary artist field.
- Added a Rust UI-layer test covering grouping, ordering, artist attribution, and track counts.
- Validation: `cargo fmt --all`, `cargo test --workspace --offline` (82 tests), `cargo clippy --workspace --all-targets --offline -- -D warnings`, and `git diff --check` passed. This does not yet migrate remote catalogue detail pages, artist aliases, album artwork, shelves, folder browsing, sorting, or pinning.

### 2026-11-29 — JioSaavn provider adapter and catalogue search UI

- Added a Rust `JioSaavnProvider` using the existing provider trait and HTTP client stack. It implements `search.getResults` parsing, provider-qualified track IDs, artist/album/duration/artwork mapping, `song.getDetails`, and `StreamVariant` resolution.
- Ported JioSaavn's DES-ECB/PKCS5 media URL decryption and catalogue-confirmed `_320` rendition selection, preserving signed URL query parameters and refusing known 48/96 kbps streams as non-upgrades.
- Registered JioSaavn in the default Rust runtime and added a background-thread catalogue search action to the Slint Search screen. The UI clearly labels results as catalogue-only while stream-to-audio-engine playback remains unimplemented.
- Added unit tests for response mapping, both supported `song.getDetails` response envelopes, empty detail payloads, DES round-trip decryption, bitrate rendition selection/query preservation, invalid ciphertext, and foreign track IDs.
- Validation: `cargo fmt --all`, `cargo test --workspace --offline` (88 tests), `cargo clippy --workspace --all-targets --offline -- -D warnings`, `git diff --check`, and Android workspace checks for `aarch64-linux-android` and `x86_64-linux-android` passed. YouTube/Innertube, provider authentication, stream-to-player integration, downloads, and other sources remain open.

### 2026-11-29 — Rust-owned settings foundation and category pages

- Added a Settings tab hub and navigable Appearance, Downloads, and Playback category pages in `crates/audify-app/ui/main.slint`, wired through typed Rust navigation callbacks in `crates/audify-app/src/lib.rs`.
- Appearance's System/Light/Dark selection persists to the original `theme_mode` key and updates Slint's light/dark surface, text, and selected-surface palette. System currently uses the dark palette until Android system-appearance integration is implemented.
- Migrated the original preference keys `wifi_only_downloads`, `auto_download_liked_songs`, `download_liked_songs`, and `crossfade_on_skip` into actual persisted UI controls. These are preferences only: download scheduling/transfer and crossfade DSP are not yet connected and are explicitly not counted as implemented.
- Added `AppRuntime::get_setting` and a runtime round-trip test for the Rust-owned settings store.
- Validation: `cargo fmt --all`, `cargo test --workspace --offline` (78 tests), `cargo clippy --workspace --all-targets --offline -- -D warnings`, and `git diff --check` passed. Other original settings pages, search, theme packs, dialogs, accessibility semantics, and platform-specific behaviour remain incomplete.
