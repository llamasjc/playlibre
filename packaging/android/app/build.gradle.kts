plugins {
    id("com.android.application")
}

val firebase = file("google-services.json").takeIf { it.exists() }?.let {
    groovy.json.JsonSlurper().parse(it) as Map<*, *>
}

android {
    namespace = "net.playlibre.app"
    compileSdk = 36

    defaultConfig {
        applicationId = "net.playlibre.app"
        minSdk = 26
        targetSdk = 36
        versionCode = (System.getenv("VERSION_CODE") ?: "1").toInt()
        versionName = System.getenv("VERSION") ?: "dev"
        ndk {
            // ANDROID_ABIS: only for test builds (the nightly emulator run adds x86_64).
            abiFilters += System.getenv("ANDROID_ABIS")?.split(",") ?: listOf("arm64-v8a", "armeabi-v7a")
            debugSymbolLevel = "SYMBOL_TABLE"
        }
        firebase?.let { json ->
            val project = json["project_info"] as Map<*, *>
            val client = (json["client"] as List<*>).map { it as Map<*, *> }.first {
                val info = it["client_info"] as Map<*, *>
                (info["android_client_info"] as Map<*, *>)["package_name"] == applicationId
            }
            val key = (client["api_key"] as List<*>).first() as Map<*, *>
            resValue("string", "google_app_id", (client["client_info"] as Map<*, *>)["mobilesdk_app_id"] as String)
            resValue("string", "gcm_defaultSenderId", project["project_number"] as String)
            resValue("string", "project_id", project["project_id"] as String)
            resValue("string", "google_api_key", key["current_key"] as String)
        }
    }

    buildFeatures {
        resValues = true
    }

    System.getenv("ANDROID_NDK_LATEST_HOME")?.let { ndkPath = it }

    val keystore = System.getenv("ANDROID_KEYSTORE")

    signingConfigs {
        if (keystore != null) {
            create("release") {
                storeFile = file(keystore)
                storePassword = System.getenv("ANDROID_KEYSTORE_PASSWORD")
                keyAlias = System.getenv("ANDROID_KEY_ALIAS")
                keyPassword = System.getenv("ANDROID_KEY_PASSWORD")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            if (keystore != null) {
                signingConfig = signingConfigs.getByName("release")
            }
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    implementation(platform("org.jetbrains.kotlin:kotlin-bom:1.8.22"))
    implementation("androidx.appcompat:appcompat:1.7.0")
    implementation("androidx.games:games-activity:4.4.0")
    implementation("com.google.firebase:firebase-messaging:26.0.3")
}
