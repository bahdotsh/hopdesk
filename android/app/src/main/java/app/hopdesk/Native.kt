package app.hopdesk

/** The Rust half: crates/hopdesk-android. */
object Native {
    init {
        System.loadLibrary("hopdesk_android")
    }

    /** What went wrong, or null. Does nothing when it already runs. */
    external fun start(root: String, key: ByteArray, name: String, peers: String, board: Board): String?

    /** What there is to show, as JSON. */
    external fun state(): String

    /** Does one thing by name. Why it could not, or null. */
    external fun act(what: String, with: String): String?

    external fun moved(dx: Double, dy: Double)

    /** 120 to a notch of a wheel. */
    external fun scrolled(dx: Double, dy: Double)

    /** Three fingers went up (0), down (1), left (2) or right (3). */
    external fun swiped(way: Byte)

    /** 1 left, 2 right, 3 middle. */
    external fun button(button: Byte, down: Boolean)

    external fun key(name: String, down: Boolean)
    external fun text(text: String)

    /** Lets go of the modifier keys. */
    external fun letGo()
}
