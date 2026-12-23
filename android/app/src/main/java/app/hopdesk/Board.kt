package app.hopdesk

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.util.Log

/** The phone's clipboard, for the Rust half, which calls it on its own threads. */
class Board(private val context: Context) {
    private val clips = context.getSystemService(ClipboardManager::class.java)

    /** Changes with the clipboard. Asking does not count as reading it. */
    fun change(): Long = clips.primaryClipDescription?.timestamp ?: 0

    /** Its text, or null when it holds none or holds a secret. */
    fun read(): String? = holding("text/*")?.text?.toString()

    /** Its picture as a PNG, or null when it holds none or holds a secret. */
    fun readPicture(): ByteArray? {
        val uri = holding("image/*")?.uri ?: return null
        return try {
            Pictures.png(context.contentResolver, uri)
        } catch (e: Exception) {
            // The app it came from may have taken it away again.
            Log.i("hopdesk", "the copied picture was not read: ${e.javaClass.simpleName}")
            null
        }
    }

    fun write(text: String) = clips.setPrimaryClip(ClipData.newPlainText("hopdesk", text))

    fun writePicture(png: ByteArray) {
        val uri = Pictures.keep(context, png)
        clips.setPrimaryClip(ClipData("hopdesk", arrayOf("image/png"), ClipData.Item(uri)))
    }

    private fun holding(kind: String): ClipData.Item? {
        val about = clips.primaryClipDescription ?: return null
        // ClipDescription.EXTRA_IS_SENSITIVE, which older systems have no name for.
        if (about.extras?.getBoolean("android.content.extra.IS_SENSITIVE") == true) return null
        if (!about.hasMimeType(kind)) return null
        return clips.primaryClip?.getItemAt(0)
    }
}
