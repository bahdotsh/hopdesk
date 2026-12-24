package app.hopdesk

import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Build
import android.util.Log
import java.io.File
import java.security.MessageDigest
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

/**
 * The phone's clipboard, for the Rust half, which calls it on its own threads,
 * and for the page that shows it. What is read or written here is also put on
 * the [Shelf].
 *
 * `crates/hopdesk-android/src/lib.rs` finds [change], [read], [readPicture],
 * [readFiles], [write], [writePicture] and [writeFiles] by name and by type, so
 * their types are written out.
 */
class Board(private val context: Context) {
    private val clips = context.getSystemService(ClipboardManager::class.java)
    private val shelf = Shelf.shelf
    private val files = Files.root(context)
    private val arriving = Files.arriving(context)

    /** Changes with the clipboard. Asking does not count as reading it. */
    fun change(): Long = clips.primaryClipDescription?.timestamp ?: 0

    /** Its text, or null when it holds none or holds a secret. */
    fun read(): String? = synchronized(shelf) {
        val (item, away) = holding("text/*") ?: return null
        val text = item.text?.toString() ?: return null
        if (text.isBlank()) shelf.none(Shelf.Now.EMPTY) else keep(Clip.Text(text, away, System.currentTimeMillis()))
        text
    }

    /** Its picture as a PNG, or null when it holds none or holds a secret. */
    fun readPicture(): ByteArray? = synchronized(shelf) {
        val (item, away) = holding("image/*") ?: return null
        val uri = item.uri ?: return null
        // A picture that came as a file, or one of several, goes on as a file.
        if (Files.owns(uri) || addresses().size > 1) return null
        return try {
            Pictures.png(context.contentResolver, uri)?.also { keep(picture(it, away, Pictures.named(uri))) }
        } catch (e: Exception) {
            // The app it came from may have taken it away again.
            Log.i("hopdesk", "the copied picture was not read: ${e.javaClass.simpleName}")
            null
        }
    }

    /** The folder that its files are in, or null when it holds none or holds a secret. */
    fun readFiles(): String? {
        val (from, uris) = synchronized(shelf) {
            val (_, away) = holding("*/*") ?: return null
            From(change(), clears, away) to addresses()
        }
        if (uris.isEmpty()) return null
        return try {
            val own = Files.id(files, uris[0])
            if (own != null) listed(own, from.away) else fetched(from, uris)
        } catch (e: Exception) {
            Log.i("hopdesk", "the copied files were not read: ${e.javaClass.simpleName}")
            null
        }
    }

    /** Which clip files are of: when it was copied, how often the shelf had been emptied, whether a computer sent it. */
    private class From(val at: Long, val clears: Int, val away: Boolean)

    /**
     * Copies files from another app, once for each clip: they may be large, and
     * both the page and the Rust half ask. That app may also be slow, so the
     * shelf is free meanwhile.
     */
    private fun fetched(from: From, uris: List<Uri>): String? = fetching.withLock {
        fetched?.takeIf { it.first == from.at }?.let { Files.known(files, it.second) }
            ?.let { return listed(it, from.away) }
        Files.fetch(arriving, context.contentResolver, uris)
        synchronized(shelf) {
            // Nothing is there to an app that is not in front, which says nothing.
            if (clears != from.clears || change() !in setOf(from.at, 0L)) {
                arriving.deleteRecursively()
                return null
            }
            val id = Files.take(files, arriving)
            fetched = from.at to id
            listed(id, from.away)
        }
    }

    /** Puts a copy that is here on the shelf, and gives its folder. */
    private fun listed(id: String, away: Boolean): String? = synchronized(shelf) {
        val clip = shelf.seen.clips.firstOrNull { it is Clip.Files && it.id == id }
            ?: Files.find(files, id, away, System.currentTimeMillis()) ?: return null
        keep(clip)
        File(files, id).path
    }

    fun write(text: String): Unit = synchronized(shelf) {
        clips.setPrimaryClip(ClipData.newPlainText(AWAY, text))
        keep(Clip.Text(text, true, System.currentTimeMillis()))
    }

    fun writePicture(png: ByteArray): Unit = synchronized(shelf) {
        val clip = picture(png, true, null)
        put(clip)
        keep(clip)
    }

    /** Takes the files over, with the folder that they are in. */
    fun writeFiles(folder: String): Unit = synchronized(shelf) {
        val id = Files.take(files, File(folder))
        val clip = Files.find(files, id, true, System.currentTimeMillis()) ?: return
        if (clip.fits) put(clip)
        keep(clip, clip.fits)
    }

    /** Deletes what a shelf that went with the app has left, when it starts. */
    fun tidy() = synchronized(shelf) {
        Pictures.tidy(context, pictures())
        Files.tidy(files, copies())
        // What the last run did not finish, unless this one is at it already.
        if (fetching.tryLock()) {
            try {
                arriving.deleteRecursively()
            } finally {
                fetching.unlock()
            }
        }
    }

