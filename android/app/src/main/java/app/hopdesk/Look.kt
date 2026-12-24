package app.hopdesk

import android.annotation.SuppressLint
import android.content.Context
import android.content.res.ColorStateList
import android.content.res.Configuration
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.DashPathEffect
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import android.graphics.Typeface
import android.graphics.drawable.Drawable
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.LayerDrawable
import android.graphics.drawable.RippleDrawable
import android.graphics.drawable.StateListDrawable
import android.os.Build
import android.view.Gravity
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.accessibility.AccessibilityNodeInfo
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView

/** The colours of the settings page on a computer, and what is made of them. */
class Look(private val context: Context) {
    private val density = context.resources.displayMetrics.density

    /** Before Android 10 a phone has no light and dark to choose from. */
    val dark = Build.VERSION.SDK_INT < 29 ||
        context.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES

    /** This and the accent also show before the app has drawn, so they are resources. */
    val ground = context.getColor(R.color.ground)
    val panel = pick(0xFFFFFFFF, 0xFF1D232B)
    val line = pick(0xFFD6DAD5, 0xFF323B47)
    val ink = pick(0xFF1C2430, 0xFFE6E9EE)
    val soft = pick(0xFF5B6675, 0xFF98A3B3)
    val accent = context.getColor(R.color.accent)
    val accentDeep = pick(0xFF084F47, 0xFF2F8F80)
    val onAccent = pick(0xFFFFFFFF, 0xFF0C1F1C)
    val bad = pick(0xFFA3341F, 0xFFFF9A80)
    val medium: Typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)

    private fun pick(light: Long, night: Long) = (if (dark) night else light).toInt()

    fun dp(v: Int) = (v * density).toInt()
    fun dp(v: Float) = v * density

    /** A colour, seen through. */
    fun faint(color: Int, alpha: Int) = color and 0xFFFFFF or (alpha shl 24)

    fun plate(fill: Int, edge: Int = 0, radius: Int = 14, wide: Float = 1f) = GradientDrawable().apply {
        setColor(fill)
        cornerRadius = dp(radius.toFloat())
        if (edge != 0) setStroke(dp(wide).toInt().coerceAtLeast(1), edge)
    }

    /** Shows a touch on what is under it. */
    fun pressed(under: Drawable?, radius: Int): Drawable =
        RippleDrawable(ColorStateList.valueOf(faint(ink, 0x30)), under, plate(Color.WHITE, radius = radius))

    /** A key of a keyboard: lighter on top, and in the accent while it is held. */
    fun cap(): Drawable {
        fun key(face: Int, lip: Int) = LayerDrawable(arrayOf(plate(lip, radius = 10), plate(face, radius = 10)))
            .apply { setLayerInset(1, 0, 0, 0, dp(3)) }
        val states = StateListDrawable().apply {
            addState(intArrayOf(android.R.attr.state_selected), key(accent, accentDeep))
            addState(intArrayOf(), key(panel, line))
        }
        return pressed(states, 10)
    }

    fun capText() = whenIt(android.R.attr.state_selected, onAccent, ink)
    fun thumb() = whenIt(android.R.attr.state_checked, accent, soft)
    fun track() = whenIt(android.R.attr.state_checked, faint(accent, 0x66), line)

    private fun whenIt(state: Int, then: Int, otherwise: Int) =
        ColorStateList(arrayOf(intArrayOf(state), intArrayOf()), intArrayOf(then, otherwise))

    // -- views, the same on every page --------------------------------------

    fun column() = LinearLayout(context).apply { orientation = LinearLayout.VERTICAL }

    fun below(above: Int) = LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply { topMargin = dp(above) }

    fun text(what: String, size: Float, color: Int = ink) = TextView(context).apply {
        text = what
        textSize = size
        setTextColor(color)
    }

    enum class Kind { FILLED, OUTLINED, PLAIN, KEY }

    /** Drawn here, so that it looks the same on every make of phone. */
    fun button(label: String, kind: Kind = Kind.PLAIN, act: () -> Unit) =
        text(label, if (kind == Kind.KEY) 15f else 16f).apply {
            typeface = medium
            gravity = Gravity.CENTER
            minimumHeight = dp(48)
            minimumWidth = dp(if (kind == Kind.KEY) 52 else 48)
            val side = dp(if (kind == Kind.KEY) 12 else 18)
            setPadding(side, 0, side, if (kind == Kind.KEY) dp(3) else 0)
            if (kind == Kind.KEY) setTextColor(capText()) else if (kind == Kind.FILLED) setTextColor(onAccent)
            background = when (kind) {
                Kind.FILLED -> pressed(plate(accent), 14)
                Kind.OUTLINED -> pressed(plate(0, line), 14)
                Kind.PLAIN -> pressed(null, 14)
                Kind.KEY -> cap()
            }
            setOnClickListener { act() }
            asButton(this)
        }

    /** What a screen reader calls it, and what it says a tap does. */
    fun asButton(view: View, does: String? = null) {
        view.accessibilityDelegate = object : View.AccessibilityDelegate() {
            override fun onInitializeAccessibilityNodeInfo(host: View, about: AccessibilityNodeInfo) {
                super.onInitializeAccessibilityNodeInfo(host, about)
                about.className = Button::class.java.name
                val click = AccessibilityNodeInfo.ACTION_CLICK
                if (does != null) about.addAction(AccessibilityNodeInfo.AccessibilityAction(click, does))
            }
        }
    }
}

