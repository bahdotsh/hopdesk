package app.hopdesk

import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.graphics.BitmapFactory
import android.os.Build
import android.util.Log
import java.security.MessageDigest

/**
 * The phone's clipboard, for the Rust half, which calls it on its own threads,
 * and for the page that shows it. What is read or written here is also put on
 * the [Shelf].
 *
 * `crates/hopdesk-android/src/lib.rs` finds [change], [read], [readPicture],
 * [write] and [writePicture] by name and by type, so their types are written out.
 */
class Board(private val context: Context) {
    private val clips = context.getSystemService(ClipboardManager::class.java)
    private val shelf = Shelf.shelf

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
        return try {
            Pictures.png(context.contentResolver, uri)?.also { keep(picture(it, away, Pictures.named(uri))) }
        } catch (e: Exception) {
            // The app it came from may have taken it away again.
            Log.i("hopdesk", "the copied picture was not read: ${e.javaClass.simpleName}")
            null
        }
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

    /** Deletes the pictures of a shelf that went with the app, when it starts. */
    fun tidy() = synchronized(shelf) { Pictures.tidy(context, pictures()) }

    /** Puts one from the shelf on the clipboard again. */
    fun copy(clip: Clip) = synchronized(shelf) {
        when (clip) {
            is Clip.Text -> clips.setPrimaryClip(ClipData.newPlainText(if (clip.away) AWAY else HERE, clip.text))
            is Clip.Picture -> put(clip)
        }
        shelf.use(clip)
    }

    /**
     * Looks at what the clipboard holds. The system tells the user when that
     * came from another app, so this is only for when they look too. An app
     * that is not `inFront` any more finds nothing there, which says nothing.
     */
    fun look(inFront: () -> Boolean) = synchronized(shelf) {
        val about = clips.primaryClipDescription
        val now = when {
            about == null -> Shelf.Now.EMPTY
            about.timestamp == lookedAt -> return
            secret(about) -> Shelf.Now.SECRET
            read() != null || readPicture() != null -> null
            about.hasMimeType("image/*") -> Shelf.Now.UNREAD
            else -> Shelf.Now.OTHER
        }
        if (now != null) {
            if (!inFront()) return
            shelf.none(now)
        }
        lookedAt = about?.timestamp ?: 0
    }

    /** Empties the shelf, and the clipboard with it. */
    fun clear() = synchronized(shelf) {
        if (Build.VERSION.SDK_INT >= 28) clips.clearPrimaryClip() else clips.setPrimaryClip(ClipData.newPlainText("", ""))
        shelf.clear()
        Pictures.only(context, emptySet())
    }

    fun watch(heard: ClipboardManager.OnPrimaryClipChangedListener) = clips.addPrimaryClipChangedListener(heard)
    fun unwatch(heard: ClipboardManager.OnPrimaryClipChangedListener) = clips.removePrimaryClipChangedListener(heard)

    private fun keep(clip: Clip) {
        shelf.put(clip)
        Pictures.only(context, pictures())
    }

    private fun pictures() = shelf.seen.clips.filterIsInstance<Clip.Picture>().map { it.name }.toSet()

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
        var lookedAt = 0L
    }
}
