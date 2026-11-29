# Rust Rewrite — Feature-Parity Matrix

This document is the release checklist for the Rust-only rewrite in this repository. The legacy Kotlin/Compose implementation is the behavioural and visual reference; it must remain unchanged until parity is proven.

## Release policy

**No APK, AAB, installer, release asset, or app-store package may be built or published until every applicable item below is implemented in Rust and validated.** A successful Rust compile or a development APK from an earlier checkpoint does not establish feature parity.

The Rust package must not depend on the legacy Kotlin/Compose application implementation. Platform glue may use Android system APIs only where necessary, but app behaviour and product logic must be Rust-owned. Any unavoidable platform shim must be narrow, documented, and covered by tests.

## Repository inventory (2026-11-29)

| Area | Legacy source inventory | Rust inventory | Status |
|---|---:|---:|---|
| Android app module | 4 Kotlin/Java files under `app/src/main/java` | `crates/audify-app` plus separate `platforms/android-rust` NativeActivity Gradle module and narrow MediaSession service shim | Partial |
| Core Android app | 377 Kotlin/Java files; 102 files contain `@Composable` | 27 Rust source files across 9 crates, including independent phone, TV and Wear app crates | Incomplete |
| Shared UI | 83 Kotlin files; 66 files contain `@Composable` | One Slint UI file | Incomplete |
| Android TV | 39 Kotlin/Java files; 22 files contain `@Composable` | Independent `crates/audify-tv` Slint app crate with local library/search/provider playback foundation | Partial; most original TV features remain |
| Wear OS | 16 Kotlin/Java files; 7 files contain `@Composable` | Independent `crates/audify-wear` Slint NativeActivity app plus `platforms/wearos-rust` Gradle/GMS integration | Partial; watch speaker, ambient, update and remaining screens incomplete |
| Rust tests | — | 125 unit tests across current crates; Android media-service bridge added on 2026-11-29 with cross-target and Java compile validation | Partial coverage only |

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
| Explore, search, paging, source discovery | `sharedUi/.../ui/screens/` and core search/source packages | Partial; local search plus asynchronous YouTube Music and JioSaavn catalogue search actions in `crates/audify-app/ui/main.slint` / `crates/audify-app/src/lib.rs`. Search paging, mixed result types, suggestions, and full Explore discovery are not migrated |
| Library, albums, artists, playlists, folders, sorting, pinning | `sharedUi/.../ui/screens/`, `core/.../ui/screens/` | Partial; Rust Slint exposes local tracks, local artist and album collections/details with track counts and play actions, a liked-music screen, playlist create/open/rename/confirmed delete, add-to-active-playlist, occurrence-aware removal/reorder; folders, sorting, pinning, artwork, metadata aliases and original shelf layout remain open |
| Full player, mini-player, landscape player, queue editing | `sharedUi/.../ui/player/` | Partial; basic transport controls plus a functional occurrence-aware queue editor with Play, Move Up, Move Down and Remove actions. `PlaybackSession::reorder` preserves current occurrence identity and updates the order restored after shuffle; `AppRuntime` exposes queue move/remove/play methods. JioSaavn and supported YouTube streams download to app-private `provider-cache`, enter the queue and start through the Rust Symphonia/AAudio path. Offline files can be listed, replayed and removed. This is not progressive streaming or full player/queue parity |
| Synchronized lyrics, provider selection, offset/speed, share, translation and presentation | `sharedUi/.../ui/player/`, `core/.../data/lyrics/` | Partial; `crates/audify-providers/src/lrclib.rs` implements LRCLIB exact lookup plus strict title/artist/duration search fallback and enhanced LRC parsing. `crates/audify-providers/src/lrc_red.rs` adds ISRC-safe lrc.red lookup, strict recording/version/artist/duration matching, and Apple TTML parsing with syllable-to-word timing reconstruction. `crates/audify-providers/src/youtube.rs` reads timed transcript captions first, then the exact video's unsynchronized YouTube Music Lyrics tab. The Slint Lyrics action tries LRCLIB, lrc.red, then YouTube transcript and Lyrics tab for YouTube tracks, installs results off the UI thread, and caches parsed lines/word timings in `rust_lyrics_cache` through `AppRuntime::set_lyrics_for_track`; cached results are restored offline by `restore_cached_lyrics`. Still missing provider priority sheet, automatic fetch, cache expiry/source preferences, embedded lyrics, other lyric sources, word-level UI rendering, duet/background vocal tracks, share, translation, and full presentation behavior |
| Detail routes: album, artist, playlist, podcast, release | `core/.../ui/screens/DetailScreen.kt` and related screens | Not migrated |
| Settings categories, settings search, controls and dialogs | `core/.../ui/screens/SettingsSheet.kt` | Partial: Settings tab lists the original category structure but only Downloads, Playback, and Appearance are currently exposed as working category pages. Theme mode is persisted and changes Slint light/dark surfaces; Wi-Fi-only downloads, liked-song download preferences, and crossfade-on-skip are persisted controls only. Search, choice pages, theme packs/custom themes, all remaining categories, and the underlying download/crossfade execution are not migrated |
| Account, scrobbling, profile, Discord, Spotify auth | `core/.../ui/screens/` and `core/.../auth/` | Not migrated |
| Downloads, smart playlists, podcasts, history, equalizer, replay | `core/.../ui/screens/` and feature packages | Partial: local history screen (Home entry, recent-first local 500-item list, play action); smart-playlist rule engine, SQLite persistence, legacy SharedPreferences import, create/edit rule UI (liked, artist names, added/played/not-played windows, minimum plays, sort order, result limit), pause/resume, and confirmed delete. MediaStore `DATE_ADDED` and imported provider artist JSON now feed evaluation. Download Manager lists completed provider downloads, plays cached files through `AppRuntime::play_downloaded_track`, and removes files plus SQLite records. Missing: download queue/cancel/resume, integrity verification, quotas/eviction, richer source/library candidate aggregation, remote account history, history retry/error/long-press/swipe actions, recommendations, account sync, and the other listed features |
| Listen Together rooms, invites, members and host controls | `core/.../ui/screens/ListenTogether*` | Route/model only; no functional UI or service |
| Onboarding, permissions, update and feedback flows | `core/.../ui/` and `core/.../data/` | Not migrated |
| Design system, themes, typography, artwork, motion, accessibility, localization | `sharedUi/.../ui/components/`, `theme/`, `graphics/`, `motion/` | Not migrated |
| TV navigation, focus, dialogs and screen layouts | `platforms/tv/.../ui/tv/` | Partial: independent `crates/audify-tv/ui/tv.slint` implements a 16:9 TV home, Explore, Library and Search layout with D-pad-operable standard Slint buttons, provider/local result lists and a persistent transport bar. `crates/audify-tv/src/lib.rs` binds those screens to `AppRuntime`; original TV detail pages, artist pages, playlists, podcast flows, settings, personalization, dialogs, focus-restoration rules, display refresh-rate controls and spatial audio UI remain unimplemented. D-pad behavior has not yet been device-tested |
| Watch onboarding, now playing, catalogue and settings | `platforms/wearos/.../wear/ui/` | Partial: `crates/audify-wear/ui/wear.slint` provides a round-watch-sized Now Playing screen, queue, More, audio outputs, podcast shows and episode selection. `crates/audify-wear/src/lib.rs` binds the UI to a Rust `WearSnapshot`, extrapolates the phone's playhead using its wall-clock sample and handles queue occurrence selection. `crates/audify-wear/src/protocol.rs` ports the wire paths, keys, commands, queue identity and UTF-16-length-prefixed podcast play payload. Original watch onboarding, ambient/always-on rendering, art/mesh palette, full settings, watch face icon, update UI, lyrics and device-specific crown/rotary behavior remain incomplete |

