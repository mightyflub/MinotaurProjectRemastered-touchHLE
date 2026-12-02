/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 */
package org.touchhle.android

import android.app.Activity
import android.app.ActivityOptions
import android.content.Intent
import android.graphics.Color
import android.hardware.display.DisplayManager
import android.os.Bundle
import android.view.Gravity
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.widget.TextView

/**
 * Minotaur Project Remastered: a temporary test for dual-screen devices such
 * as the AYN Thor. It lists the displays, opens [DisplayProbeSecondaryActivity]
 * on every other display, and each screen shows the last pad, key or touch
 * input it received. That tells us whether both screens can stay active and
 * which one the controller's input goes to. Remove before release.
 */
open class DisplayProbeActivity : Activity() {
    private lateinit var text: TextView
    private val info = StringBuilder()
    private var lastInput = "(none yet)"
    private var resumed = false

    open val isPrimaryProbe = true

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        text = TextView(this).apply {
            setTextColor(Color.WHITE)
            setBackgroundColor(if (isPrimaryProbe) Color.rgb(20, 20, 60) else Color.rgb(60, 20, 20))
            textSize = 16f
            gravity = Gravity.TOP or Gravity.START
            setPadding(32, 32, 32, 32)
            isFocusable = true
            isFocusableInTouchMode = true
        }
        setContentView(text)

        val dm = getSystemService(DisplayManager::class.java)
        val here = display?.displayId ?: -1
        info.append(if (isPrimaryProbe) "MAIN PROBE" else "SECOND-SCREEN PROBE")
        info.append(" on display $here\n\n")
        for (d in dm.displays) {
            val m = d.mode
            info.append("Display ${d.displayId}: \"${d.name}\" ${m.physicalWidth}x${m.physicalHeight} @ ${"%.0f".format(m.refreshRate)}Hz flags=${d.flags}\n")
        }
        val presentation = dm.getDisplays(DisplayManager.DISPLAY_CATEGORY_PRESENTATION)
        info.append("Presentation displays: ${presentation.joinToString { it.displayId.toString() }.ifEmpty { "none" }}\n")
        info.append("Pads: ${pads()}\n")

        if (isPrimaryProbe && savedInstanceState == null) {
            for (d in dm.displays) {
                if (d.displayId == here) continue
                try {
                    val options = ActivityOptions.makeBasic().setLaunchDisplayId(d.displayId)
                    val intent = Intent(this, DisplayProbeSecondaryActivity::class.java)
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_MULTIPLE_TASK)
                    startActivity(intent, options.toBundle())
                    info.append("Opened second-screen probe on display ${d.displayId}\n")
                } catch (e: Exception) {
                    info.append("Could not open on display ${d.displayId}: $e\n")
                }
            }
        }
        refresh()
    }

    private fun pads(): String {
        val names = ArrayList<String>()
        val padSources = InputDevice.SOURCE_GAMEPAD or InputDevice.SOURCE_JOYSTICK
        for (id in InputDevice.getDeviceIds()) {
            val device: InputDevice = InputDevice.getDevice(id) ?: continue
            if ((device.sources and padSources) != 0) {
                names.add("\"" + device.name + "\" (id " + id + ")")
            }
        }
        return if (names.isEmpty()) "none" else names.joinToString(", ")
    }

    private fun refresh() {
        text.text = "$info\nResumed: $resumed   Window focus: ${text.hasWindowFocus()}\n" +
            "Last input here: $lastInput\n\nPress pad buttons, move sticks, tap each screen.\n" +
            "B / Back on the main probe closes it."
    }

    private fun note(what: String) {
        lastInput = "$what  (${System.currentTimeMillis() % 100000})"
        refresh()
    }

    override fun onResume() { super.onResume(); resumed = true; refresh() }
    override fun onPause() { super.onPause(); resumed = false; refresh() }
    override fun onWindowFocusChanged(hasFocus: Boolean) { super.onWindowFocusChanged(hasFocus); refresh() }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (event.action == KeyEvent.ACTION_DOWN) {
            note("key ${KeyEvent.keyCodeToString(event.keyCode)} from \"${event.device?.name}\"")
        }
        if (isPrimaryProbe && event.keyCode == KeyEvent.KEYCODE_BACK) return super.dispatchKeyEvent(event)
        return true
    }

    override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean {
        if (event.source and InputDevice.SOURCE_JOYSTICK != 0) {
            note("stick x=%.2f y=%.2f from \"%s\"".format(
                event.getAxisValue(MotionEvent.AXIS_X), event.getAxisValue(MotionEvent.AXIS_Y), event.device?.name))
            return true
        }
        return super.dispatchGenericMotionEvent(event)
    }

    override fun dispatchTouchEvent(event: MotionEvent): Boolean {
        if (event.actionMasked == MotionEvent.ACTION_DOWN) note("touch at %.0f,%.0f".format(event.x, event.y))
        return true
    }
}

class DisplayProbeSecondaryActivity : DisplayProbeActivity() {
    override val isPrimaryProbe = false
}
