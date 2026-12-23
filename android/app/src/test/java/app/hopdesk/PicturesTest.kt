package app.hopdesk

import org.junit.Assert.assertEquals
import org.junit.Test

class PicturesTest {
    @Test
    fun aLargePictureIsMadeSmaller() {
        assertEquals(1, Pictures.shrink(4000, 3000))
        assertEquals(2, Pictures.shrink(8000, 6000))
        assertEquals(8, Pictures.shrink(30000, 20000))
        assertEquals(1, Pictures.shrink(0, 0))
    }
}