The current Slint UI in `crates/audify-app/ui/main.slint` exposes Home, Explore, Library, local Artists/Albums collections and details, Search with local results and asynchronous YouTube Music/JioSaavn catalogue search plus Play, History, Favorites, a partial Settings hub with Appearance/Downloads/Playback pages, a Download Manager with offline Play/Remove actions, Now Playing, a queue editor with occurrence-aware Play/Move/Remove, Lyrics, local Playlist, and basic Smart Playlists surfaces. This is still only a small subset of the original UI. Route labels in Rust are not evidence that the corresponding screen exists.

## Playback and audio

Reference roots: `core/app/src/main/java/com/music/audify/playback/` and `core/app/src/main/java/com/music/audify/download/`.

| Feature | Rust status |
|---|---|
| Local and remote audio decode and basic playback state | Partial: `crates/audify-audio/src/lib.rs` now accepts local files, Android content descriptors, and HTTPS streams through `HttpRangeSource` in `crates/audify-audio/src/http_range.rs`. The remote source validates HTTP 206 and `Content-Range`, exposes byte length/seeking to Symphonia, fetches bounded 1 MiB ranges, and pins subsequent requests with strong ETag/Last-Modified `If-Range` validators to prevent combining bytes from different resource versions. `AudioEngine::prepare_url` probes and opens the remote container off the UI thread into a Send `PreparedAudio`; `AudioEngine::start_prepared` creates the native output stream on its owner/UI thread, avoiding transfer of Android AAudio handles across threads. `PlaybackSession` stores remote sources by queue occurrence; `AppRuntime::play_provider_stream` adopts the prepared decoder without persisting the signed URL. Slint provider results expose separate Stream and Download actions. JioSaavn/YouTube streams can therefore enter the real Symphonia/AAudio path without first downloading the entire file. Servers without byte-range support, URL expiry/refresh during queue playback, provider-specific media headers, live endpoint playback and physical-device audio remain unverified; Download remains the offline fallback |
| Queue identity, shuffle, repeat and basic transport | Core implementation; needs parity validation |
| Background playback service and process recreation | Partial: `platforms/android-rust/src/main/java/com/music/audify/platform/RustPlaybackService.java` is a narrow Android foreground-service adapter with `START_STICKY`, notification channel and media-playback foreground type. It keeps the app process alive while the foreground service runs, while `crates/audify-app/src/lib.rs::schedule_media_session` publishes the current Rust runtime state. `crates/audify-app/src/android_media_session.rs` starts/stops the service through JNI. The audio engine and `AppRuntime` are still owned by the NativeActivity process rather than reconstructed by the service after process death/task removal; full service-owned engine recovery and lifecycle recreation remain incomplete |
| Android MediaSession, notification controls and lock-screen metadata | Partial: `RustPlaybackService.java` creates the framework `MediaSession`, publishes title/artist/album/duration/position and playback state, and provides previous/play-pause/next notification actions. MediaSession callbacks are forwarded through `Java_com_music_audify_platform_RustPlaybackService_onNativeMediaCommand` into the Rust `MediaCommand` channel in `crates/audify-app/src/android_media_session.rs`; `poll_media_commands` dispatches them to `AppRuntime`. Runtime state is refreshed every second. Notification permission is requested from Rust on Android 13+. Seek/queue metadata, artwork, process recreation and real lock-screen/device validation remain incomplete |
| Audio focus, noisy-route handling, Bluetooth and output device selection | Partial: the Android service requests/releases `AudioFocusRequest`, forwards permanent/transient/duck/gain events to Rust, and registers `ACTION_AUDIO_BECOMING_NOISY`. Rust pauses on focus loss/noisy route and resumes only after a transient focus regain. Duck events currently pause instead of attenuating volume; Bluetooth device enumeration/routing, wired/USB output selection and device tests remain unimplemented |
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
| YouTube/Innertube, JioSaavn and other music providers | Partial: `crates/audify-providers/src/youtube.rs` implements WEB_REMIX Innertube search, responsive-row parsing (track IDs, title, artist, album, duration, artwork), direct HTTPS audio format parsing, transcript/Lyrics-tab retrieval, injectable `YouTubeAuth`, and player-client fallback across WEB_REMIX, WEB, MWEB, ANDROID_MUSIC and IOS. Authenticated requests use SAPISIDHASH, Cookie, `X-Goog-AuthUser`, optional `X-Goog-PageId`, and visitor data; cookies remain memory-only. `ensure_session_context` reads the signed-in music.youtube.com shell, checks `LOGGED_IN`, and extracts `SESSION_INDEX`, `VISITOR_DATA`, and `DELEGATED_SESSION_ID`. Encrypted `signatureCipher.s` and URL `n` transforms are now executed by `crates/audify-providers/src/youtube_cipher.rs` using the player JavaScript fetched from the matching YouTube watch page. The vendored `vendor/rquickjs-sys` QuickJS binding patch maps Android ARM64/x86_64 to their matching Linux ABI bindings while still compiling the engine with the Android NDK. Signature and throttle transforms run in a no-network/no-filesystem QuickJS context capped at 64 MiB and four seconds; undeciphered URLs are rejected. The provider's resolved streams share the existing Rust download/cache/playback path. Still missing: actual Android/WebView sign-in-to-runtime bridge, account/channel picker and cookie refresh, PoToken generation, VISIONOS client path, continuation paging, stream retry/refresh, live endpoint/device verification, and progressive playback. JioSaavn implements catalogue search, DES-ECB/PKCS5 media URL decryption, catalogue-confirmed 320 kbps selection and stream resolution; completed downloads are persisted and managed through the Download Manager. This remains complete-file download before playback, not progressive streaming. Subsonic remains a separate adapter; add-ons and remaining providers are not migrated |
| Add-on/module sources, formats, runtime execution and source management | Not migrated |
| Spotify/YouTube Music authentication and encrypted account sessions | Partial: YouTube's Rust provider accepts a platform-supplied SAPISID cookie in memory, computes SAPISIDHASH, reads the authenticated music.youtube.com shell for the active account index, visitor data and delegated page ID, and attaches the account headers to authenticated requests. Runtime exposes configure/clear methods and tests confirm cookie material is not persisted or exposed in provider metadata. The Android WebView sign-in bridge, account/channel selection UI, cookie lifecycle/refresh, encrypted session storage and Spotify authentication are not migrated |
| Lyrics sources, embedded lyrics, matching and caching | Partial: LRCLIB and lrc.red providers plus YouTube transcript and Lyrics-tab fallbacks are implemented as described in the UI matrix row. Exact/fallback matching, TTML/LRC parsing, word timing, transcript protobuf parameters, browse-endpoint extraction and lyrics-tab fixture parsing are covered by tests. Parsed lyric cache is persisted per provider-qualified track ID in SQLite and restored offline. Embedded tag extraction, provider selection/priority, cache expiry/source preferences, multi-provider racing, SimpMusic/Kugou/BiniLyrics and other sources, translation and share remain unimplemented |
| Downloads, offline HLS/DASH, tagging, verification and storage budgets | Partial: selected JioSaavn and YouTube direct-audio streams can be downloaded as bounded (512 MiB maximum) HTTPS transfers to `provider-cache`, registered as completed `DownloadRecord`s in SQLite, shown in the Slint Download Manager, played from the local cache without another provider request, and removed with their database rows. Concrete implementation: `crates/audify-providers/src/lib.rs` (`download_track`), `crates/audify-runtime/src/lib.rs` (`record_completed_download`, `play_downloaded_track`, `remove_download`, `AppViewState.downloads`), `crates/audify-storage/src/lib.rs` (`list_downloads`, `remove_download`), `crates/audify-app/ui/main.slint` (manager rows/actions), and `crates/audify-app/src/lib.rs` (callbacks/model binding). No download queue/cancellation/resume, HLS/DASH, tagging, integrity verification, storage-budget enforcement, or full offline library management. Host tests have no audio output device and validate dispatch/queue state rather than audible output; device playback remains unverified |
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
| Wear OS companion protocol and watch playback | `platforms/wearos/` and `platforms/tv/.../wear/` | Partial: `crates/audify-wear/src/protocol.rs` ports the phone/watch Data Layer contract, including paths, capabilities, now-playing, queue, outputs, podcast, speaker and update keys. `crates/audify-wear/src/android_link.rs` uses JNI as platform transport to Google Play Services `CapabilityClient`, `DataClient` and `MessageClient`; it discovers the reachable phone, polls cached now-playing/queue/output/podcast DataItems, parses the original DataMap keys, sends commands, retries polling and requests initial sync. `crates/audify-wear/src/lib.rs` integrates play/pause/next/previous/like/shuffle/repeat, stable queue skip, output selection and podcast playback into the Slint UI. `platforms/wearos-rust/build.gradle.kts` defines a separate Rust NativeActivity Wear app, packages the `audify-wear` native library for ARM64/x86_64, includes Play Services Wearable, and keeps dev/prod application IDs aligned with the phone; `src/main/res/values/wear.xml` advertises `audify_watch`. The original Kotlin Wear module is untouched. Rust protocol/playhead/podcast encoding tests (7 Wear crate tests), full workspace tests (125), Clippy and ARM64/x86_64 cross-checks pass; Gradle module task configuration succeeds. Still missing: incoming speaker messages, watch-owned playback via PATH_STREAM/ChannelClient, watch MediaSession/foreground service, audio focus/volume control, ambient mode, notifications, APK update delivery, full output/episode artwork and live device tests. This is a working remote-control foundation, not Wear OS parity |
| Android TV app and remote-control flows | `platforms/tv/` | Partial: `crates/audify-tv/Cargo.toml` defines a separate `com.music.audify.tv` NativeActivity package with Leanback launcher metadata. `crates/audify-tv/src/lib.rs` owns its Rust runtime and UI, scans Android MediaStore via `crates/audify-tv/src/android_media.rs`, opens content URIs, searches local library and YouTube Music/JioSaavn, downloads provider results into its own cache, and starts them through `AppRuntime`/Symphonia/AAudio with previous/play/pause/next controls. Focused TV UI-model tests (2), full workspace tests, Clippy and ARM64/x86_64 target checks pass. No TV APK was built. Not yet migrated: original TV onboarding/auth QR, account/profile, full TV browse/detail/podcast/playlist/settings flows, display/audio personalization, spatial audio, remote focus semantics and TV-specific system integrations. This does not count as TV parity |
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
- Registered JioSaavn in the default Rust runtime and added a background-thread catalogue search action to the Slint Search screen. The initial catalogue-only state was superseded by the 2026-11-29 cached-playback integration documented below.
- Added unit tests for response mapping, both supported `song.getDetails` response envelopes, empty detail payloads, DES round-trip decryption, bitrate rendition selection/query preservation, invalid ciphertext, and foreign track IDs.
- Validation at the adapter milestone: `cargo fmt --all`, `cargo test --workspace --offline` (88 tests), `cargo clippy --workspace --all-targets --offline -- -D warnings`, `git diff --check`, and Android workspace checks for `aarch64-linux-android` and `x86_64-linux-android` passed. YouTube/Innertube, provider authentication, and other sources remain open.

