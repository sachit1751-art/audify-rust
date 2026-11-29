import java.util.Properties

plugins {
    id("com.android.application")
}

val betaSuffix = rootProject.extra["audifyBetaSuffix"] as String
val localProps = Properties().apply {
    rootProject.file("local.properties").takeIf { it.exists() }?.inputStream()?.use(::load)
}
val sdkRoot = localProps.getProperty("sdk.dir") ?: System.getenv("ANDROID_SDK_ROOT")
    ?: "${System.getenv("LOCALAPPDATA")}\\Android\\Sdk"
val ndkRoot = System.getenv("AUDIFY_ANDROID_NDK") ?: "$sdkRoot\\ndk\\28.2.13676358"
val ndkBin = "$ndkRoot\\toolchains\\llvm\\prebuilt\\windows-x86_64\\bin"

android {
    namespace = "com.music.audify.tv.rust"
    compileSdk = 37
    defaultConfig {
        applicationId = "com.music.audify.tv"
        minSdk = 26
        targetSdk = 36
        versionCode = rootProject.extra["audifyVersionCode"] as Int
        versionName = rootProject.extra["audifyVersionName"] as String
    }
    flavorDimensions += "env"
    productFlavors {
        create("dev") {
            dimension = "env"
            applicationId = "com.dev.audify.tv"
            resValue("string", "app_name", "Audify TV Dev")
        }
        create("prod") {
            dimension = "env"
            resValue("string", "app_name", "Audify TV")
        }
    }
    buildTypes {
        debug {
            if (betaSuffix.isNotEmpty()) versionNameSuffix = "-$betaSuffix"
            isDebuggable = true
        }
        release {
            if (betaSuffix.isNotEmpty()) versionNameSuffix = "-$betaSuffix"
            isDebuggable = false
        }
    }
    sourceSets.getByName("main") {
        manifest.srcFile("src/main/AndroidManifest.xml")
        jniLibs.directories.add(layout.buildDirectory.dir("generated/rustJniLibs").get().asFile.absolutePath)
    }
    buildFeatures { resValues = true; buildConfig = false }
    packaging { jniLibs.useLegacyPackaging = true }
}

fun registerRustTvBuild(taskName: String, triple: String, abi: String, compilerName: String) =
    tasks.register<Exec>(taskName) {
        val compiler = "$ndkBin\\$compilerName"
        val targetKey = triple.uppercase().replace('-', '_')
        val ccKey = triple.replace('-', '_')
        workingDir(rootProject.projectDir)
        environment("ANDROID_NDK", ndkRoot)
        environment("ANDROID_NDK_HOME", ndkRoot)
        environment("ANDROID_NDK_ROOT", ndkRoot)
        environment("CARGO_TARGET_${targetKey}_LINKER", compiler)
        environment("CC_${ccKey}", compiler)
        environment("CXX_${ccKey}", compiler.replace("-clang.cmd", "-clang++.cmd"))
        environment("PATH", "$ndkBin;${System.getenv("PATH") ?: ""}")
        commandLine("cargo", "build", "--package", "audify-tv", "--target", triple, "--release", "--offline")
        doLast {
            val library = rootProject.file("target/$triple/release/libaudify_tv.so")
            if (!library.isFile) throw GradleException("Rust TV native library was not produced: $library")
            copy {
                from(library)
                into(layout.buildDirectory.dir("generated/rustJniLibs/$abi"))
            }
        }
    }

val buildRustTvArm64 = registerRustTvBuild(
    "buildRustTvArm64", "aarch64-linux-android", "arm64-v8a", "aarch64-linux-android26-clang.cmd",
)
val buildRustTvX8664 = registerRustTvBuild(
    "buildRustTvX8664", "x86_64-linux-android", "x86_64", "x86_64-linux-android26-clang.cmd",
)
tasks.named("preBuild").configure { dependsOn(buildRustTvArm64, buildRustTvX8664) }

base.archivesName.set("AudifyTVRust")
