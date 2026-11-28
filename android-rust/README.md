# Audify Android Rust rewrite

This is a new, isolated Rust workspace. It does not replace or modify the existing Kotlin Android app or the GPUI desktop workspace.

## Current milestone

- `audify-core`: platform-independent media identity and playback-state foundation, with unit tests.
- `audify-app`: Slint Android UI proof of concept and a minimal player shell.
- Android package integration, MediaSession/background playback, audio output, persistence, providers, downloads, lyrics, and feature parity are not implemented yet.

## Build checks

From this directory:

```powershell
cargo fmt --all -- --check
cargo test --workspace
cargo check -p audify-app
```

Android target prerequisites: Rust Android targets, Android SDK, Android NDK r30+, and Java. The first device target is `aarch64-linux-android`; additional ABIs are added after the first APK is validated.

## Architecture boundary

Slint is the Rust-owned UI. `audify-core` owns portable domain state. Android-specific services (MediaSession, foreground service, notifications, permissions, SAF, Bluetooth/audio routing, widgets, Cast, Auto, and Wear Data Layer) must be implemented behind narrow platform adapters. The NativeActivity proof of concept is not yet a drop-in replacement for the shipped Activity/service manifest.