### 2026-11-29 — JioSaavn cached playback integration

- Added `ProviderManager::download_track` / `download_track_blocking` in `crates/audify-providers/src/lib.rs`. The transfer follows the provider's resolved HTTPS stream, writes response chunks to a `.partial` file, cleans up partial files on transfer/write/size errors, rejects empty responses and streams above 512 MiB, then renames the completed file into the cache. Signed stream URLs remain transient and are never written to SQLite.
- Added a Play action to each JioSaavn Slint search result. The app runs stream resolution/download off the UI thread, saves the provider-qualified metadata, then passes the completed cache path to `AppRuntime::play_cached_provider_track` in `crates/audify-runtime/src/lib.rs`.
- The cached file is enqueued and decoded by the existing Rust Symphonia pipeline; Android audio output uses the existing AAudio backend. Android cache files are placed under the app's internal data path; desktop preview uses the system temporary directory. `AppRuntime::record_completed_download` persists destination, byte count and completion state in the existing SQLite downloads table; signed URLs are not persisted. A runtime test verifies the completed-download record.
- Validation at this earlier integration checkpoint: `cargo fmt --all`, `cargo test --workspace --offline` (89 tests after the first download-persistence test), `cargo clippy --workspace --all-targets --offline -- -D warnings`, `git diff --check`, and Android non-packaging workspace checks for `aarch64-linux-android` and `x86_64-linux-android` passed. Later offline manager work and tests are recorded below. This does not validate live JioSaavn network playback on a device. Progressive streaming, download cancellation/resume, cache quotas/eviction, and other providers remain open.

