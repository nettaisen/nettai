# What native code calls by name through JNI, which R8 can't see: the app's Kotlin (NettaiAwake
# and NettaiHaptics, and their native methods), tayne's Files, kickup's Kickup, anypad's
# Gamepads, GameActivity's (its C calls into it), and the certificate verifier's (rustls-platform-verifier's
# Kotlin, which reqwest's checks call).
-keep class nettai.** { *; }
-keep class anypad.Gamepads { *; }
-keep class kickup.Kickup { *; }
-keep class tayne.Files { *; }
-keep class com.google.androidgamesdk.** { *; }
-keep class org.rustls.platformverifier.** { *; }
