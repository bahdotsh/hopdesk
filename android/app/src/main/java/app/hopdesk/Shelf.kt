package app.hopdesk

import java.io.File
import java.util.concurrent.CopyOnWriteArraySet

/** One thing that was copied: whether a computer sent it, and when it came. */
sealed class Clip(val away: Boolean, val at: Long) {
    abstract val size: Long
    abstract fun same(other: Clip): Boolean

    class Text(val text: String, away: Boolean, at: Long) : Clip(away, at) {
        override val size get() = text.length * 2L
        override fun same(other: Clip) = other is Text && other.text == text
    }

    /** Its file has this name in the folder of [Pictures]. */
    class Picture(
        val name: String, val print: String, val width: Int, val height: Int,
        override val size: Long, away: Boolean, at: Long,
    ) : Clip(away, at) {
        override fun same(other: Clip) = other is Picture && other.print == print
    }

    /** Their folder has this id in that of [app.hopdesk.Files]: `tops` lie in it, `count` files in all. */
    class Files(
        val id: String, val tops: List<String>, val count: Int,
        override val size: Long, away: Boolean, at: Long,
    ) : Clip(away, at) {
        override fun same(other: Clip) = other is Files && other.id == id

        /** Whether a clipboard can hold them. A folder with nothing in it has no address. */
        val fits get() = count in 1..app.hopdesk.Files.MOST_LISTED
    }
}

/**
 * What was copied lately, the newest first. Only for as long as the app runs:
 * none of it is written down, but for pictures and files, which go with it.
 */
class Shelf {
    /** What the phone's clipboard holds: one of these, or something not shown. */
    enum class Now { EMPTY, LISTED, SECRET, UNREAD, OTHER }
    class Seen(val clips: List<Clip>, val current: Clip?, val now: Now)

    @Volatile
    var seen = Seen(emptyList(), null, Now.EMPTY)
        private set

    /** Told on the thread that changed it. */
    private val heard = CopyOnWriteArraySet<() -> Unit>()

    fun watch(changed: () -> Unit) = heard.add(changed)
    fun unwatch(changed: () -> Unit) = heard.remove(changed)

    /**
     * This was just copied. Again, if it is here already, and then it moves up.
     * If it is not `held`, the clipboard has no room for it and is as it was,
     * so what it does hold stays here too: a paste still needs it.
     */
    @Synchronized
    fun put(clip: Clip, held: Boolean = true) {
        val was = seen
        if (was.current?.same(clip) == true) return
        val clips = kept(listOf(clip) + was.clips.filterNot { it.same(clip) }, was.current.takeUnless { held })
        if (held) set(clips, clip, Now.LISTED) else set(clips, was.current, was.now)
    }

    /** One of these is on the clipboard again. It stays where the user sees it. */
    @Synchronized
    fun use(clip: Clip) {
        if (clip in seen.clips) set(seen.clips, clip, Now.LISTED)
    }

    /** The clipboard holds none of these. */
    @Synchronized
    fun none(now: Now) {
        if (seen.current != null || seen.now != now) set(seen.clips, null, now)
    }

    @Synchronized
    fun clear() = set(emptyList(), null, Now.EMPTY)

    private fun set(clips: List<Clip>, current: Clip?, now: Now) {
        seen = Seen(clips, current, now)
        heard.forEach { it() }
    }

    companion object {
        /** Of the app, not of a page: the Rust half goes on when that is gone. */
        val shelf = Shelf()
        const val MOST = 20
        const val MOST_TEXT = 16L * 1024 * 1024
        const val MOST_PICTURES = 96L * 1024 * 1024
        const val MOST_FILES = Files.MOST

        /** Without the oldest that are too much. The newest stays, however large, and so does the one `held`. */
        fun kept(clips: List<Clip>, held: Clip? = null): List<Clip> {
            var (text, pictures, files) = Triple(0L, 0L, 0L)
            return clips.filterIndexed { i, clip ->
                val fits = when (clip) {
                    is Clip.Text -> { text += clip.size; text <= MOST_TEXT }
                    is Clip.Picture -> { pictures += clip.size; pictures <= MOST_PICTURES }
                    is Clip.Files -> { files += clip.size; files <= MOST_FILES }
                }
                i == 0 || clip === held || (fits && i < MOST)
            }
        }

        /** What in a folder can go when the app starts: the last one used may still be pasted. */
        fun stale(folder: File, names: Set<String>): List<File> {
            val all = folder.listFiles().orEmpty()
            val last = all.maxByOrNull { it.lastModified() }
            return all.filter { it != last && it.name !in names }
        }
    }
}