### 2026-11-29 — Offline download manager and playback actions

- Added `AudifyDatabase::list_downloads` and `remove_download` in `crates/audify-storage/src/lib.rs`, retaining the existing downloads-table foreign key and extending the SQLite round-trip test to cover listing and removal.
- Extended `AppViewState` with persisted download records. `AppRuntime::play_downloaded_track` checks completion and file existence before dispatching the cached file through the normal local playback path; `remove_download` removes the cached file and its database row. Missing cached files are rejected without queue mutation.
- Added a Download Manager page in `crates/audify-app/ui/main.slint`, reached from Settings → Downloads. It displays cached track title, artist, size and state, and exposes Play and Remove actions wired through Rust callbacks/model binding in `crates/audify-app/src/lib.rs`.
- Added runtime tests for completed-download persistence, manager listing, offline playback dispatch/queue identity, cached-file and database-row removal, and missing-file rejection. The host has no audio output device, so this validates playback dispatch and queue state, not audible playback; Android device validation remains necessary.
- Validation: `cargo fmt --all`, `cargo test --workspace --offline` (91 tests), `cargo clippy --workspace --all-targets --offline -- -D warnings`, and `git diff --check` passed. This is not full download parity: queue/cancel/resume, HLS/DASH, tagging, integrity verification, quota/eviction, and automatic liked-song scheduling remain incomplete.

### 2026-11-29 — YouTube Music Innertube catalogue and direct audio formats

