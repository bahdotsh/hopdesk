package app.hopdesk

import android.content.ClipData
import android.content.ContentProvider
import android.content.ContentResolver
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.ParcelFileDescriptor
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import java.io.File
import java.io.FileNotFoundException
import java.io.IOException
import java.io.InputStream

/**
 * The files that were copied, each copy in a folder of its own. As with
 * [Pictures], a clipboard holds only their addresses, and only an app that the
 * system lets may ask this for what is there.
 */
class Files : ContentProvider() {
    override fun onCreate() = true

    override fun getType(uri: Uri) = type(uri.lastPathSegment.orEmpty())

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

    private fun file(uri: Uri) =
        inside(root(context!!), uri.pathSegments) ?: throw FileNotFoundException("no such file")

    companion object {
        private const val AUTHORITY = "app.hopdesk.files"

        /** As many bytes as hopdesk carries: `MOST` in `crates/hopdesk/src/files.rs`. */
        const val MOST = 1024L * 1024 * 1024

        /** More addresses than this may be too much for a clipboard. */
        const val MOST_LISTED = 500

        /** Not the cache: the system may empty that before a paste. */
        fun root(context: Context) = File(context.noBackupFilesDir, "files")

        /** Where files wait until all of them are copied, so that nobody deletes them as not listed. */
        fun arriving(context: Context) = File(context.noBackupFilesDir, "arriving")

        /** The file that these names lead to, and never one outside. */
        fun inside(root: File, names: List<String>): File? {
            if (names.size < 2 || names.any { it.isEmpty() || it == "." || it == ".." || '/' in it }) return null
            val file = names.fold(root, ::File)
            return file.takeIf { it.isFile && it.canonicalPath.startsWith(root.canonicalPath + File.separator) }
        }

        /** Whether an address is one of these, though maybe of nothing that is here. */
        fun owns(uri: Uri) = uri.authority == AUTHORITY

        /** Which copy an address is of, or null when another app has it or it is gone. */
        fun id(root: File, uri: Uri) = if (owns(uri)) known(root, uri.pathSegments.firstOrNull()) else null

        /** Any app can make up an address, so only a name that [fresh] gives is one, and never `..`. */
        fun known(root: File, name: String?) =
            name?.takeIf { it.isNotEmpty() && it.all { c -> c in '0'..'9' } && File(root, it).isDirectory }

        /** What is in the folder of one copy, or null when it is gone. */
        fun find(root: File, id: String, away: Boolean, at: Long): Clip.Files? {
            val tops = File(root, id).list().orEmpty().sorted()
            if (tops.isEmpty()) return null
            val all = all(root, id)
            return Clip.Files(id, tops, all.size, all.sumOf { it.length() }, away, at)
        }

        /** Every file of one copy, also those in folders. */
        fun all(root: File, id: String): List<File> =
            File(root, id).walkTopDown().filter { it.isFile }.sortedBy { it.path }.toList()

        fun addresses(root: File, id: String): List<Uri> = all(root, id).map { file ->
            val to = Uri.Builder().scheme("content").authority(AUTHORITY)
            file.relativeTo(root).path.split(File.separatorChar).forEach(to::appendPath)
            to.build()
        }

        /** All of one copy, as a clipboard or another app takes it. */
        fun data(root: File, id: String, label: String?): ClipData {
            val uris = addresses(root, id)
            val types = uris.map { type(it.lastPathSegment.orEmpty()) }.distinct()
            return ClipData(label, types.toTypedArray(), ClipData.Item(uris[0])).apply {
                uris.drop(1).forEach { addItem(ClipData.Item(it)) }
            }
        }

        fun type(name: String): String {
            val end = name.substringAfterLast('.', "").lowercase()
            return MimeTypeMap.getSingleton().getMimeTypeFromExtension(end) ?: "application/octet-stream"
        }

        private fun fresh(root: File): File {
            root.mkdirs()
            var id = System.currentTimeMillis()
            while (File(root, "$id").exists()) id++
            return File(root, "$id")
        }

        /** Takes over a folder that is filled, by the Rust half or by [fetch]. */
        fun take(root: File, folder: File): String {
            val to = fresh(root)
            if (!folder.renameTo(to)) throw IOException("the files could not be moved")
            return to.name
        }

        /** Copies what other apps have, who may take it away again, into this folder. */
        fun fetch(to: File, from: ContentResolver, uris: List<Uri>) {
            // Any other kind could name a file of this app's own.
            if (uris.any { it.scheme != ContentResolver.SCHEME_CONTENT }) throw IOException("not a file to read")
            fill(to, MOST, uris.asSequence().map { uri ->
                named(from, uri) to { from.openInputStream(uri) ?: throw IOException("nothing there") }
            })
        }

        /** Makes the folder anew, with all of these in it. If they are more than `room`, none are. */
        fun fill(to: File, room: Long, all: Sequence<Pair<String, () -> InputStream>>) {
            to.deleteRecursively()
            to.mkdirs()
            try {
                var left = room
                for ((name, open) in all) {
                    val file = free(to, name)
                    left -= open().use { pour(it, file, left) }
                }
            } catch (e: Exception) {
                to.deleteRecursively()
                throw e
            }
        }

        private fun named(from: ContentResolver, uri: Uri): String {
            val known = from.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
                if (it.moveToFirst() && it.columnCount > 0) it.getString(0) else null
            }
            return safe(known ?: uri.lastPathSegment.orEmpty())
        }

