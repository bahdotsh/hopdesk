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

    @Test
    fun filesTheClipboardHasNoRoomForAreListedAllTheSame() {
        shelf.put(text("a"))
        val many = Clip.Files("1", listOf("folder"), Files.MOST_LISTED + 1, 5, true, 0)
        assertEquals(false, many.fits)
        shelf.put(many, many.fits)
        assertSame(many, shelf.seen.clips[0])
        assertSame(shelf.seen.clips[1], shelf.seen.current)
        val large = Clip.Files("2", listOf("b"), 1, Shelf.MOST_FILES, true, 0)
        assertEquals(listOf(large), Shelf.kept(listOf(large, many)))
    }

    @Test
    fun aClipboardHoldsUpToTheMostListed() {
        val fits = listOf(0, 1, Files.MOST_LISTED, Files.MOST_LISTED + 1).map { Clip.Files("1", listOf("a"), it, 5, true, 0).fits }
        assertEquals(listOf(false, true, true, false), fits)
    }

    @Test
    fun whatTheClipboardStillHoldsStaysWhenALargeOneComesThatItCannotHold() {
        val held = Clip.Files("1", listOf("a"), 1, 5, true, 0)
        fun large(id: String) = Clip.Files(id, listOf("b"), Files.MOST_LISTED + 1, Shelf.MOST_FILES, true, 0)
        shelf.put(held)
        repeat(Shelf.MOST) { shelf.put(large("2$it"), false) }
        assertEquals(listOf("2${Shelf.MOST - 1}", "1"), shelf.seen.clips.map { (it as Clip.Files).id })
        assertSame(held, shelf.seen.current)
        // Also when it is the oldest of too many.
        repeat(Shelf.MOST) { shelf.put(Clip.Files("3$it", listOf("c"), 0, 0, true, 0), false) }
        assertSame(held, shelf.seen.clips.last())
        // Once the clipboard holds another, it goes like any other.
        shelf.put(large("4"), true)
        assertEquals(false, held in shelf.seen.clips)
    }
}
