package app.hopdesk

import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.icu.text.BreakIterator
import android.os.SystemClock
import android.text.InputType
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputMethodManager

/** The trackpad, and what the phone's keyboard types into. */
class Pad(context: Context, private val typed: () -> Unit) : View(context) {
    private val dp = resources.displayMetrics.density
    private val late: Runnable = Runnable { fingers.late(SystemClock.uptimeMillis()) }
    private val ink = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = 0xFF6B7783.toInt()
        textSize = 14 * resources.displayMetrics.scaledDensity
        textAlign = Paint.Align.CENTER
    }
    private val fingers: Fingers = Fingers(object : Fingers.Hands {
        override fun moved(dx: Double, dy: Double) = Native.moved(dx, dy)
        override fun scrolled(dx: Double, dy: Double) = Native.scrolled(dx, dy)
        override fun button(button: Int, down: Boolean) {
            Native.button(button.toByte(), down)
            if (!down) typed()
        }
        override fun wake(at: Long) {
            removeCallbacks(late)
            postDelayed(late, at - SystemClock.uptimeMillis())
        }
    })

    init {
        isFocusable = true
        isFocusableInTouchMode = true
        contentDescription = "Trackpad"
        setBackgroundColor(0xFF1A2027.toInt())
    }

    fun cancel() = fingers.cancel()

    fun toggleKeyboard() {
        requestFocus()
        val keyboard = context.getSystemService(InputMethodManager::class.java)
        if (rootWindowInsets?.isKeyboardUp() == true) {
            keyboard.hideSoftInputFromWindow(windowToken, 0)
        } else {
            keyboard.showSoftInput(this, 0)
        }
    }

    override fun onDraw(canvas: Canvas) {
        val lines = listOf("Tap to click, with two fingers to right-click", "Two fingers scroll", "Tap, then hold, to drag")
        lines.forEachIndexed { i, line ->
            canvas.drawText(line, width / 2f, height / 2f + (i - 1) * ink.textSize * 1.7f, ink)
        }
    }

    // A trackpad has no single thing to press, so there is no click to perform.
    @android.annotation.SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(e: MotionEvent): Boolean {
        // Each touch as it happens, not once a frame.
        if (e.actionMasked == MotionEvent.ACTION_DOWN) requestUnbufferedDispatch(e)
        val gone = when (e.actionMasked) {
            MotionEvent.ACTION_POINTER_UP, MotionEvent.ACTION_UP -> e.actionIndex
            else -> -1
        }
        val here = (0 until e.pointerCount).filter { it != gone }
        fun middle(at: (Int) -> Float) =
            if (here.isEmpty()) 0f else here.map(at).average().toFloat() / dp
        when (e.actionMasked) {
            MotionEvent.ACTION_CANCEL -> fingers.cancel()
            MotionEvent.ACTION_MOVE -> {
                for (h in 0 until e.historySize) {
                    val x = middle { e.getHistoricalX(it, h) }
                    val y = middle { e.getHistoricalY(it, h) }
                    fingers.moved(here.size, x, y, e.getHistoricalEventTime(h))
                }
                fingers.moved(here.size, middle(e::getX), middle(e::getY), e.eventTime)
            }
            else -> fingers.changed(here.size, middle(e::getX), middle(e::getY), e.eventTime)
        }
        return true
    }

    // -- the keyboard -------------------------------------------------------

    override fun onCheckIsTextEditor() = true

    /** It must not learn from, or keep, what is typed to another computer. */
    override fun onCreateInputConnection(info: EditorInfo): InputConnection {
        info.inputType = InputType.TYPE_CLASS_TEXT or
            InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS or
            InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
        info.imeOptions = EditorInfo.IME_ACTION_NONE or
            EditorInfo.IME_FLAG_NO_FULLSCREEN or
            EditorInfo.IME_FLAG_NO_EXTRACT_UI or
            EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
        return Typing()
    }

    private inner class Typing : BaseInputConnection(this, false) {
        /** Letters still being put together, as in Chinese. Sent when chosen. */
        private var unfinished = ""

        override fun commitText(text: CharSequence, cursor: Int): Boolean {
            unfinished = ""
            send(text.toString())
            return true
        }

        override fun setComposingText(text: CharSequence, cursor: Int): Boolean {
            unfinished = text.toString()
            return true
        }

        override fun finishComposingText(): Boolean {
            val text = unfinished
            unfinished = ""
            if (text.isNotEmpty()) send(text)
            return true
        }

        override fun deleteSurroundingText(before: Int, after: Int): Boolean {
            repeat(before) { press("Backspace") }
            repeat(after) { press("Delete") }
            return true
        }

        override fun performEditorAction(action: Int): Boolean {
            press("Enter")
            return true
        }

        override fun sendKeyEvent(e: KeyEvent): Boolean = this@Pad.dispatchKeyEvent(e)
    }

    private fun send(text: String) {
        for (part in parts(text)) Native.text(part)
        typed()
    }

    fun press(name: String) {
        Native.key(name, true)
        Native.key(name, false)
        typed()
    }

    override fun onKeyDown(code: Int, e: KeyEvent): Boolean {
        val name = KEYS[code]
        if (name != null) {
            press(name)
            return true
        }
        val char = e.unicodeChar and android.view.KeyCharacterMap.COMBINING_ACCENT_MASK
        if (char == 0 || e.isSystem) return super.onKeyDown(code, e)
        send(String(Character.toChars(char)))
        return true
    }

    companion object {
        private val KEYS = mapOf(
            KeyEvent.KEYCODE_DEL to "Backspace",
            KeyEvent.KEYCODE_FORWARD_DEL to "Delete",
            KeyEvent.KEYCODE_ENTER to "Enter",
            KeyEvent.KEYCODE_NUMPAD_ENTER to "Enter",
            KeyEvent.KEYCODE_TAB to "Tab",
            KeyEvent.KEYCODE_ESCAPE to "Esc",
            KeyEvent.KEYCODE_DPAD_LEFT to "Left",
            KeyEvent.KEYCODE_DPAD_RIGHT to "Right",
            KeyEvent.KEYCODE_DPAD_UP to "Up",
            KeyEvent.KEYCODE_DPAD_DOWN to "Down",
            KeyEvent.KEYCODE_MOVE_HOME to "Home",
            KeyEvent.KEYCODE_MOVE_END to "End",
            KeyEvent.KEYCODE_PAGE_UP to "PageUp",
            KeyEvent.KEYCODE_PAGE_DOWN to "PageDown",
        )

        /** What fits one message, without cutting an emoji or an accent off. */
        fun parts(text: String): List<String> {
            val whole = BreakIterator.getCharacterInstance().apply { setText(text) }
            val out = mutableListOf<String>()
            var part = ""
            var from = whole.first()
            while (true) {
                val to = whole.next()
                if (to == BreakIterator.DONE) break
                val next = text.substring(from, to)
                if ((part + next).codePointCount(0, part.length + next.length) > 8) {
                    if (part.isNotEmpty()) out += part
                    part = ""
                }
                part += next
                from = to
            }
            if (part.isNotEmpty()) out += part
            return out
        }
    }
}
