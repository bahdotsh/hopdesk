package app.hopdesk

import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test
import java.io.File
import java.io.IOException

class FilesTest {
    private val home = File.createTempFile("files", "").apply { delete(); mkdirs() }
    private val root = File(home, "files").apply { mkdirs() }

    @After
    fun clean() {
        home.deleteRecursively()
    }

    private fun write(path: String, what: String = "x") =
        File(home, path).apply { parentFile!!.mkdirs(); writeText(what) }

    @Test
    fun noAddressLeadsOutside() {
        write("secret")
        write("files/1/a.txt")
        write("files/1/deep/b.txt")
        assertEquals("a.txt", Files.inside(root, listOf("1", "a.txt"))?.name)
        assertEquals("b.txt", Files.inside(root, listOf("1", "deep", "b.txt"))?.name)
        java.nio.file.Files.createSymbolicLink(File(root, "1/link").toPath(), File(home, "secret").toPath())
        for (names in listOf(
            listOf("..", "secret"), listOf("1", "..", "..", "secret"), listOf("1", "../../secret"),
            listOf("1", "link"), listOf("1", "deep"), listOf("1"), listOf("1", "gone"), emptyList(),
        )) assertNull("$names", Files.inside(root, names))
    }

    @Test
    fun onlyACopyThatIsHereHasAnId() {
        write("key")
        write("files/12/a.txt")
        write("files/34")
        write("files/x/a.txt")
        assertEquals("12", Files.known(root, "12"))
        for (name in listOf(null, "", ".", "..", "../files", "../../home", "12/..", "/", "x", "34", "56", "１２")) {
            assertNull("$name", Files.known(root, name))
        }
    }

    @Test
    fun filesOfAnotherAppAreCopiedAllOrNone() {
        val to = File(home, "arriving")
        write("arriving/left.txt")
        fun all(vararg files: Pair<String, String>) = files.asSequence().map { (name, what) -> name to { what.byteInputStream() } }
        Files.fill(to, 5, all("a.txt" to "123", "a.txt" to "45"))
        assertEquals(listOf("a 2.txt", "a.txt"), to.list()!!.sorted())
        assertThrows(IOException::class.java) { Files.fill(to, 5, all("a.txt" to "123", "b.txt" to "456")) }
        assertFalse(to.exists())
    }

    @Test
    fun aFolderIsTakenOverWithAllThatIsInIt() {
        write("received/7/photos/one.jpg", "12345")
        write("received/7/notes.txt", "123")
        val id = Files.take(root, File(home, "received/7"))
        assertFalse(File(home, "received/7").exists())
        val clip = Files.find(root, id, true, 0)!!
        assertEquals(listOf("notes.txt", "photos"), clip.tops)
        assertEquals(2 to 8L, clip.count to clip.size)
        assertThrows(IOException::class.java) { Files.take(root, File(home, "received/7")) }
        assertNull(Files.find(root, "gone", true, 0))
    }

    @Test
    fun aNameIsOnlyANameAndNeverTakenTwice() {
        assertEquals(listOf("_", "_", "_", ".._a", "a.txt"), listOf("", ".", "..", "../a", "a.txt").map(Files::safe))
        write("files/1/a.txt")
        write("files/1/a 2.txt")
        write("files/1/.rc")
        val folder = File(root, "1")
        assertEquals("a 3.txt", Files.free(folder, "a.txt").name)
        assertEquals(".rc 2", Files.free(folder, ".rc").name)
        assertEquals("b", Files.free(folder, "b").name)
    }

    @Test
    fun aFileThatIsTooMuchIsNoticed() {
        val to = File(home, "out")
        assertEquals(5, Files.pour("12345".byteInputStream(), to, 5))
        assertEquals("12345", to.readText())
        assertThrows(IOException::class.java) { Files.pour("123456".byteInputStream(), to, 5) }
    }
}