- Added `YouTubeMusicProvider` in `crates/audify-providers/src/youtube.rs`, using the original shared `Innertube.kt` WEB_REMIX client identity and request context. It performs anonymous `youtubei/v1/search` requests and parses real `musicResponsiveListItemRenderer` responses into provider-qualified tracks with title, artist, album, duration and artwork.
- Added `player` endpoint fallback across WEB_REMIX, ANDROID_MUSIC, IOS and WEB client identities, with client-appropriate user-agent/origin headers. It parses direct HTTPS audio entries in `streamingData.adaptiveFormats` / `formats`, including MIME type, bitrate and signed URL expiry; video-only formats are excluded. The downloader maps WebM/Opus and MP4/AAC MIME types to appropriate file extensions for Symphonia probing.
- Registered YouTube Music alongside JioSaavn in `AppRuntime`, added a Search YouTube Music action to Slint, and connected it to the same Rust download/cache/playback path and Download Manager.
- Added fixture-backed tests using `platforms/web/fixtures/innertube/search-songs.json`, plus synthetic duplicate/non-track parsing coverage. These tests validate the catalogue parser, not live endpoint availability or player extraction.
- Explicit limitations: no `signatureCipher` deciphering, PO-token flow, authenticated cookies/SAPISIDHASH/account channel context, continuation paging, signature refresh/403 retry, video versions, or complete original source resolver. Some tracks will therefore fail stream resolution when none of the four player clients returns a direct audio URL.
- Validation: `cargo fmt --all`, `cargo test --workspace --offline` (95 tests), `cargo clippy --workspace --all-targets --offline -- -D warnings`, `git diff --check`, and non-packaging Android workspace checks for `aarch64-linux-android` and `x86_64-linux-android` passed. ARMv7 remains blocked by the previously recorded Windows symlink permission prerequisite. No APK/AAB was generated.

### 2026-11-29 — Occurrence-aware queue editor

- Added `PlaybackSession::reorder` in `crates/audify-playback/src/lib.rs`. It delegates exact-permutation validation to the core queue, preserves current occurrence identity, and updates the order restored when shuffle is disabled after a manual edit.
- Added `AppRuntime::play_queue_occurrence`, `move_queue_occurrence`, and `remove_queue_occurrence`, plus `AppViewState.current_occurrence_id`. Duplicate instances of the same track remain independently addressable; moving/removing never falls back to track ID.
- Replaced the Queue screen's passive track list with an actionable Slint queue editor: Play, Move Up, Move Down, Remove, duration, artist, and current-item state. Rust callbacks route all mutations through the runtime and refresh the view.
- Added tests for shuffle/manual-reorder interaction and exact-occurrence movement/removal with duplicate track IDs.
- Validation: `cargo fmt --all`, `cargo test --workspace --offline` (97 tests), `cargo clippy --workspace --all-targets --offline -- -D warnings`, `git diff --check`, and non-packaging Android checks for `aarch64-linux-android` and `x86_64-linux-android` passed. This does not establish Android device playback or full queue parity (persistent queue restoration, drag-and-drop, smart queue insertion, and cross-device sync remain incomplete).

### 2026-11-29 — LRCLIB synchronized lyrics provider

- Added `LrcLibProvider` in `crates/audify-providers/src/lrclib.rs`. It requests the exact `/get` endpoint using cleaned title, artist and duration, then falls back to `/search` and rejects title/artist mismatches and duration variants more than five seconds away.
- Added LRC parsing for centisecond/millisecond line stamps, multiple timestamps on a line, enhanced `<mm:ss.xx>` word runs, intro silence and meaningful instrumental gaps. The model retains word timings in `LyricWord`; the current Slint renderer still displays line-level highlighting only.
- Added a Find synchronized lyrics action to the Slint Lyrics screen. The LRCLIB request runs on a worker thread; results are installed into `AppRuntime::set_lyrics` and the existing offset/speed timeline without blocking the UI event loop.
- Added fixture-backed tests for LRCLIB get response parsing, strict candidate matching, word-level timing and repeated timestamps. These tests do not exercise the live LRCLIB service.
- Remaining gaps: provider selection and priority ordering, auto-fetch, persistent lyric caching, embedded lyrics, other original providers, full word-level UI, lyrics share/translation and advanced presentation.
- Validation: `cargo fmt --all`, `cargo test -p audify-providers --offline` (20 provider tests), `cargo test --workspace --offline` (**100 tests**), `cargo clippy --workspace --all-targets --offline -- -D warnings`, `git diff --check`, and non-packaging Android workspace checks for `aarch64-linux-android` and `x86_64-linux-android` passed. This verifies compilation for those targets, not device-level lyrics behavior. ARMv7 remains blocked by the previously recorded Windows symlink permission prerequisite. No APK/AAB was generated.

### 2026-11-29 — lrc.red Apple TTML lyrics fallback

- Added `LrcRedProvider` in `crates/audify-providers/src/lrc_red.rs`, including strict ISRC validation before URL construction, lrc.red search response parsing, version-word/artist/title matching, duration tolerance, and closest-recording selection. Known ISRC lookup is supported by the provider API; the current track model does not yet carry ISRC metadata, so the Slint workflow uses search fallback.
- Added safe TTML parsing with `roxmltree` (no external entity resolution), line-synced paragraphs, timed syllable spans merged into word runs, and instrumental/intro gap handling. The existing fixture verifies a real Apple TTML document and exact search fixture.
- The Lyrics action now tries LRCLIB first, then lrc.red if LRCLIB has no synchronized result or errors. Both requests run on the worker thread; the UI receives only parsed lyrics and source status.
- Validation: `cargo fmt --all`, `cargo test -p audify-providers --offline` (24 provider tests), `cargo test --workspace --offline` (**104 tests**), `cargo clippy --workspace --all-targets --offline -- -D warnings`, `git diff --check`, and non-packaging Android workspace checks for `aarch64-linux-android` and `x86_64-linux-android` passed. Duet voice/background-vocal metadata, ISRC persistence, lyrics cache, and UI syllable highlighting are not migrated.

### 2026-11-29 — YouTube Music Lyrics-tab fallback

