package app.hopdesk

import android.annotation.SuppressLint
import android.app.AlertDialog
import android.content.ClipboardManager
import android.content.Context
import android.content.res.Configuration
import android.graphics.Bitmap
import android.os.Handler
import android.os.Looper
import android.text.TextUtils
import android.text.format.DateUtils
import android.text.format.Formatter
import android.util.Log
import android.util.LruCache
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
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
    private val saving = Executors.newSingleThreadExecutor()
    private val opened = object : LruCache<String, Bitmap>((Runtime.getRuntime().maxMemory() / 4).toInt()) {
        override fun sizeOf(name: String, picture: Bitmap) = picture.byteCount
    }
    private val heard = ClipboardManager.OnPrimaryClipChangedListener { if (hasWindowFocus()) find() }

    /** The long ones that are shown whole. */
    private val whole = mutableSetOf<Clip>()
    private val list = look.column().apply { setPadding(look.dp(24), look.dp(4), look.dp(24), look.dp(28)) }
    private val clear = look.button("Clear") { askClear() }
    private var drawnFor = 0
    private val redraw: () -> Unit = { post(::draw) }

    /** As [hasWindowFocus], for the thread that reads the clipboard. */
    @Volatile
    private var inFront = false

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
            look.asButton(this)
        }
        top.addView(arrow, look.dp(48), look.dp(48))
        val title = look.text("Clipboard", 24f, look.ink).apply { typeface = look.medium }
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
        shelf.watch(redraw)
        redraw()
        board.watch(heard)
        inFront = hasWindowFocus()
        if (inFront) find()
    }

    override fun onDetachedFromWindow() {
        board.unwatch(heard)
        shelf.unwatch(redraw)
        inFront = false
        work.shutdown()
        opening.shutdown()
        saving.shutdown()
        super.onDetachedFromWindow()
    }

    /** Only the app in front may read the clipboard. */
    override fun onWindowFocusChanged(has: Boolean) {
        super.onWindowFocusChanged(has)
        inFront = has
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

    private fun find() = onBoard("The clipboard could not be read.") { board.look { inFront } }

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
            Shelf.Now.UNREAD -> "What is on the clipboard is too large, or could not be read, so it is not shown or sent."
            Shelf.Now.OTHER -> "What is on the clipboard is not text, a picture or a file, so it is not shown or sent."
            else -> null
        }
        if (seen.clips.isEmpty() && hidden == null) return drawEmpty()
        if (seen.clips.isNotEmpty()) list.addView(look.text("Tap one to copy it.", 15f, look.soft), look.below(0))
        if (hidden != null) {
            list.addView(look.text(hidden, 15f, look.soft).apply {
                background = look.plate(0, look.line, 16)
                setPadding(look.dp(16), look.dp(14), look.dp(16), look.dp(14))
            }, look.below(16))
        }
        seen.clips.forEachIndexed { i, clip -> list.addView(card(clip, clip === seen.current), look.below(if (i == 0) 16 else 10)) }
        if (seen.clips.isNotEmpty()) {
            val note = look.text(NOTE, 13f, look.soft).apply { gravity = Gravity.CENTER }
            list.addView(note, look.below(20))
        }
    }

    private fun drawEmpty() {
        list.gravity = Gravity.CENTER
        list.addView(Mark(context, look, Mark.Shape.BOARD, look.soft), look.dp(56), look.dp(56))
        list.addView(look.text("Nothing copied yet", 18f, look.ink).apply {
            typeface = look.medium
            gravity = Gravity.CENTER
        }, look.below(16))
        val how = "What you copy here comes up when you open this page. A copy from a computer comes when you leave that computer.\n\nFor a file, choose “Copy to clipboard” in the phone’s file manager: a plain “Copy” may stay in there."
        list.addView(look.text(how, 15f, look.soft).apply { gravity = Gravity.CENTER }, look.below(6))
    }

    private fun card(clip: Clip, current: Boolean): View {
        val card = look.column().apply {
            val edge = if (current) look.accent else look.line
            background = look.pressed(look.plate(look.panel, edge, 16, if (current) 1.5f else 1f), 16)
            setPadding(look.dp(16), look.dp(12), look.dp(16), look.dp(16))
        }
        val from = if (clip.away) "From a computer" else "From this phone"
        val top = LinearLayout(context).apply { gravity = Gravity.CENTER_VERTICAL }
        val about = look.text(if (current) "On the clipboard now" else "$from · ${ago(clip.at)}", 13f, if (current) look.accent else look.soft)
        about.maxLines = 1
        about.ellipsize = TextUtils.TruncateAt.END
        if (current) about.typeface = look.medium
        top.addView(about, LayoutParams(0, WRAP_CONTENT, 1f))
        val mark = if (current) Mark.Shape.DONE else Mark.Shape.COPY
        val fits = clip !is Clip.Files || clip.fits
        if (fits) top.addView(Mark(context, look, mark, if (current) look.accent else look.soft), look.dp(20), look.dp(20))
        card.addView(top)
        // Inside the page's sides and the card's own.
        val wide = width - 2 * look.dp(24) - 2 * look.dp(16)
        when (clip) {
            is Clip.Text -> addText(card, clip, wide)
            is Clip.Picture -> card.addView(picture(clip, wide), look.below(10))
            is Clip.Files -> addFiles(card, clip)
        }
        if (!fits) return card
        card.setOnClickListener {
            it.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
            onBoard("This could not be copied.") { board.copy(clip) }
        }
        look.asButton(card, if (current) "Copy again" else "Copy")
        return card
    }

    private fun addText(card: LinearLayout, clip: Clip.Text, wide: Int) {
        // All of a very long one would hold up the app.
        val all = clip.text.trim('\n', '\r').trimEnd()
        val open = clip in whole
        val most = if (open) MOST_SEEN else GLANCE
        val words = look.text(if (all.length > most) all.take(most) + "…" else all, 16f, look.ink)
        words.setLineSpacing(0f, 1.15f)
        words.measure(MeasureSpec.makeMeasureSpec(wide, MeasureSpec.EXACTLY), MeasureSpec.UNSPECIFIED)
        val long = all.length > GLANCE || words.lineCount > LINES + 1
        if (!open && long) words.maxLines = LINES
        card.addView(words, look.below(8))
        if (!long) return
        card.setPadding(card.paddingLeft, card.paddingTop, card.paddingRight, 0)
        card.addView(look.button(if (open) "Show less" else "Show all") {
            if (!whole.remove(clip)) whole.add(clip)
            draw()
        }.apply {
            textSize = 14f
            setTextColor(look.accent)
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, 0, look.dp(18), 0)
        }, LayoutParams(WRAP_CONTENT, look.dp(48)))
    }

    private fun addFiles(card: LinearLayout, clip: Clip.Files) {
        val row = LinearLayout(context).apply { gravity = Gravity.CENTER_VERTICAL }
        row.addView(Mark(context, look, Mark.Shape.FILE, look.ink), look.dp(28), look.dp(28))
        val about = look.column()
        val more = clip.tops.size - 1
        about.addView(look.text(clip.tops[0] + if (more > 0) " and $more more" else "", 16f).apply {
            maxLines = 2
            ellipsize = TextUtils.TruncateAt.MIDDLE
        })
        val size = Formatter.formatShortFileSize(context, clip.size)
        about.addView(look.text(if (clip.count == 1) size else "${clip.count} files · $size", 13f, look.soft))
        if (!clip.fits) {
            val why = if (clip.count == 0) "An empty folder cannot go on the phone’s clipboard." else "Too many files for the phone’s clipboard."
            about.addView(look.text(why, 13f, look.soft))
        }
        row.addView(about, LayoutParams(0, WRAP_CONTENT, 1f).apply { leftMargin = look.dp(12) })
        card.addView(row, look.below(10))
        if (clip.count == 0) return
        card.setPadding(card.paddingLeft, card.paddingTop, card.paddingRight, 0)
        val acts = LinearLayout(context)
        fun act(label: String, does: () -> Unit) = acts.addView(look.button(label, act = does).apply {
            textSize = 14f
            setTextColor(look.accent)
            setPadding(0, 0, look.dp(24), 0)
        }, WRAP_CONTENT, look.dp(48))
        if (Files.canSave) act("Save to Downloads") { save(clip) }
        if (clip.fits) act("Share") { Files.share(context, clip.id) }
        card.addView(acts)
    }

    /** Goes on when the user leaves this page, and then still says how it went. */
    private fun save(clip: Clip.Files) {
        val app = context.applicationContext
        fun say(what: String) = Handler(Looper.getMainLooper()).post { Toast.makeText(app, what, Toast.LENGTH_SHORT).show() }
        if (saving.isShutdown) return
        say("Saving…")
        saving.execute {
            try {
                Files.save(app, clip.id)
                say("Saved to Downloads")
            } catch (e: Exception) {
                Log.i("hopdesk", "copied files were not saved: ${e.javaClass.simpleName}")
                say("This could not be saved.")
            }
        }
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
        val place = "${clip.name} $wide" // turned, the phone has another
        val known = opened.get(place)
        if (known != null) view.setImageBitmap(known) else if (!opening.isShutdown) opening.execute {
            val picture = try {
                Pictures.preview(context.contentResolver, Pictures.address(clip.name), wide, view.minimumHeight)
            } catch (e: Exception) {
                Log.i("hopdesk", "a copied picture was not shown: ${e.javaClass.simpleName}")
                null
            }
            if (picture != null) post {
                opened.put(place, picture)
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

    private companion object {
        const val LINES = 5
        const val NOTE = "This list is gone when hopdesk closes. A password is left out only if the app it came from marks it as secret."

        /** In characters: at first, and when all is asked for. */
        const val GLANCE = 1_000
        const val MOST_SEEN = 20_000

        /** Of a picture, in dp. */
        const val TALLEST = 280
    }
}