/** A small drawing of a device: a laptop for a Mac, a screen for a PC. */
@SuppressLint("ViewConstructor")
class Glyph(context: Context, private val look: Look, private val os: String, private val state: String) :
    View(context) {
    private val pen = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeWidth = look.dp(1.75f)
        strokeCap = Paint.Cap.ROUND
        strokeJoin = Paint.Join.ROUND
    }
    private val fill = Paint(Paint.ANTI_ALIAS_FLAG)

    override fun onMeasure(w: Int, h: Int) = setMeasuredDimension(look.dp(48), look.dp(40))

    override fun onDraw(canvas: Canvas) {
        val u = width / 48f
        val ready = state == "connected"
        pen.color = if (ready) look.accent else if (state == "offline") look.soft else look.ink
        pen.pathEffect = if (state == "offline") DashPathEffect(floatArrayOf(3 * u, 3 * u), 0f) else null
        val screen = when (os) {
            "macos" -> RectF(8f, 6f, 40f, 28f)
            "android", "ios" -> RectF(15f, 3f, 33f, 37f)
            else -> RectF(5f, 4f, 43f, 27f)
        }.apply { set(left * u, top * u, right * u, bottom * u) }
        if (ready) {
            fill.color = look.faint(look.accent, 0x26)
            canvas.drawRoundRect(screen, 3 * u, 3 * u, fill)
        }
        canvas.drawRoundRect(screen, 3 * u, 3 * u, pen)
        when (os) {
            "macos" -> canvas.drawLine(3 * u, 33 * u, 45 * u, 33 * u, pen)
            "android", "ios" -> {}
            else -> {
                canvas.drawLine(24 * u, 27 * u, 24 * u, 34 * u, pen)
                canvas.drawLine(16 * u, 34 * u, 32 * u, 34 * u, pen)
            }
        }
        if (!ready) return
        // The pointer, waiting there.
        val (x, y) = screen.centerX() - 3 * u to screen.centerY() - 6 * u
        val arrow = Path().apply {
            moveTo(x, y)
            lineTo(x, y + 11 * u)
            lineTo(x + 3 * u, y + 8.3f * u)
            lineTo(x + 5.2f * u, y + 12.6f * u)
            lineTo(x + 7.2f * u, y + 11.6f * u)
            lineTo(x + 5 * u, y + 7.4f * u)
            lineTo(x + 8.6f * u, y + 7.4f * u)
            close()
        }
        fill.color = look.accent
        canvas.drawPath(arrow, fill)
    }
}

/** Four corners over the camera, to show where the code goes. */
@SuppressLint("ViewConstructor")
class Corners(context: Context, private val look: Look) : View(context) {
    private val pen = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeWidth = look.dp(3f)
        strokeCap = Paint.Cap.ROUND
        strokeJoin = Paint.Join.ROUND
        color = Color.WHITE
    }

    /** As high as the camera's picture under it. */
    override fun onMeasure(w: Int, h: Int) {
        val wide = MeasureSpec.getSize(w)
        setMeasuredDimension(wide, wide * 4 / 3)
    }

    override fun onDraw(canvas: Canvas) {
        val side = minOf(width, height) * 0.62f
        val (cx, cy, arm) = Triple(width / 2f, height / 2f, look.dp(26f))
        for ((sx, sy) in listOf(-1 to -1, 1 to -1, 1 to 1, -1 to 1)) {
            val (x, y) = cx + sx * side / 2 to cy + sy * side / 2
            val corner = Path().apply {
                moveTo(x - sx * arm, y)
                lineTo(x, y)
                lineTo(x, y - sy * arm)
            }
            canvas.drawPath(corner, pen)
        }
    }
}

/** A small sign, drawn as large as its place allows. */
@SuppressLint("ViewConstructor")
class Mark(context: Context, look: Look, private val shape: Shape, color: Int) : View(context) {
    enum class Shape { BACK, OPEN, COPY, DONE, BOARD, FILE }

    private val pen = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeWidth = look.dp(1.75f)
        strokeCap = Paint.Cap.ROUND
        strokeJoin = Paint.Join.ROUND
        this.color = color
    }

    override fun onDraw(canvas: Canvas) {
        // On a square of 24, in the middle.
        val room = minOf(width - paddingLeft - paddingRight, height - paddingTop - paddingBottom)
        val u = room / 24f
        canvas.translate((width - room) / 2f, (height - room) / 2f)
        fun line(vararg at: Float) = canvas.drawPath(Path().apply {
            moveTo(at[0] * u, at[1] * u)
            for (i in 2 until at.size step 2) lineTo(at[i] * u, at[i + 1] * u)
        }, pen)
        fun box(l: Float, t: Float, r: Float, b: Float) =
            canvas.drawRoundRect(l * u, t * u, r * u, b * u, 2.5f * u, 2.5f * u, pen)
        when (shape) {
            Shape.BACK -> {
                line(20f, 12f, 4f, 12f)
                line(11f, 5f, 4f, 12f, 11f, 19f)
            }
            Shape.OPEN -> line(9f, 5f, 16f, 12f, 9f, 19f)
            Shape.COPY -> {
                box(8f, 8f, 21f, 21f)
                line(4.5f, 16f, 3f, 16f, 3f, 3f, 16f, 3f, 16f, 4.5f)
            }
            Shape.DONE -> line(4f, 12.5f, 9.5f, 18f, 20f, 6.5f)
            Shape.FILE -> {
                line(14f, 2.5f, 5f, 2.5f, 5f, 21.5f, 19f, 21.5f, 19f, 7.5f, 14f, 2.5f, 14f, 7.5f, 19f, 7.5f)
            }
            Shape.BOARD -> {
                box(4f, 4f, 20f, 22f)
                box(8.5f, 2f, 15.5f, 6f)
                line(8f, 12f, 16f, 12f)
                line(8f, 16.5f, 13f, 16.5f)
            }
        }
    }
}
