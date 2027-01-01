# Shizuku starts it by its name, in a process of its own
-keep class dev.pschmitt.tmuxharness.ShellInstaller { public <init>(); }
# ML Kit starts it by its name too, but its own rule keeps only the class: since version 9 of the Android Gradle plugin
# that is without the constructor, and every use of ML Kit crashes. scripts/check-started-by-name.sh looks for such ones
-keep class * implements com.google.firebase.components.ComponentRegistrar { public <init>(); }
