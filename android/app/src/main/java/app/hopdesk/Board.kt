package app.hopdesk

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context

/** The phone's clipboard, for the Rust half, which calls it on its own threads. */
class Board(private val context: Context) {
    private val clips = context.getSystemService(ClipboardManager::class.java)

    /** Changes with the clipboard. Asking does not count as reading it. */
    fun change(): Long = clips.primaryClipDescription?.timestamp ?: 0

    /** Its text, or null when it holds none or holds a secret. */
    fun read(): String? {
        val about = clips.primaryClipDescription ?: return null
        // ClipDescription.EXTRA_IS_SENSITIVE, which older systems have no name for.
        if (about.extras?.getBoolean("android.content.extra.IS_SENSITIVE") == true) return null
        if (!about.hasMimeType("text/*")) return null
        return clips.primaryClip?.getItemAt(0)?.text?.toString()
    }

    fun write(text: String) = clips.setPrimaryClip(ClipData.newPlainText("hopdesk", text))
}
