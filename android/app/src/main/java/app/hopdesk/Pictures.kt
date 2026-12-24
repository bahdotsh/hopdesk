package app.hopdesk

import android.content.ContentProvider
import android.content.ContentResolver
import android.content.ContentValues
import android.content.Context
import android.database.Cursor
import android.database.MatrixCursor
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ImageDecoder
import android.net.Uri
import android.os.Build
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileNotFoundException

/**
 * The pictures that were copied. A clipboard here holds only the address of
 * a picture, and the app that pastes it asks this for what is there. Nobody may
 * unless the system lets them, which it does for an app that pastes.
 */
class Pictures : ContentProvider() {
    override fun onCreate() = true

    override fun getType(uri: Uri) = PNG

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor {
        if (mode != "r") throw FileNotFoundException("only to read")
        return ParcelFileDescriptor.open(file(uri), ParcelFileDescriptor.MODE_READ_ONLY)
    }

    override fun query(uri: Uri, wanted: Array<String>?, w: String?, a: Array<String>?, s: String?): Cursor {
        val file = file(uri)
        val known = mapOf<String, Any>(OpenableColumns.DISPLAY_NAME to file.name, OpenableColumns.SIZE to file.length())
        val columns = (wanted ?: known.keys.toTypedArray()).filter(known::containsKey)
        return MatrixCursor(columns.toTypedArray(), 1).apply { addRow(columns.map(known::get)) }
    }

    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun update(uri: Uri, v: ContentValues?, w: String?, a: Array<String>?) = 0
    override fun delete(uri: Uri, w: String?, a: Array<String>?) = 0

    /** Only a name this app gave: no path leads anywhere else. */
    private fun file(uri: Uri): File {
        val name = uri.lastPathSegment.orEmpty()
        val kept = folder(context!!).listFiles().orEmpty()
        return kept.firstOrNull { it.name == name } ?: throw FileNotFoundException("no such picture")
    }

    companion object {
        private const val PNG = "image/png"
        private const val AUTHORITY = "app.hopdesk.pictures"
        /** As many bytes as hopdesk carries: `clips::MOST`. */
        private const val MOST = 24 * 1024 * 1024
        /** In pixels. A larger one is made smaller, or it might not fit in memory. */
        private const val LARGEST = 12_000_000
        private val START = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A)

        private fun folder(context: Context) = File(context.cacheDir, "pictures")

        /** Keeps one picture, and returns its name. */
        fun keep(context: Context, png: ByteArray): String {
            val folder = folder(context).apply { mkdirs() }
            // Another name each time, or an app may show the one it saw before.
            val file = File(folder, "hopdesk-${System.currentTimeMillis()}.png")
            file.writeBytes(png)
            return file.name
        }

        /** Deletes all but these. */
        fun only(context: Context, names: Set<String>) =
            folder(context).listFiles().orEmpty().filter { it.name !in names }.forEach { it.delete() }

        /** The newest file is the one that was put on the clipboard last. */
        fun used(context: Context, name: String) {
            File(folder(context), name).setLastModified(System.currentTimeMillis())
        }

        /** As [only], but the last one used stays too: it may still be pasted. */
        fun tidy(context: Context, names: Set<String>) = stale(folder(context), names).forEach { it.delete() }

        fun stale(folder: File, names: Set<String>): List<File> {
            val files = folder.listFiles().orEmpty()
            val last = files.maxByOrNull { it.lastModified() }
            return files.filter { it != last && it.name !in names }
        }

        fun address(name: String): Uri =
            Uri.Builder().scheme("content").authority(AUTHORITY).appendPath(name).build()

        /** The name of one that is kept here, or null when another app has it. */
        fun named(uri: Uri) = uri.lastPathSegment.takeIf { uri.authority == AUTHORITY }

        /** The picture at an address, as a PNG small enough to send. */
        fun png(from: ContentResolver, uri: Uri): ByteArray? {
            val size = from.openAssetFileDescriptor(uri, "r")?.use { it.length } ?: return null
            if (size in 1..MOST) {
                val data = from.openInputStream(uri)?.use { it.readBytes() } ?: return null
                if (data.size <= MOST && data.take(START.size) == START.toList()) return data
            }
            val out = ByteArrayOutputStream()
            decode(from, uri)?.compress(Bitmap.CompressFormat.PNG, 100, out) ?: return null
            return out.toByteArray().takeIf { it.size <= MOST }
        }

        /** The picture at an address, no larger than the place it is shown in. */
        fun preview(from: ContentResolver, uri: Uri, wide: Int, high: Int): Bitmap? {
            if (Build.VERSION.SDK_INT < 28) return decode(from, uri, wide * high)
            return ImageDecoder.decodeBitmap(ImageDecoder.createSource(from, uri)) { it, about, _ ->
                it.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                val (w, h) = fit(about.size.width, about.size.height, wide, high)
                it.setTargetSize(w, h)
            }
        }

        /** The size of a picture that is shown whole in a place, and never made larger. */
        fun fit(width: Int, height: Int, wide: Int, high: Int): Pair<Int, Int> {
            val by = minOf(1.0, wide.toDouble() / width, high.toDouble() / height)
            return (width * by).toInt().coerceAtLeast(1) to (height * by).toInt().coerceAtLeast(1)
        }

        private fun decode(from: ContentResolver, uri: Uri, most: Int = LARGEST): Bitmap? {
            if (Build.VERSION.SDK_INT >= 28) {
                // This one also turns a photo the way it was taken.
                return ImageDecoder.decodeBitmap(ImageDecoder.createSource(from, uri)) { it, about, _ ->
                    it.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                    it.setTargetSampleSize(shrink(about.size.width, about.size.height, most))
                }
            }
            val look = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            from.openInputStream(uri)?.use { BitmapFactory.decodeStream(it, null, look) }
            val how = BitmapFactory.Options().apply { inSampleSize = shrink(look.outWidth, look.outHeight, most) }
            return from.openInputStream(uri)?.use { BitmapFactory.decodeStream(it, null, how) }
        }

        /** By how much to divide each side: 1, 2, 4 and so on. */
        fun shrink(width: Int, height: Int, most: Int = LARGEST): Int {
            var by = 1
            while (width.toLong() / by * (height / by) > most) by *= 2
            return by
        }
    }
}
