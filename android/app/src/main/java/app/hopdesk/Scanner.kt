package app.hopdesk

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.ImageFormat
import android.graphics.SurfaceTexture
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.media.Image
import android.media.ImageReader
import android.os.Handler
import android.os.HandlerThread
import android.util.Size
import android.view.Surface
import android.view.TextureView
import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.MultiFormatReader
import com.google.zxing.NotFoundException
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.common.HybridBinarizer
import kotlin.math.abs

/** Shows the camera until it sees a link code. Pictures never leave memory. */
@SuppressLint("ViewConstructor")
class Scanner(context: Context, private val found: (String) -> Unit, private val failed: () -> Unit) :
    TextureView(context), TextureView.SurfaceTextureListener {
    private val cameras = context.getSystemService(CameraManager::class.java)
    private val thread = HandlerThread("camera").apply { start() }
    private val hand = Handler(thread.looper)
    private var camera: CameraDevice? = null
    private var pictures: ImageReader? = null
    private var bytes = ByteArray(0)

    @Volatile
    private var done = false
    private val reader = MultiFormatReader().apply {
        setHints(mapOf(DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE)))
    }

    init {
        surfaceTextureListener = this
    }

    /** Three wide to four high, like the camera held upright. */
    override fun onMeasure(w: Int, h: Int) {
        val wide = MeasureSpec.getSize(w)
        setMeasuredDimension(wide, wide * 4 / 3)
    }

    @SuppressLint("MissingPermission") // asked for before this is shown
    override fun onSurfaceTextureAvailable(texture: SurfaceTexture, w: Int, h: Int) {
        try {
            val about = cameras.cameraIdList.associateWith(cameras::getCameraCharacteristics)
            val back = about.entries.firstOrNull {
                it.value[CameraCharacteristics.LENS_FACING] == CameraCharacteristics.LENS_FACING_BACK
            } ?: about.entries.first()
            val sizes = back.value[CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP]!!
                .getOutputSizes(ImageFormat.YUV_420_888)
            val shape = sizes.filter { it.width * 3 == it.height * 4 }.ifEmpty { sizes.toList() }
            val size = shape.minBy { abs(it.width - 1280) }
            texture.setDefaultBufferSize(size.width, size.height)
            cameras.openCamera(back.key, Opened(Surface(texture), size), hand)
        } catch (e: Exception) {
            post(failed)
        }
    }

    private inner class Opened(val screen: Surface, val size: Size) : CameraDevice.StateCallback() {
        override fun onOpened(device: CameraDevice) {
            if (done) return device.close()
            camera = device
            val into = ImageReader.newInstance(size.width, size.height, ImageFormat.YUV_420_888, 2)
            pictures = into
            into.setOnImageAvailableListener({ it.acquireLatestImage()?.use(::look) }, hand)
            @Suppress("DEPRECATION") // its replacement needs Android 9
            device.createCaptureSession(listOf(screen, into.surface), Ready(device, screen, into.surface), hand)
        }

        override fun onDisconnected(device: CameraDevice) = device.close()

        override fun onError(device: CameraDevice, error: Int) {
            device.close()
            post(failed)
        }
    }

    private inner class Ready(val device: CameraDevice, vararg val into: Surface) :
        CameraCaptureSession.StateCallback() {
        override fun onConfigured(session: CameraCaptureSession) {
            if (done) return
            val ask = device.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW)
            into.forEach(ask::addTarget)
            ask[CaptureRequest.CONTROL_AF_MODE] = CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE
            session.setRepeatingRequest(ask.build(), null, hand)
        }

        override fun onConfigureFailed(session: CameraCaptureSession) {
            post(failed)
        }
    }

    private fun look(image: Image) {
        if (done) return
        val grey = image.planes[0]
        if (bytes.size != grey.buffer.remaining()) bytes = ByteArray(grey.buffer.remaining())
        grey.buffer.get(bytes)
        // The last row may be short of the padding the others have.
        val high = minOf(image.height, bytes.size / grey.rowStride)
        val source = PlanarYUVLuminanceSource(
            bytes, grey.rowStride, high, 0, 0, image.width, high, false,
        )
        val text = try {
            reader.decodeWithState(BinaryBitmap(HybridBinarizer(source))).text
        } catch (e: NotFoundException) {
            return
        } finally {
            reader.reset()
        }
        if (!text.startsWith("oplink1")) return
        done = true
        post { found(text) }
    }

    override fun onSurfaceTextureDestroyed(texture: SurfaceTexture): Boolean {
        done = true
        hand.post {
            camera?.close()
            pictures?.close()
            // The camera still has a few last words for this thread.
            hand.postDelayed(thread::quitSafely, 1000)
        }
        return true
    }

    override fun onSurfaceTextureSizeChanged(texture: SurfaceTexture, w: Int, h: Int) {}
    override fun onSurfaceTextureUpdated(texture: SurfaceTexture) {}
}
