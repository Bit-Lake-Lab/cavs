plugins {
    // Lets Gradle auto-provision the Java 22 toolchain when the runner
    // doesn't already have one.
    id("org.gradle.toolchains.foojay-resolver-convention") version "1.0.0"
}

rootProject.name = "cavs-sdk"
