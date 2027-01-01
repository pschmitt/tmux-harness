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

// The commit and its time, by which the app knows what is newer (docs/android.md)
val commit = providers.exec {
    commandLine("git", "-C", rootProject.projectDir.path, "log", "-1", "--format=%H %cI")
    isIgnoreExitValue = true
}.standardOutput.asText.get().trim().split(' ').takeIf { it.size == 2 } ?: listOf("", "")

// Speech recognition with Gemini Nano, by a library of Google's that is not free: -PmlKit=false builds without it
val mlKit = providers.gradleProperty("mlKit").getOrElse("true").toBoolean()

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
        // The device test updates to a build that is newer than its first one; checkReleaseVersion takes none of those
        versionCode = commits + (providers.gradleProperty("newerBy").orNull?.toInt() ?: 0)
        buildConfigField("String", "COMMIT", "\"${commit[0]}\"")
        buildConfigField("String", "COMMITTED", "\"${commit[1]}\"")
        // Only a release updates itself, and only to what has its signature
        buildConfigField("String", "UPDATE_API", "\"\"")
        buildConfigField("String", "UPDATE_FILES", "\"\"")
        buildConfigField("String", "CERTIFICATE", "\"51db25f7952a1cf5ced1b8df3f59204fdf097cd8d8116b5cff940a511e6569d3\"")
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
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            buildConfigField("String", "UPDATE_API", "\"https://api.github.com/repos/pschmitt/tmux-harness\"")
            buildConfigField("String", "UPDATE_FILES", "\"https://github.com/pschmitt/tmux-harness/releases/download/latest\"")
            signingConfig = signingConfigs.getByName("debug")
        }
        // The release, but it trusts the certificates of the test's own server, and the test can look into its page
        create("e2e") {
            initWith(getByName("debug"))
            applicationIdSuffix = ".e2e"
            matchingFallbacks += "debug"
            // Its updates come from the test, whatever key it is signed with
            buildConfigField("String", "COMMIT", "\"${"1".repeat(40)}\"")
            buildConfigField("String", "COMMITTED", "\"2026-01-01T00:00:00+00:00\"")
            buildConfigField("String", "UPDATE_API", "\"https://localhost:8445/api\"")
            buildConfigField("String", "UPDATE_FILES", "\"https://localhost:8445/files\"")
            buildConfigField("String", "CERTIFICATE", "\"\"")
        }
    }
    // The test has one of its own, in src/e2e
    for (type in listOf("debug", "release")) sourceSets.getByName(type).kotlin.directories.add(if (mlKit) "src/mlkit/java" else "src/nomlkit/java")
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
        // AppCompat only comes along with Google's library; Android's own views do here
        disable += listOf(
            "AppCompatCustomView", "UseAppTint", "UseCompatLoadingForColorStateLists", "UseCompatLoadingForDrawables",
            "UseCompatTextViewDrawableXml", "UseSwitchCompatOrMaterialCode", "UseSwitchCompatOrMaterialXml",
        )
    }
}

kotlin.compilerOptions {
    jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17
    allWarningsAsErrors = true
}

dependencies {
    implementation(project(":shell"))
    implementation("androidx.activity:activity-ktx:1.13.1")
    implementation("androidx.core:core-ktx:1.18.0")
    implementation("androidx.browser:browser:1.10.0")
    implementation("androidx.webkit:webkit:1.18.0")
    // Updates without a question, for who has it
    implementation("dev.rikka.shizuku:api:13.1.5")
    implementation("dev.rikka.shizuku:provider:13.1.5")
    if (mlKit) for (type in listOf("debug", "release")) add("${type}Implementation", "com.google.mlkit:genai-speech-recognition:1.0.0-beta1")
    testImplementation("junit:junit:4.13.2")
    // Android's own is empty in unit tests
    testImplementation("org.json:json:20250517")
}

// What the shrinker took away is missing only in the release, which no test starts
val checkStartedByName = tasks.register<Exec>("checkStartedByName") {
    commandLine(rootProject.file("scripts/check-started-by-name.sh").path, layout.buildDirectory.get().asFile.path)
}
tasks.matching { it.name == "assembleRelease" }.configureEach { finalizedBy(checkStartedByName) }

// The release workflow runs it before it publishes anything
tasks.register<Exec>("checkReleaseVersion") {
    dependsOn("assembleRelease")
    commandLine(rootProject.file("scripts/check-apk-version.sh").path, layout.buildDirectory.file("outputs/apk/release/app-release.apk").get().asFile.path)
}