    /** Puts one from the shelf on the clipboard again. */
    fun copy(clip: Clip) = synchronized(shelf) {
        when (clip) {
            is Clip.Text -> clips.setPrimaryClip(ClipData.newPlainText(if (clip.away) AWAY else HERE, clip.text))
            is Clip.Picture -> put(clip)
            is Clip.Files -> put(clip)
        }
        shelf.use(clip)
    }

    /**
     * Looks at what the clipboard holds. The system tells the user when that
     * came from another app, so this is only for when they look too. An app
     * that is not `inFront` any more finds nothing there, which says nothing.
     */
    fun look(inFront: () -> Boolean) {
        val about = clips.primaryClipDescription
        val now = when {
            about == null -> Shelf.Now.EMPTY
            about.timestamp == lookedAt -> return
            secret(about) -> Shelf.Now.SECRET
            read() != null || readPicture() != null || readFiles() != null -> null
            addresses().isNotEmpty() -> Shelf.Now.UNREAD
            else -> Shelf.Now.OTHER
        }
        synchronized(shelf) {
            if (now != null) {
                // Something newer has a look of its own.
                if (!inFront() || change() != (about?.timestamp ?: 0)) return
                shelf.none(now)
            }
            lookedAt = about?.timestamp ?: 0
        }
    }

    /** Empties the shelf, and the clipboard with it. */
    fun clear() = synchronized(shelf) {
        if (Build.VERSION.SDK_INT >= 28) clips.clearPrimaryClip() else clips.setPrimaryClip(ClipData.newPlainText("", ""))
        shelf.clear()
        clears++
        Pictures.only(context, emptySet())
        Files.only(files, emptySet())
    }

    fun watch(heard: ClipboardManager.OnPrimaryClipChangedListener) = clips.addPrimaryClipChangedListener(heard)
    fun unwatch(heard: ClipboardManager.OnPrimaryClipChangedListener) = clips.removePrimaryClipChangedListener(heard)

    private fun keep(clip: Clip, held: Boolean = true) {
        shelf.put(clip, held)
        Pictures.only(context, pictures())
        Files.only(files, copies())
    }

    private fun pictures() = shelf.seen.clips.filterIsInstance<Clip.Picture>().map { it.name }.toSet()

    private fun copies() = shelf.seen.clips.filterIsInstance<Clip.Files>().map { it.id }.toSet()

    /** Of all that the clipboard holds, when it holds addresses. */
    private fun addresses(): List<Uri> {
        val clip = clips.primaryClip ?: return emptyList()
        return (0 until clip.itemCount).mapNotNull { clip.getItemAt(it).uri }
    }

    private fun put(clip: Clip.Files) {
        check(clip.fits) { "too many files for a clipboard" }
        Files.used(files, clip.id)
        clips.setPrimaryClip(Files.data(files, clip.id, if (clip.away) AWAY else HERE))
    }

    private fun put(clip: Clip.Picture) {
        Pictures.used(context, clip.name)
        val item = ClipData.Item(Pictures.address(clip.name))
        clips.setPrimaryClip(ClipData(if (clip.away) AWAY else HERE, arrayOf("image/png"), item))
    }

    /** With a file of its own: another app takes its picture away again. */
    private fun picture(png: ByteArray, away: Boolean, named: String?): Clip.Picture {
        val print = MessageDigest.getInstance("SHA-256").digest(png).joinToString("") { "%02x".format(it) }
        val known = shelf.seen.clips.firstOrNull { it is Clip.Picture && it.print == print } as Clip.Picture?
        val name = known?.name ?: named ?: Pictures.keep(context, png)
        val size = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(png, 0, png.size, size)
        return Clip.Picture(name, print, size.outWidth, size.outHeight, png.size.toLong(), away, System.currentTimeMillis())
    }

    // ClipDescription.EXTRA_IS_SENSITIVE, which older systems have no name for.
    private fun secret(about: ClipDescription) =
        about.extras?.getBoolean("android.content.extra.IS_SENSITIVE") == true

    /** What is there, and whether a computer sent it. */
    private fun holding(kind: String): Pair<ClipData.Item, Boolean>? {
        val about = clips.primaryClipDescription ?: return null
        if (secret(about) || !about.hasMimeType(kind)) return null
        return clips.primaryClip?.getItemAt(0)?.let { it to (about.label == AWAY) }
    }

    private companion object {
        /** What the clipboard calls a clip from a computer, and one from here. */
        const val AWAY = "hopdesk"
        const val HERE = "copied"

        /** Which clip was last looked at, so that no other app hears of it twice. */
        @Volatile
        var lookedAt = 0L

        /** Held while files are copied from another app. Taken before the shelf, never after. */
        val fetching = ReentrantLock()

        /** How often the shelf was emptied. */
        var clears = 0

        /** The clip whose files were last copied from another app, and their id. */
        var fetched: Pair<Long, String>? = null
    }
}
