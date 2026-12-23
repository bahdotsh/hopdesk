package app.hopdesk

import android.Manifest
import android.app.Activity
import android.app.AlertDialog
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.provider.Settings
import android.text.InputType
import android.view.Gravity
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.WindowInsets
import android.view.WindowManager
import android.widget.Button
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import android.widget.CheckBox
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.HorizontalScrollView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import org.json.JSONObject
import java.util.concurrent.Executors

class MainActivity : Activity() {
    private enum class Page { DEVICES, SCAN, PAD }

    /** Asking the Rust half anything but to move may wait, so it is done here. */
    private val work = Executors.newSingleThreadExecutor()
    private lateinit var root: FrameLayout
    private lateinit var locks: List<Pair<() -> Unit, () -> Unit>>
    private var page: Page? = null
    private var shown = ""
    private var trouble: String? = null
    private var visible = false
    private var leftAt = 0L

    /** When a link code was sent, until the computer answers. */
    private var askedAt = 0L
    private var told = ""
    private val look = Runnable(::refresh)

    // The pad page.
    private var pad: Pad? = null
    private var title: TextView? = null
    private val modifiers = mutableMapOf<String, Button>()
    private var held = mutableSetOf<String>()

    override fun onCreate(saved: Bundle?) {
        super.onCreate(saved)
        root = FrameLayout(this)
        root.setOnApplyWindowInsetsListener { view, insets ->
            val edge = insets.edges()
            view.setPadding(edge[0], edge[1], edge[2], edge[3])
            insets
        }
        setContentView(root)
        val wifi = applicationContext.getSystemService(WifiManager::class.java)
        val heard = wifi.createMulticastLock("hopdesk")
        val mode = if (Build.VERSION.SDK_INT >= 29) {
            WifiManager.WIFI_MODE_FULL_LOW_LATENCY
        } else {
            @Suppress("DEPRECATION")
            WifiManager.WIFI_MODE_FULL_HIGH_PERF
        }
        val quick = wifi.createWifiLock(mode, "hopdesk")
        locks = listOf(Pair(heard::acquire, heard::release), Pair(quick::acquire, quick::release))
        val peers = if (BuildConfig.DEBUG) intent.getStringExtra("peers").orEmpty() else ""
        val app = applicationContext
        work.execute {
            trouble = try {
                val name = Settings.Global.getString(app.contentResolver, "device_name") ?: Build.MODEL
                val home = app.noBackupFilesDir.resolve("hopdesk").path
                Native.start(home, Secret.get(app), name, peers, Board(app))
            } catch (e: Exception) {
                "hopdesk could not start: ${e.message}"
            }
        }
    }

    override fun onStart() {
        super.onStart()
        visible = true
        locks.forEach { it.first() }
        // The system stops the network of an app nobody sees.
        if (leftAt != 0L && SystemClock.elapsedRealtime() - leftAt > AWAY) act("wake")
        refresh()
    }

    /** Comes at once, where [onStop] waits for the system to put the app away. */
    override fun onPause() {
        pad?.cancel()
        letGo()
        act("sleep")
        super.onPause()
    }

    override fun onStop() {
        visible = false
        root.removeCallbacks(look)
        leftAt = SystemClock.elapsedRealtime()
        locks.forEach { it.second() }
        if (page == Page.SCAN) go(Page.DEVICES)
        super.onStop()
    }

    override fun onDestroy() {
        work.shutdown()
        super.onDestroy()
    }

    /** Before Android 13. Later ones ask [backCall], while it is registered. */
    @android.annotation.SuppressLint("GestureBackNavigation")
    @Deprecated("Android 13 has another way")
    override fun onBackPressed() {
        if (page == Page.DEVICES || page == null) @Suppress("DEPRECATION") super.onBackPressed() else goBack()
    }

    private val backCall: Any? = if (Build.VERSION.SDK_INT >= 33) OnBackInvokedCallback(::goBack) else null
    private var backTaken = false

