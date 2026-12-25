package app.hopdesk

import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.pow

/**
 * Turns fingers into what a trackpad does. It knows nothing of Android, so a
 * test can play it: times are in milliseconds and distances in dp.
 *
 * One finger moves the pointer, two scroll and three swipe. A tap clicks, with two fingers
 * the right button and with three the middle one. A tap and then a finger that
 * stays down holds the left button, to drag.
 */
class Fingers(private val hands: Hands) {
    /** In the order of the numbers that the Rust half knows them by. */
    enum class Way { UP, DOWN, LEFT, RIGHT }

    interface Hands {
        fun moved(dx: Double, dy: Double)
        fun scrolled(dx: Double, dy: Double)
        fun swiped(way: Way)
        fun button(button: Int, down: Boolean)

        /** Calls [Fingers.late] at this time, unless another time is set first. */
        fun wake(at: Long)
    }

    private var downAt = 0L
    private var most = 0
    private var travel = 0f
    private var movedAt = 0L
    private var lastX = 0f
    private var lastY = 0f

    /** How far three fingers went together, and whether that was a swipe. */
    private var sweepX = 0f
    private var sweepY = 0f
    private var swiped = false

    /** The left button is down after a tap, until then, or while it drags. */
    private var heldUntil = 0L
    private var held = false
    private var dragging = false

    /** A scroll that goes on after the fingers left, in dp a millisecond. */
    private var speedX = 0f
    private var speedY = 0f
    private var glideAt = 0L

    /** Fingers came or went. `count` are on the pad now, around `x, y`. */
    fun changed(count: Int, x: Float, y: Float, now: Long) {
        if (most == 0 && count > 0) {
            downAt = now
            travel = 0f
            sweepX = 0f
            sweepY = 0f
            swiped = false
            speedX = 0f
            speedY = 0f
            glideAt = 0
            dragging = held
        }
        most = maxOf(most, count)
        lastX = x
        lastY = y
        movedAt = now
        if (count == 0) lifted(now)
    }

    private fun lifted(now: Long) {
        val tap = now - downAt <= TAP_TIME && travel <= TAP_TRAVEL
        val fingers = most
        most = 0
        if (dragging) {
            dragging = false
            release()
            // A second tap, quick enough, is a double click.
            if (tap && fingers == 1) press(now)
            return
        }
        if (tap) {
            when (fingers) {
                1 -> press(now)
                2 -> click(2)
                3 -> click(3)
            }
        } else if (fingers == 2 && hypot(speedX, speedY) > GLIDE_LEAST) {
            glideAt = now
            hands.wake(now + FRAME)
        }
    }

    /** The left button goes down at once and stays for a moment, for a drag. */
    private fun press(now: Long) {
        hands.button(1, true)
        held = true
        heldUntil = now + HOLD
        hands.wake(heldUntil)
    }

    private fun release() {
        if (held) hands.button(1, false)
        held = false
    }

    private fun click(button: Int) {
        hands.button(button, true)
        hands.button(button, false)
    }

    fun moved(count: Int, x: Float, y: Float, now: Long) {
        val dx = x - lastX
        val dy = y - lastY
        val time = (now - movedAt).coerceAtLeast(1)
        lastX = x
        lastY = y
        movedAt = now
        travel += hypot(dx, dy)
        if (most == 3 && count == 3 && !dragging) {
            sweepX += dx
            sweepY += dy
        }
        if (now - downAt <= TAP_TIME && travel <= TAP_TRAVEL) return // still may be a tap
        val speed = hypot(dx, dy) / time
        when {
            most == 1 || dragging -> {
                val gain = gain(speed)
                hands.moved(dx * gain, dy * gain)
            }
            most == 2 && count == 2 -> {
                // What is under the fingers goes with them.
                hands.scrolled(-dx * NOTCH.toDouble(), dy * NOTCH.toDouble())
                speedX = speedX * 0.6f + dx / time * 0.4f
                speedY = speedY * 0.6f + dy / time * 0.4f
            }
            most == 3 && !swiped -> sweep()
        }
    }

    /** One swipe for each touch, as soon as it is clear which way it goes. */
    private fun sweep() {
        val across = abs(sweepX) > abs(sweepY)
        if (maxOf(abs(sweepX), abs(sweepY)) < SWIPE) return
        swiped = true
        hands.swiped(
            when {
                across -> if (sweepX < 0) Way.LEFT else Way.RIGHT
                else -> if (sweepY < 0) Way.UP else Way.DOWN
            },
        )
    }

    /** The time asked for with [Hands.wake] has come. */
    fun late(now: Long) {
        if (held && !dragging) {
            if (now < heldUntil) hands.wake(heldUntil) else release()
        }
        if (glideAt == 0L) return
        val time = (now - glideAt).coerceIn(1, 50).toFloat()
        glideAt = now
        hands.scrolled(-speedX * time * NOTCH.toDouble(), speedY * time * NOTCH.toDouble())
        val slower = SLOWING.pow(time)
        speedX *= slower
        speedY *= slower
        if (hypot(speedX, speedY) > GLIDE_LEAST) hands.wake(now + FRAME) else glideAt = 0
    }

    /** The system took the fingers away, or control ended. */
    fun cancel() {
        release()
        dragging = false
        most = 0
        glideAt = 0
    }

    companion object {
        const val TAP_TIME = 200L
        const val TAP_TRAVEL = 8f
        const val SWIPE = 40f
        const val HOLD = 180L
        const val FRAME = 8L

        /** 40 dp to a notch. */
        const val NOTCH = 3f
        const val GLIDE_LEAST = 0.05f
        const val SLOWING = 0.996f

        /** Slow fingers are exact, quick ones cross the screen. */
        fun gain(speed: Float): Double = 1.0 + (abs(speed) - 0.15).coerceIn(0.0, 1.6) * 1.9
    }
}
