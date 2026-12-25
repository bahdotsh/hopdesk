package app.hopdesk

import android.animation.ValueAnimator
import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.PointF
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
@SuppressLint("ViewConstructor")
class Pad(context: Context, private val look: Look, private val typed: () -> Unit) : View(context) {
    private val dp = resources.displayMetrics.density
    private val late: Runnable = Runnable { fingers.late(SystemClock.uptimeMillis()) }
    private val ink = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = look.soft
        textSize = 14 * resources.displayMetrics.scaledDensity
        textAlign = Paint.Align.CENTER
    }
    private val dot = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = look.line
        strokeWidth = look.dp(2f)
        strokeCap = Paint.Cap.ROUND
    }
    private val touch = Paint(Paint.ANTI_ALIAS_FLAG)
    private var dots = FloatArray(0)

    // What is drawn under the fingers. None of it waits for, or holds up, what is sent.
    private var points = FloatArray(0) // x and y of each
    private var touching = 0
    private val last = PointF()
    private var down = false
    private var clickedAt = 0L
    private val clicked = PointF()
    private var usedAt = 0L
    private val fingers: Fingers = Fingers(object : Fingers.Hands {
        override fun moved(dx: Double, dy: Double) = Native.moved(dx, dy)
        override fun scrolled(dx: Double, dy: Double) = Native.scrolled(dx, dy)
        override fun swiped(way: Fingers.Way) {
            Native.swiped(way.ordinal.toByte())
            typed()
        }
        override fun button(button: Int, down: Boolean) {
            Native.button(button.toByte(), down)
            this@Pad.down = down
            if (down) {
                clicked.set(last)
                clickedAt = SystemClock.uptimeMillis()
            }
            invalidate()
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
        background = look.plate(look.panel, look.line, 22)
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

    override fun onSizeChanged(w: Int, h: Int, oldW: Int, oldH: Int) {
        val (step, edge) = look.dp(26f) to look.dp(22f)
        val across = ((w - 2 * edge) / step).toInt()
        val along = ((h - 2 * edge) / step).toInt()
        if (across < 1 || along < 1) return
        val (left, top) = (w - across * step) / 2 to (h - along * step) / 2
        dots = FloatArray((across + 1) * (along + 1) * 2)
        var i = 0
        for (row in 0..along) for (column in 0..across) {
            dots[i++] = left + column * step
            dots[i++] = top + row * step
        }
    }

    override fun onDraw(canvas: Canvas) {
        val now = SystemClock.uptimeMillis()
        val moves = ValueAnimator.areAnimatorsEnabled()
        var more = false
        canvas.drawPoints(dots, dot)
        // How to use it, until it is used.
        val told = when {
            usedAt == 0L -> 1f
            !moves -> 0f
            else -> 1f - (now - usedAt) / FADE
        }
        if (told > 0f) {
            ink.alpha = (told * 255).toInt()
            HINTS.forEachIndexed { i, line ->
                canvas.drawText(line, width / 2f, height / 2f + (i - 1.7f) * ink.textSize * 1.8f, ink)
            }
            more = usedAt != 0L
        }
        val wide = look.dp(24f)
        for (i in 0 until touching) {
            val (x, y) = points[2 * i] to points[2 * i + 1]
            touch.style = Paint.Style.FILL
            touch.color = look.faint(look.accent, if (down) 0x66 else 0x2E)
            canvas.drawCircle(x, y, wide, touch)
            touch.style = Paint.Style.STROKE
            touch.strokeWidth = look.dp(1.5f)
            touch.color = look.faint(look.accent, 0xB0)
            canvas.drawCircle(x, y, wide, touch)
        }
        // A click, as a ring that grows from where it was.
        val since = (now - clickedAt) / RING
        if (moves && clickedAt != 0L && since < 1f) {
            touch.style = Paint.Style.STROKE
            touch.strokeWidth = look.dp(2f)
            touch.color = look.faint(look.accent, ((1f - since) * 0xC0).toInt())
            canvas.drawCircle(clicked.x, clicked.y, wide + since * look.dp(30f), touch)
            more = true
        }
        if (more) postInvalidateOnAnimation()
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
        // Only now, when it is sent, what is drawn.
        mark(e, gone)
        return true
    }

    private fun mark(e: MotionEvent, gone: Int) {
        touching = 0
        if (points.size < 2 * e.pointerCount) points = FloatArray(2 * e.pointerCount)
        var (x, y) = 0f to 0f
        if (e.actionMasked != MotionEvent.ACTION_CANCEL) for (i in 0 until e.pointerCount) {
            if (i == gone) continue
            points[2 * touching] = e.getX(i)
            points[2 * touching + 1] = e.getY(i)
            x += e.getX(i)
            y += e.getY(i)
            touching++
        }
        if (touching > 0) last.set(x / touching, y / touching)
        if (usedAt == 0L) usedAt = SystemClock.uptimeMillis()
        invalidate()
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
        private const val FADE = 250f
        private const val RING = 280f
        private val HINTS = listOf(
            "Tap to click", "Tap with two fingers to right-click",
            "Move two fingers to scroll", "Swipe up with three to see all windows",
            "Tap, then hold, to drag",
        )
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