    /** On the devices page, back leaves the app, which the system does itself. */
    private fun takeBack(take: Boolean) {
        if (Build.VERSION.SDK_INT < 33 || take == backTaken) return
        backTaken = take
        val call = backCall as OnBackInvokedCallback
        if (take) {
            onBackInvokedDispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, call)
        } else {
            onBackInvokedDispatcher.unregisterOnBackInvokedCallback(call)
        }
    }

    private fun goBack() = if (page == Page.PAD) act("back") else go(Page.DEVICES)

    // -- what the Rust half says --------------------------------------------

    private fun act(what: String, with: String = "") {
        work.execute {
            val why = Native.act(what, with)
            runOnUiThread {
                if (why != null) {
                    if (what == "link" || what == "leave and link") askedAt = 0
                    if (why == "leave?") askLeave(with) else say(why)
                }
                if (visible) refresh()
            }
        }
    }

    private fun refresh() {
        root.removeCallbacks(look)
        if (!visible) return
        work.execute {
            val text = Native.state()
            runOnUiThread {
                show(text)
                if (visible) {
                    root.removeCallbacks(look)
                    root.postDelayed(look, LOOK_EVERY)
                }
            }
        }
    }

    private fun show(text: String) {
        val problem = trouble
        val state = if (text == "null") JSONObject() else JSONObject(text)
        if (state.optString("role") == "controlling") {
            if (page != Page.PAD) go(Page.PAD)
            title?.text = state.optString("status")
            val peer = devices(state).firstOrNull { it.optString("address") == state.optString("peer") }
            nameModifiers(peer?.optString("os") == "macos")
            return
        }
        if (page == Page.PAD || page == null) go(Page.DEVICES)
        // One answer or none: a code works once, so there is nothing to repeat.
        val answered = state.optJSONObject("link_result") != null
        val late = askedAt != 0L && SystemClock.elapsedRealtime() - askedAt > ANSWER_BY
        if (askedAt != 0L && (answered || late)) {
            askedAt = 0
            if (!answered) say("The computer did not answer. Check that both are on the same network, then make a new code.")
        }
        val now = text + askedAt
        if (page != Page.DEVICES || now == shown) return
        shown = now
        drawDevices(state, problem ?: if (state.optBoolean("failed")) "Something in hopdesk broke. Close it and open it again." else null)
    }

    private fun devices(state: JSONObject): List<JSONObject> {
        val all = state.optJSONArray("devices") ?: return emptyList()
        return (0 until all.length()).map(all::getJSONObject)
    }

    // -- pages --------------------------------------------------------------

    private fun go(to: Page) {
        pad?.cancel()
        pad = null
        title = null
        modifiers.clear()
        letGo()
        page = to
        takeBack(to != Page.DEVICES)
        shown = ""
        root.removeAllViews()
        requestedOrientation = when (to) {
            Page.SCAN -> ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
            else -> ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        }
        val awake = WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON
        if (to == Page.PAD) window.addFlags(awake) else window.clearFlags(awake)
        when (to) {
            Page.DEVICES -> refresh()
            Page.SCAN -> drawScan()
            Page.PAD -> drawPad()
        }
        if (to != Page.DEVICES) told = ""
    }

    private fun drawDevices(state: JSONObject, problem: String?) {
        val list = column().apply { setPadding(dp(20), dp(24), dp(20), dp(24)) }
        list.addView(text("hopdesk", 28f))
        val others = devices(state).filter { !it.optBoolean("this") }
        val result = state.optJSONObject("link_result")?.optString("reason").orEmpty()
        val status = when {
            problem != null -> problem
            state.length() == 0 -> "Starting"
            askedAt != 0L -> "Linking…"
            told.isNotEmpty() -> told
            result.isNotEmpty() -> result
            others.isEmpty() -> "Link a computer that has hopdesk on it."
            else -> state.optString("status")
        }
        list.addView(text(status, 15f, FAINT), gap(4))
        for (device in others) list.addView(row(device), gap(12))
        list.addView(button("Scan a link code") { askCamera() }, gap(24))
        list.addView(button("Type a link code") { askCode() }, gap(8))
        val hint = "On the computer, open the hopdesk settings, choose “Make a code”, then scan it here."
        list.addView(text(hint, 14f, FAINT), gap(8))
        val clipboard = CheckBox(this).apply {
            text = "Copied text and pictures go along"
            isChecked = state.optJSONObject("settings")?.optBoolean("clipboard") ?: true
            setOnCheckedChangeListener { _, on -> act("clipboard", if (on) "on" else "off") }
        }
        list.addView(clipboard, gap(24))
        root.removeAllViews()
        root.addView(ScrollView(this).apply { addView(list) }, MATCH_PARENT, MATCH_PARENT)
    }

    private fun row(device: JSONObject): View {
        val (address, name) = device.optString("address") to device.optString("name")
        val state = device.optString("state")
        val ready = state == "connected"
        val row = LinearLayout(this).apply {
            gravity = Gravity.CENTER_VERTICAL
            setBackgroundColor(PANEL)
            setPadding(dp(16), dp(8), dp(8), dp(8))
        }
        val about = column()
        about.addView(text(name, 18f))
        about.addView(text(if (ready) "Tap to control" else state.replaceFirstChar(Char::uppercase), 14f, FAINT))
        row.addView(about, LinearLayout.LayoutParams(0, WRAP_CONTENT, 1f))
        row.addView(button("Unlink") {
            AlertDialog.Builder(this).setMessage("Unlink $name?")
                .setPositiveButton("Unlink") { _, _ -> act("unlink", address) }
                .setNegativeButton("Cancel", null).show()
        })
        if (ready) row.setOnClickListener { act("control", address) }
        return row
    }

    private fun link(code: String, how: String = "link") {
        askedAt = SystemClock.elapsedRealtime()
        told = ""
        act(how, code)
    }

    private fun askLeave(code: String) {
        AlertDialog.Builder(this)
            .setMessage("This phone is linked already. Leave those devices and link with this one?")
            .setPositiveButton("Leave and link") { _, _ -> link(code, "leave and link") }
            .setNegativeButton("Cancel", null).show()
    }

    private fun askCode() {
        val field = EditText(this).apply {
            hint = "oplink1…"
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        }
        val ask = AlertDialog.Builder(this).setTitle("Link code").setView(field)
            .setPositiveButton("Link") { _, _ -> link(field.text.toString().trim()) }
            .setNegativeButton("Cancel", null).create()
        field.requestFocus()
        ask.window?.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE)
        ask.show()
    }

    private fun askCamera() {
        if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
            go(Page.SCAN)
        } else {
            requestPermissions(arrayOf(Manifest.permission.CAMERA), 1)
        }
    }

    override fun onRequestPermissionsResult(code: Int, names: Array<String>, given: IntArray) {
        if (given.firstOrNull() == PackageManager.PERMISSION_GRANTED) {
            go(Page.SCAN)
        } else {
            say("Without the camera, type the code instead.")
        }
    }

    private fun drawScan() {
        val all = column()
        val scanner = Scanner(this, found = {
            go(Page.DEVICES)
            link(it)
        }, failed = {
            go(Page.DEVICES)
            say("The camera did not start. Type the code instead.")
        })
        all.addView(text("Point the camera at the code on the computer", 16f).apply { setPadding(dp(20), dp(20), dp(20), dp(16)) })
        all.addView(scanner, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
        all.addView(button("Cancel") { go(Page.DEVICES) }, gap(12))
        root.addView(all, MATCH_PARENT, MATCH_PARENT)
    }

    private fun drawPad() {
        val all = column()
        val touch = Pad(this, ::letGo)
        val top = LinearLayout(this).apply { gravity = Gravity.CENTER_VERTICAL }
        val name = text("", 15f, FAINT).apply {
            gravity = Gravity.CENTER
            maxLines = 2
        }
        top.addView(button("Back") { act("back") })
        top.addView(name, LinearLayout.LayoutParams(0, WRAP_CONTENT, 1f))
        top.addView(button("Keyboard") { touch.toggleKeyboard() })
        all.addView(top)
        all.addView(touch, LinearLayout.LayoutParams(MATCH_PARENT, 0, 1f))
        val keys = LinearLayout(this)
        for ((label, key) in KEYS) {
            val one = button(label) { if (key in MODIFIERS) toggle(key) else touch.press(key) }
            one.minWidth = dp(52)
            one.minimumWidth = dp(52)
            if (key in MODIFIERS) modifiers[key] = one else one.setOnLongClickListener { repeat(one, touch, key) }
            keys.addView(one)
        }
        all.addView(HorizontalScrollView(this).apply { addView(keys) })
        root.addView(all, MATCH_PARENT, MATCH_PARENT)
        pad = touch
        title = name
        touch.requestFocus()
    }

    /** Presses again and again while the button is held. */
    private fun repeat(button: Button, pad: Pad, key: String): Boolean {
        button.post(object : Runnable {
            override fun run() {
                if (!button.isPressed || !button.isAttachedToWindow) return
                pad.press(key)
                button.postDelayed(this, REPEAT_EVERY)
            }
        })
        return true
    }

    // -- Ctrl and the like: held from one tap until something is done with it

    private fun toggle(key: String) {
        if (held.add(key)) Native.key(key, true) else {
            held.remove(key)
            Native.key(key, false)
        }
        markModifiers()
    }

    private fun letGo() {
        if (held.isEmpty()) return
        held.clear()
        Native.letGo()
        markModifiers()
    }

    private fun markModifiers() = modifiers.forEach { (key, button) ->
        button.isSelected = key in held
        button.setTextColor(if (key in held) ACCENT else BRIGHT)
    }

    private fun nameModifiers(mac: Boolean) {
        modifiers["LAlt"]?.text = if (mac) "⌥" else "Alt"
        modifiers["LGui"]?.text = if (mac) "⌘" else "Win"
    }

    // -- views --------------------------------------------------------------

    private fun dp(v: Int) = (v * resources.displayMetrics.density).toInt()
    private fun column() = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }

    private fun gap(above: Int) = LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply { topMargin = dp(above) }

    private fun text(what: String, size: Float, color: Int = BRIGHT) = TextView(this).apply {
        text = what
        textSize = size
        setTextColor(color)
    }

    private fun button(label: String, act: () -> Unit) = Button(this).apply {
        text = label
        isAllCaps = false
        isFocusable = false // the pad keeps the keyboard
        setOnClickListener { act() }
    }

    /** Stays on the devices page until something else is done. */
    private fun say(what: String) {
        told = what
        shown = ""
    }

    companion object {
        const val AWAY = 3000L
        const val ANSWER_BY = 20_000L
        const val LOOK_EVERY = 500L
        const val REPEAT_EVERY = 60L
        const val BRIGHT = 0xFFE8EDF2.toInt()
        const val FAINT = 0xFF93A1AF.toInt()
        const val PANEL = 0xFF1A2027.toInt()
        const val ACCENT = 0xFF7CC4FF.toInt()
        val MODIFIERS = setOf("LCtrl", "LShift", "LAlt", "LGui")
        val KEYS = listOf(
            "Esc" to "Esc", "Tab" to "Tab", "Ctrl" to "LCtrl", "Shift" to "LShift",
            "Alt" to "LAlt", "Win" to "LGui", "←" to "Left", "↓" to "Down", "↑" to "Up",
            "→" to "Right", "Del" to "Delete", "Home" to "Home", "End" to "End",
            "PgUp" to "PageUp", "PgDn" to "PageDown",
        ) + (1..12).map { "F$it" to "F$it" }
    }
}

/** How much of each side the system's bars and keyboard cover. */
private fun WindowInsets.edges(): List<Int> {
    if (Build.VERSION.SDK_INT >= 30) {
        val kinds = WindowInsets.Type.systemBars() or WindowInsets.Type.ime() or WindowInsets.Type.displayCutout()
        return getInsets(kinds).run { listOf(left, top, right, bottom) }
    }
    @Suppress("DEPRECATION")
    return listOf(systemWindowInsetLeft, systemWindowInsetTop, systemWindowInsetRight, systemWindowInsetBottom)
}

@Suppress("DEPRECATION")
fun WindowInsets.isKeyboardUp(): Boolean =
    if (Build.VERSION.SDK_INT >= 30) isVisible(WindowInsets.Type.ime())
    else systemWindowInsetBottom > stableInsetBottom
