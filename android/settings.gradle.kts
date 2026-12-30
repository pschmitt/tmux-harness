// Google's mirror of Maven Central first: Maven Central itself limits how often CI may ask
val mirror = "https://maven-central.storage-download.googleapis.com/maven2/"

pluginManagement {
    repositories {
        google()
        maven("https://maven-central.storage-download.googleapis.com/maven2/")
        mavenCentral()
        gradlePluginPortal()
    }
}
dependencyResolutionManagement {
    repositoriesMode = RepositoriesMode.FAIL_ON_PROJECT_REPOS
    repositories {
        google()
        maven(mirror)
        mavenCentral()
    }
}

rootProject.name = "tmux-harness"
include(":app", ":shell")
