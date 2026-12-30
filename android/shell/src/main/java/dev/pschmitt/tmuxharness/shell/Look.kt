package dev.pschmitt.tmuxharness.shell

import kotlin.math.pow

/** The colours of what the app shows over the page: its ground and accent are the page's, the others come from them. */
class Look(val ground: Int, val dark: Boolean, val act: Int) {
    private val ink = if (dark) WHITE else BLACK
    val sheet = mix(ground, ink, if (dark) 0.05 else 0.0)

    /** Buttons that are not the main one, and what has no picture yet. */
    val knob = mix(sheet, ink, if (dark) 0.1 else 0.07)
    val text = mix(ink, sheet, 0.1)
    val quiet = mix(ink, sheet, if (dark) 0.3 else 0.35)
    val onAct = if (contrast(act, WHITE) >= 4.5) WHITE else BLACK

    companion object {
        const val WHITE = -1
        const val BLACK = 0xff shl 24

        private fun mix(one: Int, other: Int, share: Double): Int {
            val part = { shift: Int -> ((one shr shift and 0xff) * (1 - share) + (other shr shift and 0xff) * share).toInt() shl shift }
            return part(16) or part(8) or part(0) or BLACK
        }

        /** As the WCAG counts it. */
        fun contrast(one: Int, other: Int): Double {
            val (dim, bright) = listOf(light(one), light(other)).sorted()
            return (bright + 0.05) / (dim + 0.05)
        }

        private fun light(color: Int): Double {
            val part = { shift: Int -> ((color shr shift and 0xff) / 255.0).let { if (it <= 0.04045) it / 12.92 else ((it + 0.055) / 1.055).pow(2.4) } }
            return 0.2126 * part(16) + 0.7152 * part(8) + 0.0722 * part(0)
        }
    }
}
