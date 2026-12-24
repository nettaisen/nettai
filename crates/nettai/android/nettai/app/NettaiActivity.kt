package nettai.app

import android.os.Bundle
import kotlin.math.roundToInt

/** The app's activity: tayne's, which loads the library and runs its android_main (crates/nettai/src/activity.rs). */
class NettaiActivity : tayne.Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        askForEvenRate()
    }

    /**
     * A display whose fastest rate is no multiple of 60 Hz (90, 144) can't show the battle's 60 ticks a second
     * evenly, and leaves less time for each frame: it is asked for its 60 Hz. Any other keeps its own.
     */
    private fun askForEvenRate() {
        @Suppress("DEPRECATION")
        val display = windowManager.defaultDisplay
        val size = display.mode
        val rates = display.supportedModes
            .filter { it.physicalWidth == size.physicalWidth && it.physicalHeight == size.physicalHeight }
            .map { it.refreshRate }
        val fastest = rates.maxOrNull() ?: return
        val even = rates.find { it.roundToInt() == 60 } ?: return
        if (fastest.roundToInt() % 60 != 0) {
            window.attributes = window.attributes.apply { preferredRefreshRate = even }
        }
    }
}
