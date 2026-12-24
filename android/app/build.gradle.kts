plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "app.hopdesk"
    compileSdk = 36
    ndkVersion = "29.0.14206865"

    defaultConfig {
        applicationId = "app.hopdesk"
        minSdk = 26
        targetSdk = 36
        versionName = "0.2.0"
        // 1.2.3 is 10203, so that each release counts as newer than the last.
        val (major, minor, patch) = versionName!!.substringBefore("-").split(".").map { it.toInt() }
        versionCode = major * 10000 + minor * 100 + patch
    }
    buildFeatures { buildConfig = true }
    // The release workflow gives the keystore. Without it, a release build is
    // not signed and does not install.
    val keystore = System.getenv("HOPDESK_KEYSTORE")
    if (keystore != null) {
        signingConfigs.create("release") {
            storeFile = file(keystore)
            storePassword = System.getenv("HOPDESK_KEYSTORE_PASSWORD")
            keyAlias = "hopdesk"
            keyPassword = System.getenv("HOPDESK_KEYSTORE_PASSWORD")
        }
    }
    buildTypes {
        release {
            signingConfig = signingConfigs.findByName("release")
            isMinifyEnabled = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "keep.pro")
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
    sourceSets["main"].jniLibs.srcDir(layout.buildDirectory.dir("rust"))
    sourceSets["main"].assets.srcDir("../../licenses") // the app includes the SDK
}

dependencies {
    implementation("com.google.zxing:core:3.5.3") // reads the QR code, on the phone
    testImplementation("junit:junit:4.13.2")
}

// The Rust half. `-Pabis=arm64-v8a,x86_64` builds for more than phones.
val rust = tasks.register<Exec>("rust") {
    val out = layout.buildDirectory.dir("rust").get().asFile
    val abis = (findProperty("abis") as String? ?: "arm64-v8a").split(",")
    workingDir = rootDir.parentFile
    environment("ANDROID_NDK_HOME", android.ndkDirectory.path)
    commandLine(
        listOf("cargo", "ndk", "-P", "26", "-o", out.path) + abis.flatMap { listOf("-t", it) } +
            listOf("build", "--release", "--locked", "-p", "hopdesk-android"),
    )
}
tasks.named("preBuild") { dependsOn(rust) }
