package app.hopdesk

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Test

class ShelfTest {
    private val shelf = Shelf()
    private fun text(what: String) = Clip.Text(what, false, 0)
    private fun picture(print: String, size: Long) = Clip.Picture("$print.png", print, 1, 1, size, true, 0)
    private fun shown() = shelf.seen.clips.map { (it as Clip.Text).text }

    @Test
    fun theNewestComesFirstAndACopyOfAnOldOneMovesUp() {
        listOf("a", "b", "c", "a").forEach { shelf.put(text(it)) }
        assertEquals(listOf("a", "c", "b"), shown())
        assertSame(shelf.seen.clips[0], shelf.seen.current)
    }

    @Test
    fun oneThatIsTappedStaysInItsPlaceAlsoWhenItIsReadBack() {
        listOf("a", "b", "c").forEach { shelf.put(text(it)) }
        val old = shelf.seen.clips[2]
        shelf.use(old)
        shelf.put(text("a"))
        assertEquals(listOf("c", "b", "a"), shown())
        assertSame(old, shelf.seen.current)
    }

    @Test
    fun aSecretIsNoneOfThem() {
        shelf.put(text("a"))
        shelf.none(Shelf.Now.SECRET)
        assertNull(shelf.seen.current)
        assertEquals(listOf("a"), shown())
    }

    @Test
    fun theOldestGoWhenThereIsTooMuch() {
        repeat(Shelf.MOST + 5) { shelf.put(text("$it")) }
        assertEquals(Shelf.MOST, shelf.seen.clips.size)
        val large = Shelf.MOST_PICTURES
        val kept = Shelf.kept(listOf(picture("a", large + 1), text("t"), picture("b", 1)))
        assertEquals(2, kept.size)
    }

    @Test
    fun tooMuchTextGoesAlsoWhenThereIsRoomForPictures() {
        val half = "x".repeat((Shelf.MOST_TEXT / 4).toInt())
        val kept = Shelf.kept(listOf(text(half + "a"), picture("p", 1), text(half + "b")))
        assertEquals(2, kept.size)
        assertEquals(1, Shelf.kept(listOf(text(half + half + half))).size)
    }

    @Test
    fun oneThatIsGoneCannotBeUsed() {
        shelf.put(text("a"))
        val old = shelf.seen.clips[0]
        shelf.clear()
        shelf.use(old)
        assertNull(shelf.seen.current)
    }

    @Test
    fun theSamePictureIsThereOnce() {
        listOf("p", "q", "p").forEach { shelf.put(picture(it, 1)) }
        assertEquals(listOf("p", "q"), shelf.seen.clips.map { (it as Clip.Picture).print })
    }

    @Test
    fun allWhoWatchAreTold() {
        var (one, two) = 0 to 0
        val first = { one++; Unit }
        shelf.watch(first)
        shelf.watch { two++ }
        shelf.put(text("a"))
        shelf.unwatch(first)
        shelf.put(text("b"))
        assertEquals(1 to 2, one to two)
    }
}