        /** Writes at most `room` bytes, and fails if there are more. */
        fun pour(from: InputStream, to: File, room: Long): Long {
            var all = 0L
            to.outputStream().use { out ->
                val part = ByteArray(128 * 1024)
                while (true) {
                    val n = from.read(part)
                    if (n < 0) return all
                    all += n
                    if (all > room) throw IOException("more than hopdesk copies at once")
                    out.write(part, 0, n)
                }
            }
        }

        /** A name another app gave, made into one that is only a name here. */
        fun safe(name: String): String {
            val only = name.replace('/', '_').replace('\u0000', '_')
            return if (only == "" || only == "." || only == "..") "_" else only
        }

        /** `a.txt`, `a 2.txt` and so on. */
        fun free(folder: File, name: String): File {
            val (stem, end) = name.lastIndexOf('.').let { if (it > 0) name.take(it) to name.drop(it) else name to "" }
            return generateSequence(1) { it + 1 }
                .map { File(folder, if (it == 1) name else "$stem $it$end") }.first { !it.exists() }
        }

        /** Deletes all copies but these. */
        fun only(root: File, ids: Set<String>) =
            root.listFiles().orEmpty().filter { it.name !in ids }.forEach { it.deleteRecursively() }

        /** The newest folder is the one that was put on the clipboard last. */
        fun used(root: File, id: String) {
            File(root, id).setLastModified(System.currentTimeMillis())
        }

        /** As [only], but the last one used stays too: it may still be pasted. */
        fun tidy(root: File, ids: Set<String>) = Shelf.stale(root, ids).forEach { it.deleteRecursively() }

        /** Puts them in the phone's Downloads, folders and all. */
        @android.annotation.TargetApi(29)
        fun save(context: Context, id: String) {
            val (root, to) = root(context) to context.contentResolver
            val made = mutableListOf<Uri>()
            try {
                for (file in all(root, id)) {
                    val within = file.parentFile!!.relativeTo(File(root, id)).path
                    val about = ContentValues().apply {
                        put(MediaStore.MediaColumns.DISPLAY_NAME, file.name)
                        put(MediaStore.MediaColumns.MIME_TYPE, type(file.name))
                        put(MediaStore.MediaColumns.RELATIVE_PATH, File(Environment.DIRECTORY_DOWNLOADS, within).path)
                        put(MediaStore.MediaColumns.IS_PENDING, 1)
                    }
                    val uri = to.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, about) ?: throw IOException("no place")
                    made += uri
                    val out = to.openOutputStream(uri) ?: throw IOException("no place")
                    out.use { file.inputStream().use { from -> from.copyTo(it, 128 * 1024) } }
                }
                // All of them or none.
                val done = ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }
                made.forEach { to.update(it, done, null, null) }
            } catch (e: Exception) {
                made.forEach { to.delete(it, null, null) }
                throw e
            }
        }

        /** Asks the user which app they go to. */
        fun share(context: Context, id: String) {
            val data = data(root(context), id, null)
            val uris = (0 until data.itemCount).map { data.getItemAt(it).uri }
            val send = if (uris.size == 1) {
                Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_STREAM, uris[0])
            } else {
                Intent(Intent.ACTION_SEND_MULTIPLE).putParcelableArrayListExtra(Intent.EXTRA_STREAM, ArrayList(uris))
            }
            send.type = data.description.run { if (mimeTypeCount == 1) getMimeType(0) else "*/*" }
            // The system lets the other app read what is in here.
            send.clipData = data
            send.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            context.startActivity(Intent.createChooser(send, null))
        }

        val canSave = Build.VERSION.SDK_INT >= 29
    }
}
