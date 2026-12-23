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
        versionCode = 1
        versionName = "0.2.0"
    }
    buildFeatures { buildConfig = true }
    buildTypes {
        release {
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
