package mu.gallifree.allonzy

import android.app.Application
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context

class AllonzyApp : Application() {
    override fun onCreate() {
        super.onCreate()
        System.loadLibrary("allonzy_android")
        Native.init(Platform(this), filesDir.path, applicationInfo.nativeLibraryDir)
    }
}

/** Called by `crates/allonzy-android/src/bridge.rs`, on any thread. */
class Platform(private val context: Context) {
    fun setUpAccess() = Access.setUp(context)

    fun startAccess() = Access.start(context)

    fun copy(text: String) =
        context.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText(null, text))
}