- Extended `YouTubeMusicProvider` in `crates/audify-providers/src/youtube.rs` with `next` → Lyrics-tab browse endpoint discovery → `browse` request flow for the exact video ID. The endpoint parser selects the Lyrics tab before falling back to the first browse endpoint.
- Parses `musicDescriptionShelfRenderer` descriptions into plain lyric lines, preserving line order. This source is explicitly unsynchronized (all start times are zero) and is only attempted after LRCLIB and lrc.red fail to return lyrics; it is limited to provider-qualified YouTube tracks.
- Integrated the third fallback into the Slint Lyrics action without blocking the UI thread. The status identifies the source; it does not label YouTube text as synchronized.
- Added fixture tests for the browse endpoint selection and the original YouTube Music lyrics-tab response.
- Validation: `cargo fmt --all`, `cargo test -p audify-providers --offline` (26 provider tests), `cargo test --workspace --offline` (**106 tests**), `cargo clippy --workspace --all-targets --offline -- -D warnings`, `git diff --check`, and non-packaging Android workspace checks for `aarch64-linux-android` and `x86_64-linux-android` passed. YouTube timed transcript captions and other lyric providers remain unimplemented.

### 2026-11-29 — Persistent offline lyrics cache

- Added `rust_lyrics_cache` as an additive SQLite migration in `crates/audify-storage/src/lib.rs`. It stores provider-qualified track ID, source label, parsed line/word timestamps and fetch time; raw provider payloads, URLs and credentials are never persisted.
- Added bounded serialization and validation (5,000 lines, 1,000 words per line, 4 MiB serialized payload), upsert/load/remove operations, and storage tests for line/word timing round-trip, source replacement, deletion, unknown-track rejection and size limits.
- Added `AppRuntime::set_lyrics_for_track` and `restore_cached_lyrics`. The Slint Lyrics action checks the per-track cache before network requests and writes successful provider results for offline restoration. Empty misses are not cached.
- Validation: `cargo fmt --all`, storage tests (22), runtime tests (26), `cargo test --workspace --offline` (**109 tests**), `cargo clippy --workspace --all-targets --offline -- -D warnings`, `git diff --check`, and non-packaging Android workspace checks for `aarch64-linux-android` and `x86_64-linux-android` passed. Cache expiry and per-provider settings are not implemented.

### 2026-11-29 — YouTube timed transcript captions

- Added `YouTubeMusicProvider::transcript_lyrics` in `crates/audify-providers/src/youtube.rs`. It constructs the documented field-1 protobuf payload for the exact 11-character video ID, base64 encodes it, calls Innertube `get_transcript`, and extracts/sorts timed `transcriptCueRenderer` entries.
- The Slint Lyrics action now tries timed YouTube captions before the unsynchronized Lyrics tab. Caption cue content is treated as a last-resort lyric source; it may contain speech or music cues and is not represented as word-synchronized.
- Added tests for the exact protobuf/base64 payload and timestamped cue parsing.
- Validation: `cargo fmt --all`, `cargo test -p audify-providers --offline` (27 provider tests), `cargo test --workspace --offline` (**110 tests**), `cargo clippy --workspace --all-targets --offline -- -D warnings`, `git diff --check`, and non-packaging Android workspace checks for `aarch64-linux-android` and `x86_64-linux-android` passed.

### 2026-11-29 — YouTube authenticated Innertube session

- Added `YouTubeAuth` and `YouTubeMusicProvider::with_auth` in `crates/audify-providers/src/youtube.rs`. The platform login bridge can inject a YouTube cookie; it is held only in provider memory and is never stored in SQLite or included in provider status metadata.
- Implemented SAPISID cookie selection and the SAPISIDHASH header using the required SHA-1 input (`timestamp SAPISID origin`). The small SHA-1 implementation is covered by the standard `abc` test vector and the generated header shape is checked.
- Added signed-in shell bootstrap: the provider fetches `music.youtube.com/` with the session, verifies `LOGGED_IN`, and extracts `SESSION_INDEX`, `VISITOR_DATA`, and `DELEGATED_SESSION_ID`. Authenticated Innertube calls include Cookie, Authorization, `X-Goog-AuthUser`, optional `X-Goog-PageId`, `X-Origin`, and visitor data in the request context. WEB requests use the correct `www.youtube.com` origin.
- Added `ProviderManager::with_youtube_auth_and_jiosaavn` and `AppRuntime::configure_youtube_session` / `clear_youtube_session`. Runtime/provider tests verify registration, session validation, session-shell extraction and that cookies do not enter SQLite or public provider metadata.
- Explicitly incomplete: Android WebView sign-in-to-runtime handoff, account/channel picker, cookie refresh/encrypted storage, encrypted `s` signature and `n` deciphering, PoToken minting, VISIONOS client support, and stream refresh/retry. Authenticated live requests have not yet been validated against a real signed-in device session.
- Validation: `cargo fmt --all`, `cargo test --workspace --offline` (**115 tests**), `cargo clippy --workspace --all-targets --offline -- -D warnings`, and `git diff --check` passed. Android target checks are being rerun for this slice; no APK/AAB was generated.

### 2026-11-29 — YouTube player-client fallback and safe cipher parsing

- Expanded the player request fallback order in `crates/audify-providers/src/youtube.rs` to WEB_REMIX → WEB → MWEB → ANDROID_MUSIC → IOS for anonymous requests, and prioritizes WEB_REMIX/WEB for injected signed-in sessions. WEB and MWEB now use the correct `www.youtube.com` Origin/Referer context.
- Added `format_stream_url` for direct HTTPS URLs and already-signed `sig`/`signature` values carried in `signatureCipher`/`cipher`. It refuses encrypted `s` fields rather than emitting a URL known to be incomplete. This is safe cipher-field parsing, not player-JS signature or `n` deciphering.
- Added a regression test for pre-signed cipher acceptance, encrypted signature rejection, and HTTP URL rejection.
- Validation: `cargo fmt --all`, `cargo test --workspace --offline` (**116 tests**), `cargo clippy --workspace --all-targets --offline -- -D warnings`, `git diff --check`, and non-packaging Android workspace checks for `aarch64-linux-android` and `x86_64-linux-android` passed. This confirms compilation for those targets, not live YouTube endpoint playback. No APK/AAB was generated.

