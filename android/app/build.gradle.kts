import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// Local build defaults from the gitignored `secrets.properties` (never committed).
val localSecrets = Properties().also { props ->
    val f = rootProject.file("secrets.properties")
    if (f.isFile) f.inputStream().use { stream -> props.load(stream) }
}
fun secretField(name: String, fallback: String = ""): String =
    "\"" + (localSecrets.getProperty(name)?.takeIf { it.isNotBlank() } ?: fallback).replace("\\", "\\\\").replace("\"", "\\\"") + "\""

val licenseAssets = tasks.register<Sync>("licenseAssets") {
    from(rootProject.file("..")) {
        include("LICENSE", "LICENSES/**")
    }
    into(layout.buildDirectory.dir("generated/licenseAssets"))
}

// The 1.8 MB Silero VAD model lives once at the repo root (shared with the Rust
// include_bytes! build); Gradle stages it into the APK assets as vad/silero_vad.onnx.
val vadAssets = tasks.register<Sync>("vadAssets") {
    from(rootProject.file("../assets/models/silero-vad")) {
        include("silero_vad.onnx")
    }
    into(layout.buildDirectory.dir("generated/vadAssets/vad"))
}

android {
    sourceSets.getByName("main").assets.srcDir(layout.buildDirectory.dir("generated/licenseAssets"))
    sourceSets.getByName("main").assets.srcDir(layout.buildDirectory.dir("generated/vadAssets"))
    namespace = "com.workdive.overlay"
    compileSdk = 36

    defaultConfig {
        applicationId = "com.workdive.overlay"
        minSdk = 33
        targetSdk = 36
        versionCode = 2
        versionName = "0.7.15"
        buildConfigField("String", "DEFAULT_MODEL_ENDPOINT", secretField("DEFAULT_MODEL_ENDPOINT", "https://api.deepseek.com/chat/completions"))
        buildConfigField("String", "DEFAULT_MODEL_ID", secretField("DEFAULT_MODEL_ID", "deepseek-chat"))
        buildConfigField("String", "DEFAULT_MODEL_API_KEY", secretField("DEFAULT_MODEL_API_KEY", ""))
    }

    buildFeatures {
        buildConfig = true
    }

    buildTypes {
        debug {
            applicationIdSuffix = ".debug"
            isDebuggable = true
        }
        release {
            isMinifyEnabled = false
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    androidResources {
        // The SenseVoice checkpoint is downloaded after install (see SpeechModel),
        // so the APK no longer carries the 228 MB model.
        ignoreAssetsPattern = "!parts"
    }

    packaging {
        jniLibs {
            useLegacyPackaging = true
        }
        resources {
            excludes += setOf("META-INF/*.kotlin_module", "META-INF/AL2.0", "META-INF/LGPL2.1")
        }
    }
}

dependencies {
    // On-device streaming ASR (Apache-2.0), trimmed to arm64-v8a.
    // Pinned to 1.11.2: 2.x rejects the 2023-02 zipformer exports we ship.
    implementation(files("libs/sherpa-onnx-arm64.aar"))
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")
    implementation("com.squareup.okhttp3:okhttp:4.12.0")
    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20240303")
    testImplementation("com.squareup.okhttp3:mockwebserver:4.12.0")
}

tasks.named("preBuild") { dependsOn(licenseAssets, vadAssets) }
