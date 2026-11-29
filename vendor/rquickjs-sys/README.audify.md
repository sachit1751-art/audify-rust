# Audify's Android QuickJS binding patch

This directory vendors the published `rquickjs-sys` 0.12.2 crate. The upstream
crate identifies its Rust wrapper license as MIT; the embedded QuickJS source
retains its own `quickjs/LICENSE` notice. Upstream source revision recorded by
the crate is `635f9322ccc875e3f9851e7f75ec538cf3274fd5`.

Audify's only build-script change maps the Android ARM64 and x86_64 target names
to the corresponding bundled 64-bit Linux binding files. The C implementation
is still compiled for Cargo's actual Android target using the Android NDK. No
Android-specific Rust FFI declarations are fabricated, and ARMv7 is not mapped
or claimed as validated.

The patch exists to let the Rust YouTube provider execute the remote player's
signature and throttle transforms on Android without requiring bindgen or
libclang on the Windows development host. Review the upstream crate metadata
and the retained QuickJS license before redistributing this vendored source.
