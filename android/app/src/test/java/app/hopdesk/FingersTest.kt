package app.hopdesk

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class FingersTest : Fingers.Hands {
    private val did = mutableListOf<String>()
    private var x = 0.0
    private var scrolled = 0.0
    private var wake: Long? = null
    private var now = 1000L
    private val fingers = Fingers(this)

    override fun moved(dx: Double, dy: Double) {
        x += dx
        if (did.lastOrNull() != "move") did += "move"
    }

    override fun scrolled(dx: Double, dy: Double) {
        scrolled += dy
        if (did.lastOrNull() != "scroll") did += "scroll"
    }

    override fun button(button: Int, down: Boolean) {
        did += "$button ${if (down) "down" else "up"}"
    }

    override fun wake(at: Long) {
        wake = at
    }

    /** Lets time pass, and calls when it was asked to. */
    private fun pass(time: Long) {
        val end = now + time
        while (true) {
            val at = wake?.takeIf { it <= end } ?: break
            wake = null
            now = maxOf(now, at)
            fingers.late(now)
        }
        now = end
    }

    private fun touch(count: Int = 1) = fingers.changed(count, 0f, 0f, now)
    private fun lift() = fingers.changed(0, 0f, 0f, now)

    private fun drag(count: Int, dx: Float, dy: Float) {
        for (i in 1..20) {
            pass(10)
            fingers.moved(count, dx * i / 20, dy * i / 20, now)
        }
    }

    private fun tap(count: Int = 1) {
        touch(count)
        pass(50)
        lift()
    }

    @Test
    fun `a tap clicks and more fingers click other buttons`() {
        tap()
        pass(500)
        tap(2)
        pass(500)
        tap(3)
        pass(500)
        assertEquals(listOf("1 down", "1 up", "2 down", "2 up", "3 down", "3 up"), did)
    }

    @Test
    fun `two quick taps are a double click`() {
        tap()
        pass(80)
        tap()
        pass(500)
        assertEquals(listOf("1 down", "1 up", "1 down", "1 up"), did)
    }

    @Test
    fun `a finger moves the pointer and does not click`() {
        touch()
        drag(1, 100f, 0f)
        lift()
        pass(500)
        assertEquals(listOf("move"), did)
        assertTrue("$x", x > 90)
    }

    @Test
    fun `a tap and a finger that stays drags`() {
        tap()
        pass(80)
        touch()
        drag(1, 100f, 0f)
        pass(1000)
        assertEquals(listOf("1 down", "move"), did)
        lift()
        assertEquals(listOf("1 down", "move", "1 up"), did)
    }

    @Test
    fun `two fingers scroll and it runs on and stops`() {
        touch(2)
        drag(2, 0f, 100f)
        val before = scrolled
        assertTrue("$before", before > 200)
        lift()
        pass(5000)
        assertEquals(listOf("scroll"), did)
        assertTrue("$scrolled", scrolled > before)
        assertEquals(null, wake)
    }

    @Test
    fun `a touch stops a scroll that runs on`() {
        touch(2)
        drag(2, 0f, 100f)
        lift()
        pass(50)
        touch()
        val at = scrolled
        pass(100)
        assertEquals(at, scrolled, 0.0)
    }

    @Test
    fun `nothing stays held when the fingers are taken away`() {
        tap()
        touch()
        drag(1, 50f, 0f)
        fingers.cancel()
        assertEquals("1 up", did.last())
    }
}
