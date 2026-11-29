param(
    [ValidateSet("all", "aarch64", "x86_64", "armv7")]
    [string]$Target = "all"
)

$ErrorActionPreference = "Stop"

$ndk = $env:AUDIFY_ANDROID_NDK
if ([string]::IsNullOrWhiteSpace($ndk)) {
    $ndk = Join-Path $env:LOCALAPPDATA "Android\Sdk\ndk\28.2.13676358"
}

if (-not (Test-Path -LiteralPath $ndk)) {
    throw "Android NDK not found at '$ndk'. Set AUDIFY_ANDROID_NDK to an installed NDK directory."
}

$bin = Join-Path $ndk "toolchains\llvm\prebuilt\windows-x86_64\bin"
if (-not (Test-Path -LiteralPath $bin)) {
    throw "NDK LLVM toolchain directory not found: '$bin'."
}

$env:ANDROID_NDK = $ndk
$env:ANDROID_NDK_HOME = $ndk
$env:ANDROID_NDK_ROOT = $ndk
$env:NDK_HOME = $ndk
$env:PATH = "$bin;$env:PATH"

$checks = @{
    aarch64 = @{
        Triple = "aarch64-linux-android"
        Compiler = "aarch64-linux-android26-clang.cmd"
        CCompilerVariable = "CC_aarch64_linux_android"
        CxxCompilerVariable = "CXX_aarch64_linux_android"
        LinkerVariable = "CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER"
    }
    x86_64 = @{
        Triple = "x86_64-linux-android"
        Compiler = "x86_64-linux-android26-clang.cmd"
        CCompilerVariable = "CC_x86_64_linux_android"
        CxxCompilerVariable = "CXX_x86_64_linux_android"
        LinkerVariable = "CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER"
    }
    armv7 = @{
        Triple = "armv7-linux-androideabi"
        Compiler = "armv7a-linux-androideabi26-clang.cmd"
        CCompilerVariable = "CC_armv7_linux_androideabi"
        CxxCompilerVariable = "CXX_armv7_linux_androideabi"
        LinkerVariable = "CARGO_TARGET_ARMV7_LINUX_ANDROIDEABI_LINKER"
    }
}

$selected = if ($Target -eq "all") { @("aarch64", "x86_64", "armv7") } else { @($Target) }
foreach ($name in $selected) {
    $config = $checks[$name]
    $compiler = Join-Path $bin $config.Compiler
    if (-not (Test-Path -LiteralPath $compiler)) {
        throw "Android compiler not found: '$compiler'."
    }

    [Environment]::SetEnvironmentVariable($config.CCompilerVariable, $compiler, "Process")
    [Environment]::SetEnvironmentVariable($config.CxxCompilerVariable, $compiler.Replace("-clang.cmd", "-clang++.cmd"), "Process")
    [Environment]::SetEnvironmentVariable($config.LinkerVariable, $compiler, "Process")

    Write-Host "Checking Audify Rust workspace for $($config.Triple) using NDK $ndk"
    & cargo check --workspace --target $config.Triple --offline
    if ($LASTEXITCODE -ne 0) {
        throw "Android cross-check failed for $($config.Triple) with exit code $LASTEXITCODE."
    }
}
