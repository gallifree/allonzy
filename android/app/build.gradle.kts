plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "mu.gallifree.allonzy"
    compileSdk = 36

    defaultConfig {
        applicationId = "mu.gallifree.allonzy"
        minSdk = 33
        targetSdk = 36
        versionCode = 1
        // the version of allonzy
        versionName = Regex("""(?m)^version = "(.+)"""").find(rootProject.file("../Cargo.toml").readText())!!.groupValues[1]
        ndk { abiFilters += "arm64-v8a" }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            // not for app stores
            signingConfig = signingConfigs.getByName("debug")
        }
    }

    // liballonzy_helper.so is an executable, which has to be a file
    packaging { jniLibs { useLegacyPackaging = true } }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlin { compilerOptions { jvmTarget.set(org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17) } }
}

dependencies {
    // the version android-activity (crates/allonzy-android) is made for; must not use prefab
    implementation("androidx.games:games-activity:4.4.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.core:core-ktx:1.17.0")
}

val buildRust by tasks.registering(Exec::class) {
    commandLine(rootProject.file("../scripts/build-android.sh"))
    environment("ANDROID_HOME", android.sdkDirectory.absolutePath)
    // a Rust installation to use instead of the default one
    providers.gradleProperty("flip.cargo").orNull?.let { environment("CARGO", it) }
    providers.gradleProperty("flip.rustupHome").orNull?.let { environment("RUSTUP_HOME", it) }
}
tasks.named("preBuild") { dependsOn(buildRust) }