### 2026-11-29 — YouTube player-JavaScript signature and throttle transforms

- Added `crates/audify-providers/src/youtube_cipher.rs`, which discovers signature and `n` transform entry points from YouTube's player bundle and executes those functions using QuickJS. The sandbox exposes minimal browser compatibility globals but no usable network or filesystem APIs, limits player scripts to 8 MiB, JavaScript heap to 64 MiB, stack to 512 KiB, and each execution to four seconds. Function paths are restricted to dot-separated JavaScript identifiers.
- Added `YouTubeMusicProvider::fetch_player_script` in `crates/audify-providers/src/youtube.rs`: it fetches the requested video's watch page, extracts `PLAYER_JS_URL`/`jsUrl`, enforces HTTPS and the exact `www.youtube.com` host, then fetches a bounded player bundle. When direct/pre-signed formats are unavailable, stream resolution now retries the same player response after deciphering encrypted `s` signatures and `n` query throttling values. A URL is rejected if the required transform cannot be found or executed.
- Added regression tests for player-function discovery, signature and throttle execution, invalid/oversized inputs, and an encrypted `signatureCipher` format whose `s` and `n` values must both be transformed before a playable HTTPS URL is returned.
- Vendored the MIT-licensed `rquickjs-sys` 0.12.2 source under `vendor/rquickjs-sys` and patched only its bundled-binding target selection. Android ARM64/x86_64 reuse the corresponding 64-bit Linux ABI declarations; the C engine itself is still compiled for the actual Android target by the NDK. This avoids requiring bindgen/libclang on Windows for these two ABIs.
- Validation: `cargo test --workspace --offline` (**129 tests**), `cargo clippy --workspace --all-targets --offline -- -D warnings`, `cargo fmt --all --check`, `git diff --check`, and non-packaging Android workspace checks for `aarch64-linux-android` and `x86_64-linux-android` passed. No APK/AAB was built. Live YouTube player-bundle compatibility, PoToken generation, signed-in device sessions and audible remote playback are not verified; this is not full provider or application parity.

### 2026-11-29 — Independent Rust Android TV application foundation

- Added the separate `audify-tv` workspace crate under `crates/audify-tv`, with its own Slint build, UI and Android package metadata (`com.music.audify.tv`, NativeActivity, Leanback launcher category). The original `platforms/tv` Kotlin/Java application remains untouched.
- Added a 16:9 TV UI in `crates/audify-tv/ui/tv.slint` with Home, Explore, Library and Search sections, D-pad-operable standard controls, local/provider result lists and a persistent transport bar.
- Added Rust-owned runtime integration in `crates/audify-tv/src/lib.rs`: local library search, asynchronous YouTube Music/JioSaavn catalogue search, provider download/cache/playback, previous/play/pause/next controls, and UI state updates through `AppRuntime`.
- Added the Android MediaStore/ContentResolver interoperability module at `crates/audify-tv/src/android_media.rs` for permission-aware local indexing and content-URI file descriptors. This is platform API glue; TV app state and feature logic remain Rust-owned.
- Added TV row-model tests for provider-qualified IDs and missing album metadata. Validation: `cargo fmt --all`, `cargo test --workspace --offline` (**118 tests**), `cargo clippy --workspace --all-targets --offline -- -D warnings`, `git diff --check`, and non-packaging Android workspace checks for ARM64 and x86_64 passed.
- Explicitly incomplete: TV device testing (including D-pad focus traversal), original TV onboarding/authentication, complete home/discovery/detail/library/podcast/settings/personalization screens, spatial audio, display controls, and TV system integrations. This is a functional Rust TV app foundation, not complete TV feature parity. No APK/AAB was generated.

### 2026-11-29 — Independent Rust Wear OS app and Data Layer remote

- Added `crates/audify-wear` as a separate Slint NativeActivity application. `ui/wear.slint` provides Now Playing, queue, More, output selection, podcast catalogue and episode selection screens. `src/lib.rs` owns state projection, playhead extrapolation, command dispatch and periodic refresh.
- Ported the original shared phone/watch wire contract into `src/protocol.rs`: capabilities, DataItem paths, message paths, command names, state keys, queue occurrence identity, outputs, podcasts, watch-speaker/stream and update constants. `PodcastPlayRequest` uses UTF-16 code-unit length prefixes to match Kotlin `String.length`/`substring`, including supplementary Unicode characters.
- Added `src/android_link.rs`, a JNI-only Google Play Services transport using `CapabilityClient` to discover the phone, `DataClient` to read the existing now-playing/queue/output/podcast DataItems, and `MessageClient` to send the original command paths/payloads. Rust parses the DataMap values and owns the watch UI/state logic. Initial sync is requested once when a phone is reachable but has not published state; later polling is bounded and runs off the UI thread.
- Added `platforms/wearos-rust` as a separate Gradle app module with NativeActivity manifest, matching dev/prod application IDs, watch capability resource, Play Services Wearable dependency and ARM64/x86_64 Rust native-library build tasks. The original `platforms/wearos` Kotlin/Compose module and phone/watch Kotlin protocol sources remain untouched.
- Validation: Wear crate tests (7), `cargo test --workspace --offline` (**125 tests**), `cargo clippy --workspace --all-targets --offline -- -D warnings`, `git diff --check`, Android ARM64 and x86_64 non-packaging workspace checks, and `gradlew :wearos-rust:tasks --all` (Gradle module configuration) passed. No APK/AAB or packaged release was built.
- Explicitly incomplete: incoming speaker messages and watch-owned audio streaming over `PATH_STREAM`/ChannelClient, watch MediaSession/foreground service/audio focus, volume controls, ambient/always-on, watch-face notification, onboarding, self-update, artwork/mesh presentation, complete settings and physical-watch validation. This is an independently runnable Rust Wear app foundation and remote controller, not full Wear OS parity.

