plugins {
    id("com.android.application")
}

// The version of the workspace, whose page and gateway it belongs to
val release = Regex("""(?m)^version = "(\d+)\.(\d+)\.(\d+)"""").find(providers.fileContents(rootProject.layout.projectDirectory.file("../Cargo.toml")).asText.get())!!

// Outside a full checkout nothing can be told, and nothing is published from there: checkReleaseVersion refuses it
val commits = providers.exec {
    commandLine(rootProject.file("scripts/version-code.sh").path)
    isIgnoreExitValue = true
}.standardOutput.asText.get().trim().toIntOrNull() ?: 1

android {
    namespace = "dev.pschmitt.tmuxharness"
    compileSdk = 36
    // As in flake.nix: Gradle cannot fetch another there
    buildToolsVersion = "36.0.0"

    defaultConfig {
        applicationId = "dev.pschmitt.tmuxharness"
        // Android 10: an app can keep a part of the left edge for itself from there on
        minSdk = 29
        targetSdk = 36
        val (major, minor, patch) = release.destructured
        versionName = "$major.$minor.$patch"
        versionCode = commits
    }

    signingConfigs.getByName("debug") {
        // The key for releases is in the CI's secrets; docs/android.md
        System.getenv("CI_KEYSTORE_PATH")?.let { path ->
            storeFile = file(path)
            storePassword = System.getenv("CI_KEYSTORE_PASSWORD")
            keyAlias = System.getenv("CI_KEY_ALIAS")
            keyPassword = System.getenv("CI_KEY_PASSWORD")
        }
    }

    buildTypes {
        debug { applicationIdSuffix = ".debug" }
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"))
            signingConfig = signingConfigs.getByName("debug")
        }
        // The release, but it trusts the certificates of the test's own server, and the test can look into its page
        create("e2e") {
            initWith(getByName("debug"))
            applicationIdSuffix = ".e2e"
            matchingFallbacks += "debug"
        }
    }
    // Its unit tests are the ones that the CI runs; without this there are only those of the debug build
    testBuildType = "release"
    buildFeatures.buildConfig = true
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    lint {
        warningsAsErrors = true
        // Renovate tells of newer versions
        disable += listOf("UnusedAttribute", "MergeRootFrame", "GradleDependency", "AndroidGradlePluginVersion", "NewerVersionAvailable", "OldTargetApi")
        // About checks that a library brings for calls that are not used here
        disable += "ObsoleteLintCustomCheck"
    }
}

kotlin.compilerOptions {
    jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17
    allWarningsAsErrors = true
}

dependencies {
    implementation("androidx.activity:activity-ktx:1.12.4")
    implementation("androidx.core:core-ktx:1.17.0")
    implementation("androidx.browser:browser:1.9.0")
    implementation("androidx.webkit:webkit:1.15.0")
    testImplementation("junit:junit:4.13.2")
    // Android's own is empty in unit tests
    testImplementation("org.json:json:20250517")
}

// The release workflow runs it before it publishes anything
tasks.register<Exec>("checkReleaseVersion") {
    dependsOn("assembleRelease")
    commandLine(rootProject.file("scripts/check-apk-version.sh").path, layout.buildDirectory.file("outputs/apk/release/app-release.apk").get().asFile.path)
}
