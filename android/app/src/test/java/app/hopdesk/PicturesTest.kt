package app.hopdesk

import org.junit.Assert.assertEquals
import org.junit.Test
import java.io.File

class PicturesTest {
    @Test
    fun aLargePictureIsMadeSmaller() {
        assertEquals(1, Pictures.shrink(4000, 3000))
        assertEquals(2, Pictures.shrink(8000, 6000))
        assertEquals(8, Pictures.shrink(30000, 20000))
        assertEquals(1, Pictures.shrink(0, 0))
    }

    @Test
    fun aPreviewIsNoLargerThanItsPlace() {
        assertEquals(500 to 250, Pictures.fit(4000, 2000, 500, 800))
        assertEquals(100 to 50, Pictures.fit(100, 50, 500, 800))
        assertEquals(500 to 1, Pictures.fit(90_000, 10, 500, 800))
    }

    @Test
    fun onlyTheLastPictureOutlivesTheApp() {
        val folder = File.createTempFile("pictures", "").apply { delete(); mkdirs() }
        try {
            assertEquals(emptyList<File>(), Pictures.stale(folder, emptySet()))
            val (a, b, c) = listOf("a", "b", "c").map { File(folder, it).apply { writeText(it) } }
            a.setLastModified(3_000_000)
            b.setLastModified(1_000_000)
            c.setLastModified(2_000_000)
            assertEquals(setOf(b, c), Pictures.stale(folder, emptySet()).toSet())
            assertEquals(listOf(c), Pictures.stale(folder, setOf("b")))
        } finally {
            folder.deleteRecursively()
        }
    }
}
