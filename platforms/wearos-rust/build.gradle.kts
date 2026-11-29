import java.util.Properties

plugins {
    id("com.android.application")
}

val signing = Properties().apply {
    val file = rootProject.file("keystore.properties")
    if (file.exists()) file.inputStream().use { load(it) }
}
val betaSuffix = rootProject.extra["audifyBetaSuffix"] as String
val localProps = Properties().apply {
    val file = rootProject.file("local.properties")
    if (file.exists()) file.inputStream().use { load(it) }
}
val sdkRoot = localProps.getProperty("sdk.dir") ?: System.getenv("ANDROID_SDK_ROOT")
    ?: "${System.getenv("LOCALAPPDATA")}\\Android\\Sdk"
val ndkRoot = System.getenv("AUDIFY_ANDROID_NDK")
    ?: "$sdkRoot\\ndk\\28.2.13676358"
val ndkBin = "$ndkRoot\\toolchains\\llvm\\prebuilt\\windows-x86_64\\bin"

android {
    namespace = "com.music.audify.wear.rust"
    compileSdk = 37
    defaultConfig {
        applicationId = "com.music.audify"
        minSdk = 30
        targetSdk = 36
        versionCode = rootProject.extra["audifyVersionCode"] as Int
        versionName = rootProject.extra["audifyVersionName"] as String
    }
    flavorDimensions += "env"
    productFlavors {
        create("dev") {
            dimension = "env"
            applicationId = "com.dev.audify"
            resValue("string", "app_name", "Audify Dev")
            signingConfig = signingConfigs.getByName("debug")
        }
        create("prod") {
            dimension = "env"
            resValue("string", "app_name", "Audify")
        }
    }
    signingConfigs {
        val store = signing.getProperty("storeFile")?.let { rootProject.file(it) }
        if (store != null && store.exists()) {
            create("release") {
                storeFile = store
                storePassword = signing.getProperty("storePassword")
                keyAlias = signing.getProperty("keyAlias")
                keyPassword = signing.getProperty("keyPassword")
            }
        }
    }
    productFlavors.getByName("dev").signingConfig = signingConfigs.getByName("debug")
    signingConfigs.findByName("release")?.let { productFlavors.getByName("prod").signingConfig = it }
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
    buildFeatures { resValues = true }
    packaging { jniLibs.useLegacyPackaging = true }
}

dependencies {
    // JNI calls from the Rust app use these Play Services APIs directly.
    implementation("com.google.android.gms:play-services-wearable:20.0.1")
}

fun registerRustWearBuild(taskName: String, triple: String, abi: String, compilerName: String) =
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
        commandLine("cargo", "build", "--package", "audify-wear", "--target", triple, "--release", "--offline")
        doLast {
            val library = rootProject.file("target/$triple/release/libaudify_wear.so")
            if (!library.isFile) throw GradleException("Rust Wear native library was not produced: $library")
            copy {
                from(library)
                into(layout.buildDirectory.dir("generated/rustJniLibs/$abi"))
            }
        }
    }

val buildRustWearArm64 = registerRustWearBuild(
    "buildRustWearArm64", "aarch64-linux-android", "arm64-v8a", "aarch64-linux-android26-clang.cmd",
)
val buildRustWearX8664 = registerRustWearBuild(
    "buildRustWearX8664", "x86_64-linux-android", "x86_64", "x86_64-linux-android26-clang.cmd",
)
tasks.named("preBuild").configure { dependsOn(buildRustWearArm64, buildRustWearX8664) }

base.archivesName.set("AudifyWearRust")
