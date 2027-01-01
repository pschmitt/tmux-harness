plugins {
    id("com.android.library")
    id("maven-publish")
}

// The version is the number of commits, as the app's version code. .github/workflows/android-shell.yml publishes one
// for each change of this folder, and never one twice (docs/android.md)
group = "dev.pschmitt.tmuxharness"
version = "1." + (
    providers.exec {
        commandLine(rootProject.file("scripts/version-code.sh").path)
        isIgnoreExitValue = true
    }.standardOutput.asText.get().trim().ifEmpty { "0" }
    )

android {
    namespace = "dev.pschmitt.tmuxharness.shell"
    compileSdk = 36
    buildToolsVersion = "36.0.0"
    // Two apps have these resources among their own
    resourcePrefix = "shell_"

    // Android 10, as the app; TermuxPP runs on older ones too and does not offer the page there
    defaultConfig.minSdk = 29
    testBuildType = "release"
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    lint {
        warningsAsErrors = true
        disable += listOf("UnusedAttribute", "GradleDependency", "AndroidGradlePluginVersion", "NewerVersionAvailable", "ObsoleteLintCustomCheck")
        // It is for the app to say
        disable += "RtlEnabled"
    }
    publishing.singleVariant("release") { withSourcesJar() }
}

kotlin {
    compilerOptions {
        jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17
        allWarningsAsErrors = true
    }
}

// No newer than TermuxPP can take: later ones need a higher minSdk than it has. The app itself has newer ones
dependencies {
    api("androidx.activity:activity-ktx:1.13.1")
    implementation("androidx.core:core-ktx:1.16.0")
    implementation("androidx.browser:browser:1.10.0")
    implementation("androidx.webkit:webkit:1.18.0")
    testImplementation("junit:junit:4.13.2")
    // Android's own is empty in unit tests
    testImplementation("org.json:json:20250517")
}

publishing {
    publications.register<MavenPublication>("release") {
        artifactId = "shell"
        afterEvaluate { from(components["release"]) }
        pom {
            name = "tmux-harness shell"
            description = "The page of tmux-harness in the window of an Android app"
            url = "https://github.com/pschmitt/tmux-harness"
            licenses { license { name = "GPL-3.0-only" } }
        }
    }
    // The branch `maven`, checked out somewhere
    repositories.maven(providers.gradleProperty("mavenBranch").orElse(layout.buildDirectory.dir("maven").map { it.asFile.path })) { name = "branch" }
}
