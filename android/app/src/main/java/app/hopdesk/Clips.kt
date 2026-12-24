package app.hopdesk

import android.annotation.SuppressLint
import android.app.AlertDialog
import android.content.ClipboardManager
import android.content.Context
import android.content.res.Configuration
import android.graphics.Bitmap
import android.text.TextUtils
import android.text.format.DateUtils
import android.util.Log
import android.util.LruCache
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.accessibility.AccessibilityNodeInfo
import android.widget.Button
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import java.util.concurrent.Executors

/** The page of what was copied lately. A tap on one copies it again. */
@SuppressLint("ViewConstructor")
class Clips(context: Context, private val look: Look, private val board: Board, back: () -> Unit) :
    LinearLayout(context) {
    private val shelf = Shelf.shelf

    /** Another app may be slow to hand over what it copied. */
    private val work = Executors.newSingleThreadExecutor()
    private val opening = Executors.newSingleThreadExecutor()
    private val opened = object : LruCache<String, Bitmap>((Runtime.getRuntime().maxMemory() / 8).toInt()) {
        override fun sizeOf(name: String, picture: Bitmap) = picture.byteCount
    }
    private val heard = ClipboardManager.OnPrimaryClipChangedListener { if (hasWindowFocus()) find() }

    /** The long ones that are shown whole. */
    private val whole = mutableSetOf<Clip>()
    private val list = column().apply { setPadding(look.dp(24), look.dp(4), look.dp(24), look.dp(28)) }
    private val clear = button("Clear", look.ink) { askClear() }
    private var drawnFor = 0

    init {
        orientation = VERTICAL
        val top = LinearLayout(context).apply {
            gravity = Gravity.CENTER_VERTICAL
            setPadding(look.dp(12), look.dp(12), look.dp(12), look.dp(4))
        }
        val arrow = Mark(context, look, Mark.Shape.BACK, look.ink).apply {
            val side = look.dp(12)
            setPadding(side, side, side, side)
            background = look.pressed(null, 14)
            contentDescription = "Back"
            setOnClickListener { back() }
            asButton()
        }
        top.addView(arrow, look.dp(48), look.dp(48))
        val title = text("Clipboard", 24f, look.ink).apply { typeface = look.medium }
        top.addView(title, LayoutParams(0, WRAP_CONTENT, 1f).apply { leftMargin = look.dp(4) })
        top.addView(clear)
        addView(top)
        addView(ScrollView(context).apply {
            isFillViewport = true
            addView(list)
        }, LayoutParams(MATCH_PARENT, 0, 1f))
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        shelf.changed = { post(::draw) }
        board.watch(heard)
        if (hasWindowFocus()) find()
    }

    override fun onDetachedFromWindow() {
        board.unwatch(heard)
        shelf.changed = null
        work.shutdown()
        opening.shutdown()
        super.onDetachedFromWindow()
    }

    /** Only the app in front may read the clipboard. */
    override fun onWindowFocusChanged(has: Boolean) {
        super.onWindowFocusChanged(has)
        if (has) find()
    }

    override fun onSizeChanged(w: Int, h: Int, oldW: Int, oldH: Int) {
        super.onSizeChanged(w, h, oldW, oldH)
        // What fits depends on it.
        if (w != drawnFor) post(::draw)
    }

    override fun onConfigurationChanged(now: Configuration) {
        super.onConfigurationChanged(now)
        post(::draw)
    }

    private fun find() = onBoard("The clipboard could not be read.") { board.look() }

    private fun onBoard(orElse: String, act: () -> Unit) {
        if (work.isShutdown) return
        work.execute {
            try {
                act()
            } catch (e: RuntimeException) {
                Log.i("hopdesk", "the clipboard was not reached: ${e.javaClass.simpleName}")
                post { Toast.makeText(context, orElse, Toast.LENGTH_SHORT).show() }
            }
        }
    }

    private fun askClear() {
        AlertDialog.Builder(context).setMessage("Clear this list and the phone’s clipboard?")
            .setPositiveButton("Clear") { _, _ -> onBoard("The clipboard could not be cleared.") { board.clear() } }
            .setNegativeButton("Cancel", null).show()
    }

    // -- what is shown ------------------------------------------------------

    private fun draw() {
        if (!isAttachedToWindow || width == 0) return
        drawnFor = width
        val seen = shelf.seen
        whole.retainAll(seen.clips.toSet())
        list.removeAllViews()
        list.gravity = Gravity.NO_GRAVITY
        clear.visibility = if (seen.clips.isEmpty()) INVISIBLE else VISIBLE
        val hidden = when (seen.now) {
            Shelf.Now.SECRET -> "A secret, such as a password, is on the clipboard. It is not shown or sent."
            Shelf.Now.OTHER -> "What is on the clipboard is neither text nor a picture, so it is not shown or sent."
            else -> null
        }
        if (seen.clips.isEmpty() && hidden == null) return drawEmpty()
        if (seen.clips.isNotEmpty()) list.addView(text("Tap one to copy it.", 15f, look.soft), below(0))
        if (hidden != null) {
            list.addView(text(hidden, 15f, look.soft).apply {
                background = look.plate(0, look.line, 16)
                setPadding(look.dp(16), look.dp(14), look.dp(16), look.dp(14))
            }, below(16))
        }
        seen.clips.forEachIndexed { i, clip -> list.addView(card(clip, clip === seen.current), below(if (i == 0) 16 else 10)) }
        if (seen.clips.isNotEmpty()) {
            val note = text("This list is gone when hopdesk closes.", 13f, look.soft).apply { gravity = Gravity.CENTER }
            list.addView(note, below(20))
        }
    }

    private fun drawEmpty() {
        list.gravity = Gravity.CENTER
        list.addView(Mark(context, look, Mark.Shape.BOARD, look.soft), look.dp(56), look.dp(56))
        list.addView(text("Nothing copied yet", 18f, look.ink).apply {
            typeface = look.medium
            gravity = Gravity.CENTER
        }, below(16))
        val how = "What you copy here comes up when you open this page. A copy from a computer comes when you leave that computer."
        list.addView(text(how, 15f, look.soft).apply { gravity = Gravity.CENTER }, below(6))
    }

    private fun card(clip: Clip, current: Boolean): View {
        val card = column().apply {
            val edge = if (current) look.accent else look.line
            background = look.pressed(look.plate(look.panel, edge, 16, if (current) 1.5f else 1f), 16)
            setPadding(look.dp(16), look.dp(12), look.dp(16), look.dp(16))
        }
        val from = if (clip.away) "From a computer" else "From this phone"
        val top = LinearLayout(context).apply { gravity = Gravity.CENTER_VERTICAL }
        val about = text(if (current) "On the clipboard now" else "$from · ${ago(clip.at)}", 13f, if (current) look.accent else look.soft)
        about.maxLines = 1
        about.ellipsize = TextUtils.TruncateAt.END
        if (current) about.typeface = look.medium
        top.addView(about, LayoutParams(0, WRAP_CONTENT, 1f))
        val mark = if (current) Mark.Shape.DONE else Mark.Shape.COPY
        top.addView(Mark(context, look, mark, if (current) look.accent else look.soft), look.dp(20), look.dp(20))
        card.addView(top)
        // Inside the page's sides and the card's own.
        val wide = width - 2 * look.dp(24) - 2 * look.dp(16)
        when (clip) {
            is Clip.Text -> addText(card, clip, wide)
            is Clip.Picture -> card.addView(picture(clip, wide), below(10))
        }
        card.setOnClickListener {
            it.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
            onBoard("This could not be copied.") { board.copy(clip) }
        }
        card.asButton(if (current) "Copy again" else "Copy")
        return card
    }

    private fun addText(card: LinearLayout, clip: Clip.Text, wide: Int) {
        // All of a very long one would hold up the app.
        val all = clip.text.trim('\n', '\r').trimEnd()
        val open = clip in whole
        val most = if (open) MOST_SEEN else GLANCE
        val words = text(if (all.length > most) all.take(most) + "…" else all, 16f, look.ink)
        words.setLineSpacing(0f, 1.15f)
        words.measure(MeasureSpec.makeMeasureSpec(wide, MeasureSpec.EXACTLY), MeasureSpec.UNSPECIFIED)
        val long = all.length > GLANCE || words.lineCount > LINES + 1
        if (!open && long) words.maxLines = LINES
        card.addView(words, below(8))
        if (!long) return
        card.setPadding(card.paddingLeft, card.paddingTop, card.paddingRight, 0)
        card.addView(button(if (open) "Show less" else "Show all", look.accent) {
            if (!whole.remove(clip)) whole.add(clip)
            draw()
        }.apply {
            textSize = 14f
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, 0, look.dp(18), 0)
        }, LayoutParams(WRAP_CONTENT, look.dp(48)))
    }

    /** Whole, and in a place of the right height before it is opened. */
    private fun picture(clip: Clip.Picture, wide: Int): View {
        val (w, h) = clip.width.coerceAtLeast(1) to clip.height.coerceAtLeast(1)
        val high = minOf(wide.toLong() * h / w, look.dp(h.coerceAtMost(TALLEST)).toLong()).toInt()
        val view = ImageView(context).apply {
            scaleType = ImageView.ScaleType.FIT_CENTER
            background = look.plate(look.ground, radius = 10)
            clipToOutline = true
            contentDescription = "Picture, $w by $h"
            minimumHeight = high.coerceIn(look.dp(56), look.dp(TALLEST))
            maxHeight = minimumHeight
        }
        val known = opened.get(clip.name)
        if (known != null) view.setImageBitmap(known) else if (!opening.isShutdown) opening.execute {
            val picture = try {
                Pictures.preview(context.contentResolver, Pictures.address(clip.name))
            } catch (e: Exception) {
                Log.i("hopdesk", "a copied picture was not shown: ${e.javaClass.simpleName}")
                null
            }
            if (picture != null) post {
                opened.put(clip.name, picture)
                view.setImageBitmap(picture)
            }
        }
        return LinearLayout(context).apply { addView(view, MATCH_PARENT, view.minimumHeight) }
    }

    private fun ago(at: Long): String {
        val now = System.currentTimeMillis()
        if (now - at < DateUtils.MINUTE_IN_MILLIS) return "Just now"
        return DateUtils.getRelativeTimeSpanString(at, now, DateUtils.MINUTE_IN_MILLIS).toString()
    }

    // -- views --------------------------------------------------------------

    private fun column() = LinearLayout(context).apply { orientation = VERTICAL }

    private fun below(above: Int) = LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply { topMargin = look.dp(above) }

    private fun text(what: String, size: Float, color: Int) = TextView(context).apply {
        text = what
        textSize = size
        setTextColor(color)
    }

    private fun button(label: String, color: Int, act: () -> Unit) = text(label, 16f, color).apply {
        typeface = look.medium
        gravity = Gravity.CENTER
        minimumHeight = look.dp(48)
        setPadding(look.dp(14), 0, look.dp(14), 0)
        background = look.pressed(null, 14)
        setOnClickListener { act() }
        asButton()
    }

    private fun View.asButton(does: String? = null) {
        accessibilityDelegate = object : AccessibilityDelegate() {
            override fun onInitializeAccessibilityNodeInfo(host: View, about: AccessibilityNodeInfo) {
                super.onInitializeAccessibilityNodeInfo(host, about)
                about.className = Button::class.java.name
                val click = AccessibilityNodeInfo.ACTION_CLICK
                if (does != null) about.addAction(AccessibilityNodeInfo.AccessibilityAction(click, does))
            }
        }
    }

    private companion object {
        const val LINES = 5

        /** In characters: at first, and when all is asked for. */
        const val GLANCE = 1_000
        const val MOST_SEEN = 20_000

        /** Of a picture, in dp. */
        const val TALLEST = 280
    }
}
