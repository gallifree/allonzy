package mu.gallifree.allonzy

/** Implemented in `crates/allonzy-android/src/bridge.rs`. */
object Native {
    @JvmStatic external fun init(platform: Platform, files: String, libs: String)
    @JvmStatic external fun startService()
    @JvmStatic external fun insets(left: Int, top: Int, right: Int, bottom: Int)
    @JvmStatic external fun message(message: String)
    /** Returns an error message, or an empty string. */
    @JvmStatic external fun pair(port: Int, code: String): String
    /** Returns an error message, or an empty string. */
    @JvmStatic external fun startHelper(port: Int): String
}