### 2026-11-29 — Rust-owned Android MediaSession and foreground-service bridge

- Added `crates/audify-app/src/android_media_session.rs`, a JNI wrapper that publishes `AppRuntime`'s current track, duration, position and play/pause state to a platform service. It also installs a Rust command channel and receives system-originated play, pause, next, previous, audio-focus and noisy-route events through a JNI callback.
- Added `platforms/android-rust/src/main/java/com/music/audify/platform/RustPlaybackService.java` as a narrow platform adapter. It creates the Android `MediaSession`, media-style foreground notification, transport actions, playback metadata/state, `AudioFocusRequest`, and noisy-route receiver. All playback actions are forwarded to Rust; no queue or playback policy is implemented in Java.
- Added `platforms/android-rust` as a separate NativeActivity Gradle module with the `audify_app` Rust native library, foreground media-playback service declaration, runtime notification permission, dev/prod package flavors and ARM64/x86_64 native-library tasks. `settings.gradle.kts` includes `:app-rust`; original Kotlin app and playback-service sources remain untouched.
- Integrated one-second state publication and 100 ms command polling in `crates/audify-app/src/lib.rs`. Focus loss pauses Rust playback; transient focus gain resumes only if the Rust runtime had paused for that focus event; noisy-route events pause without automatic resume.
- Validation: `cargo test --workspace --offline` (**125 tests**), `cargo clippy --workspace --all-targets --offline -- -D warnings`, `git diff --check`, Android ARM64/x86_64 cross-checks, `gradlew :app-rust:tasks --all`, and `gradlew :app-rust:compileDevDebugJavaWithJavac` (with native-library build tasks excluded) passed. No APK/AAB was assembled.
- Explicitly incomplete: Android service does not own/reconstruct the Rust audio engine after process death or task removal; seek, artwork and full queue metadata are not exposed to MediaSession; duck currently pauses; Android Auto browser, Cast, widgets, Quick Settings, full output routing and physical-device lifecycle/focus tests remain outstanding. This is a functional platform integration slice, not complete Android media parity.

### 2026-11-29 — Remote HTTP Range playback through the Rust audio engine

- Added `crates/audify-audio/src/http_range.rs`, a seekable Symphonia `MediaSource` backed by the workspace's existing Hyper/rustls stack. It requests an initial `bytes=0-0` probe, validates HTTP 206 and `Content-Range`, then fetches bounded 1 MiB ranges on demand. Strong ETag or Last-Modified validators are sent with `If-Range` and compared on every response; a changed remote object is rejected instead of mixing bytes from different versions. Seeking maps to a new verified range request; malformed, mismatched, truncated and non-range responses fail rather than being treated as valid audio.
- Refactored `AudioEngine` to open any Symphonia `MediaSource` and added HTTPS-only `prepare_url`/`start_prepared` APIs. The signed URL stays inside the in-memory engine/queue source map. The worker returns a Send `PreparedAudio` containing the decoder/container state; the Android AAudio output handle is created on the UI/owner thread and is never transferred between threads.
- Added `PlaybackSession::enqueue_remote` / `insert_next_remote` and `play_remote_engine`. Remote source entries are keyed by queue occurrence and removed with that occurrence. Added `ProviderManager::resolve_stream_blocking` and `AppRuntime::play_provider_stream`; provider search now offers separate Stream and Download actions. The Stream action resolves a fresh variant and opens the HTTP-backed engine on a worker, then installs the prepared engine on the UI/runtime thread. Existing Download remains the persistent offline path.
- Added tests for HTTP range read/seek against a local range server, actual Symphonia WAV container probing/decoding over byte ranges, changed-resource validator rejection, Content-Range parsing, HTTPS-only audio URL validation, prepared-decoder worker handoff, and remote queue source lifetime.
- Validation: `cargo test --workspace --offline` (**136 tests**), `cargo clippy --workspace --all-targets --offline -- -D warnings`, `cargo fmt --all --check`, `git diff --check`, and Android ARM64/x86_64 non-packaging workspace checks passed. No APK/AAB was built.
- Explicitly incomplete: live YouTube/JioSaavn endpoint playback and device audio are not verified; unsupported range servers require the Download path; stream URL expiry/refresh during later queue transitions, HTTP auth/header profiles, progressive HLS/DASH, cancellation/retry, background process recreation, and output-device controls remain open. This is actual remote media-source integration, not complete playback parity.

### 2026-11-29 — Rust-owned settings foundation and category pages

- Added a Settings tab hub and navigable Appearance, Downloads, and Playback category pages in `crates/audify-app/ui/main.slint`, wired through typed Rust navigation callbacks in `crates/audify-app/src/lib.rs`.
- Appearance's System/Light/Dark selection persists to the original `theme_mode` key and updates Slint's light/dark surface, text, and selected-surface palette. System currently uses the dark palette until Android system-appearance integration is implemented.
- Migrated the original preference keys `wifi_only_downloads`, `auto_download_liked_songs`, `download_liked_songs`, and `crossfade_on_skip` into actual persisted UI controls. These are preferences only: download scheduling/transfer and crossfade DSP are not yet connected and are explicitly not counted as implemented.
- Added `AppRuntime::get_setting` and a runtime round-trip test for the Rust-owned settings store.
- Validation: `cargo fmt --all`, `cargo test --workspace --offline` (78 tests), `cargo clippy --workspace --all-targets --offline -- -D warnings`, and `git diff --check` passed. Other original settings pages, search, theme packs, dialogs, accessibility semantics, and platform-specific behaviour remain incomplete.
