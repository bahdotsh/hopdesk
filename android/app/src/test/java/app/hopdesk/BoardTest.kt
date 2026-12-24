package app.hopdesk

import org.junit.Assert.assertEquals
import org.junit.Test

class BoardTest {
    /** The Rust half finds these while it runs, so no compiler checks them. */
    @Test
    fun theRustHalfFindsWhatItCalls() {
        fun gives(name: String, vararg takes: Class<*>) = Board::class.java.getMethod(name, *takes).returnType
        assertEquals(Long::class.javaPrimitiveType, gives("change"))
        assertEquals(String::class.java, gives("read"))
        assertEquals(ByteArray::class.java, gives("readPicture"))
        assertEquals(String::class.java, gives("readFiles"))
        assertEquals(Void.TYPE, gives("writeFiles", String::class.java))
        assertEquals(Void.TYPE, gives("write", String::class.java))
        assertEquals(Void.TYPE, gives("writePicture", ByteArray::class.java))
    }
}
