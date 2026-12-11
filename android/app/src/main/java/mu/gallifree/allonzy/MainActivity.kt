package mu.gallifree.allonzy

import android.Manifest
import android.content.Intent
import android.os.Bundle
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import com.google.androidgamesdk.GameActivity

/** Shows the egui frontend, which is drawn by `crates/allonzy-android/src/main_loop.rs`. */
class MainActivity : GameActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        WindowCompat.setDecorFitsSystemWindows(window, false)
        ViewCompat.setOnApplyWindowInsetsListener(window.decorView) { view, insets ->
            val space = insets.getInsets(
                WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout() or WindowInsetsCompat.Type.ime(),
            )
            Native.insets(space.left, space.top, space.right, space.bottom)
            ViewCompat.onApplyWindowInsets(view, insets)
        }
        if (savedInstanceState == null) requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 0)
        ContextCompat.startForegroundService(this, Intent(this, AllonzyService::class.java))
    }
}
