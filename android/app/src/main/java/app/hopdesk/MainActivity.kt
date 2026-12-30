package app.hopdesk

import android.Manifest
import android.app.Activity
import android.app.AlertDialog
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.drawable.ColorDrawable
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.provider.Settings
import android.text.InputType
import android.text.TextUtils
import android.view.Gravity
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.WindowManager
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.HorizontalScrollView
import android.widget.LinearLayout
import android.widget.PopupMenu
import android.widget.ScrollView
import android.widget.Switch
import android.widget.TextView
import app.hopdesk.Look.Kind
import org.json.JSONObject
import java.util.concurrent.Executors

class MainActivity : Activity() {
    private enum class Page { DEVICES, SCAN, PAD, CLIPBOARD }

    /** Asking the Rust half anything but to move may wait, so it is done here. */
    private val work = Executors.newSingleThreadExecutor()
    private lateinit var root: FrameLayout
    private lateinit var look: Look
    private lateinit var locks: List<Pair<() -> Unit, () -> Unit>>
    private var page: Page? = null
    private var shown = ""
    private var trouble: String? = null
    private var visible = false
    private var leftAt = 0L

    /** When a link code was sent, until the computer answers. */
    private var askedAt = 0L
    private var told = ""
    private val again = Runnable(::refresh)
    private val board by lazy { Board(applicationContext) }

    // The pad page.
    private var pad: Pad? = null
    private var title: TextView? = null
    private val modifiers = mutableMapOf<String, TextView>()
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
        look = Look(this)
        dress()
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
            board.tidy()
            trouble = try {
                val name = Settings.Global.getString(app.contentResolver, "device_name") ?: Build.MODEL
                val home = app.noBackupFilesDir.resolve("hopdesk").path
                Native.start(home, Secret.get(app), name, peers, board)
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
        root.removeCallbacks(again)
        leftAt = SystemClock.elapsedRealtime()
        locks.forEach { it.second() }
        if (page == Page.SCAN) go(Page.DEVICES)
        super.onStop()
    }

    /** Light or dark, as the phone is. */
    override fun onConfigurationChanged(now: Configuration) {
        super.onConfigurationChanged(now)
        val was = look.dark
        look = Look(this)
        if (look.dark == was) return
        dress()
        page?.let(::go)
    }

    private fun dress() {
        root.setBackgroundColor(look.ground)
        window.setBackgroundDrawable(ColorDrawable(look.ground))
        if (Build.VERSION.SDK_INT < 35) {
            @Suppress("DEPRECATION")
            window.statusBarColor = look.ground
            @Suppress("DEPRECATION")
            window.navigationBarColor = look.ground
        }
        if (Build.VERSION.SDK_INT >= 30) {
            val light = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS or
                WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS
            window.insetsController?.setSystemBarsAppearance(if (look.dark) 0 else light, light)
        } else {
            @Suppress("DEPRECATION")
            val light = View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR or View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR
            @Suppress("DEPRECATION")
            window.decorView.systemUiVisibility = if (look.dark) 0 else light
        }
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
        root.removeCallbacks(again)
        if (!visible) return
        work.execute {
            val text = Native.state()
            runOnUiThread {
                show(text)
                if (visible) {
                    root.removeCallbacks(again)
                    root.postDelayed(again, LOOK_EVERY)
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

    private fun devices(state: JSONObject) = all(state, "devices")

    /** Those on this network that could be linked. */
    private fun found(state: JSONObject) = all(state, "found")

    private fun all(state: JSONObject, what: String): List<JSONObject> {
        val all = state.optJSONArray(what) ?: return emptyList()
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
            Page.CLIPBOARD -> root.addView(Clips(this, look, board, ::goBack), MATCH_PARENT, MATCH_PARENT)
        }
        if (to != Page.DEVICES) told = ""
    }

    private fun drawDevices(state: JSONObject, problem: String?) {
        val list = look.column().apply { setPadding(dp(24), dp(28), dp(24), dp(28)) }
        list.addView(look.text("hopdesk", 30f).apply {
            typeface = look.medium
            letterSpacing = -0.02f
        })
        // Those that can be controlled now come first.
        val others = devices(state).filter { !it.optBoolean("this") }
            .sortedBy { it.optString("state") != "connected" }
        val result = state.optJSONObject("link_result")?.optString("reason").orEmpty()
        val status = when {
            problem != null -> problem
            state.length() == 0 -> "Starting"
            askedAt != 0L -> "Linking…"
            told.isNotEmpty() -> told
            result.isNotEmpty() -> result
            others.isEmpty() -> "No computer is linked yet."
            else -> state.optString("status")
        }
        list.addView(look.text(status, 15f, if (problem != null) look.bad else look.soft), look.below(2))
        others.forEachIndexed { i, device -> list.addView(row(device), look.below(if (i == 0) 24 else 10)) }
        list.addView(look.text("Link a computer", 18f).apply { typeface = look.medium }, look.below(36))
        val meet = state.optJSONObject("meet")
        if (meet != null) list.addView(meetCard(meet), look.below(14))
        val found = found(state).filter { it.optString("address") != meet?.optString("address") }
        if (found.isEmpty() && meet == null) {
            val none = "Looking for computers. Start hopdesk on them, on this same Wi-Fi."
            list.addView(look.text(none, 14f, look.soft), look.below(6))
        }
        found.forEachIndexed { i, device -> list.addView(foundRow(device), look.below(if (i == 0) 14 else 10)) }
        val hint = "Not in the list? On the computer, open the hopdesk settings and make a code."
        list.addView(look.text(hint, 14f, look.soft), look.below(24))
        list.addView(button("Scan a link code", Kind.OUTLINED) { askCamera() }, look.below(12))
        list.addView(button("Type a link code", Kind.OUTLINED) { askCode() }, look.below(10))
        list.addView(View(this).apply { setBackgroundColor(look.line) }, look.below(28).apply { height = dp(1) })
        list.addView(clipboardRow(), look.below(28))
        list.addView(setting(state, "clipboard", "What is copied goes along"), look.below(12))
        list.addView(setting(state, "requests", "Devices nearby may ask to link"), look.below(4))
        root.removeAllViews()
        root.addView(ScrollView(this).apply { addView(list) }, MATCH_PARENT, MATCH_PARENT)
    }

    /** A switch for one of the settings, which are all on at first. */
    private fun setting(state: JSONObject, name: String, label: String) = Switch(this).apply {
        text = label
        textSize = 16f
        setTextColor(look.ink)
        minimumHeight = dp(48)
        thumbTintList = look.thumb()
        trackTintList = look.track()
        isChecked = state.optJSONObject("settings")?.optBoolean(name) ?: true
        setOnCheckedChangeListener { _, on -> act(name, if (on) "on" else "off") }
    }

    private fun row(device: JSONObject): View {
        val (address, name) = device.optString("address") to device.optString("name")
        val state = device.optString("state")
        val ready = state == "connected"
        val row = LinearLayout(this).apply {
            gravity = Gravity.CENTER_VERTICAL
            val edge = if (ready) look.accent else look.line
            background = look.pressed(look.plate(look.panel, edge, 16, if (ready) 1.5f else 1f), 16)
            setPadding(dp(16), dp(12), dp(4), dp(12))
        }
        row.addView(Glyph(this, look, device.optString("os"), state))
        val about = look.column()
        about.addView(look.text(name, 17f, if (state == "offline") look.soft else look.ink).apply {
            typeface = look.medium
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
        })
        val how = when (state) {
            "connected" -> "Tap to control"
            "connecting" -> "Connecting…"
            else -> state.replaceFirstChar(Char::uppercase)
        }
        about.addView(look.text(how, 14f, if (ready) look.accent else look.soft), look.below(1))
        row.addView(about, LinearLayout.LayoutParams(0, WRAP_CONTENT, 1f).apply { leftMargin = dp(14) })
        val more = button("⋮") {}.apply {
            textSize = 22f
            contentDescription = "More for $name"
            setPadding(0, 0, 0, 0)
        }
        more.setOnClickListener {
            PopupMenu(this, more).apply {
                menu.add("Unlink").setOnMenuItemClickListener {
                    AlertDialog.Builder(this@MainActivity).setMessage("Unlink $name?")
                        .setPositiveButton("Unlink") { _, _ -> act("unlink", address) }
                        .setNegativeButton("Cancel", null).show()
                    true
                }
            }.show()
        }
        row.addView(more, dp(48), dp(48))
        if (ready) row.setOnClickListener { act("control", address) }
        return row
    }

    private fun foundRow(device: JSONObject) = LinearLayout(this).apply {
        val name = device.optString("name")
        gravity = Gravity.CENTER_VERTICAL
        background = look.pressed(look.plate(look.panel, look.line, 16), 16)
        setPadding(dp(16), dp(12), dp(16), dp(12))
        addView(Glyph(context, look, device.optString("os"), "found"))
        val about = look.column()
        about.addView(look.text(name, 17f).apply {
            typeface = look.medium
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
        })
        about.addView(look.text("Tap to link", 14f, look.soft), look.below(1))
        addView(about, LinearLayout.LayoutParams(0, WRAP_CONTENT, 1f).apply { leftMargin = dp(14) })
        setOnClickListener {
            told = ""
            act("ask", device.optString("address"))
        }
    }

    /** Linking with a device that was found: the one that asked shows a number, and it is typed on the other. */
    private fun meetCard(meet: JSONObject): View {
        val yes = meet.optBoolean("yes")
        // Anyone nearby can make this show, so No stands out unless the user asked.
        val own = meet.optBoolean("wanted") || yes
        val number = if (meet.isNull("number")) "" else meet.optString("number")
        val type = meet.optBoolean("type")
        val linking = meet.optBoolean("linking")
        val card = look.column().apply {
            background = look.plate(look.panel, look.accent, 16, 1.5f)
            setPadding(dp(16), dp(14), dp(16), dp(14))
        }
        card.addView(look.text(meet.optString("what"), 16f))
        if (number.isNotEmpty()) {
            card.addView(look.text(number, 32f).apply { typeface = look.medium }, look.below(8))
        }
        if (type || (number.isNotEmpty() && !yes)) {
            card.addView(look.text(meet.optString("hint"), 14f, look.soft), look.below(8))
            val leaves = meet.optBoolean("leaves")
            val label = when {
                type -> "Type the number"
                leaves -> "Yes, leave and link"
                else -> "Yes, link"
            }
            val go = { if (type) askNumber(meet.optString("name"), leaves) else act("yes", number) }
            card.addView(button(label, if (own) Kind.FILLED else Kind.OUTLINED) { go() }, look.below(14))
        }
        if (!linking) {
            val kind = if (own) Kind.OUTLINED else Kind.FILLED
            card.addView(button(if (own) "Cancel" else "No", kind) { act("no") }, look.below(10))
        }
        return card
    }

    private fun clipboardRow() = LinearLayout(this).apply {
        gravity = Gravity.CENTER_VERTICAL
        background = look.pressed(look.plate(look.panel, look.line, 16), 16)
        setPadding(dp(16), dp(12), dp(16), dp(12))
        addView(Mark(context, look, Mark.Shape.BOARD, look.ink), LinearLayout.LayoutParams(dp(48), dp(40)))
        val about = look.column()
        about.addView(look.text("Clipboard", 17f).apply { typeface = look.medium })
        about.addView(look.text("What was copied lately", 14f, look.soft), look.below(1))
        addView(about, LinearLayout.LayoutParams(0, WRAP_CONTENT, 1f).apply { leftMargin = dp(14) })
        addView(Mark(context, look, Mark.Shape.OPEN, look.soft), dp(24), dp(24))
        setOnClickListener { go(Page.CLIPBOARD) }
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
        ask("Link code", field, "Link") { link(it) }
    }

    /** In a window of its own, as the page is drawn anew when anything changes. */
    private fun askNumber(name: String, leaves: Boolean) {
        val field = EditText(this).apply {
            hint = "123 456"
            // With this, the keyboard has a space as well.
            inputType = InputType.TYPE_CLASS_PHONE
        }
        ask("The number that “$name” shows", field, if (leaves) "Leave and link" else "Link") {
            told = "" // that the one before was wrong
            act("yes", it)
        }
    }

    private fun ask(title: String, field: EditText, label: String, done: (String) -> Unit) {
        val ask = AlertDialog.Builder(this).setTitle(title).setView(field)
            .setPositiveButton(label) { _, _ -> done(field.text.toString().trim()) }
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
        val all = look.column().apply { setPadding(dp(24), dp(28), dp(24), dp(24)) }
        val scanner = Scanner(this, found = {
            go(Page.DEVICES)
            link(it)
        }, failed = {
            go(Page.DEVICES)
            say("The camera did not start. Type the code instead.")
        })
        all.addView(look.text("Scan the code", 24f).apply { typeface = look.medium })
        all.addView(look.text("Point the camera at the code on the computer’s settings page.", 15f, look.soft), look.below(6))
        val frame = FrameLayout(this).apply {
            background = look.plate(look.panel, radius = 22)
            clipToOutline = true
        }
        frame.addView(scanner, MATCH_PARENT, WRAP_CONTENT)
        frame.addView(Corners(this, look), MATCH_PARENT, MATCH_PARENT)
        all.addView(frame, look.below(24))
        all.addView(button("Cancel", Kind.OUTLINED) { go(Page.DEVICES) }, look.below(20))
        root.addView(all, MATCH_PARENT, MATCH_PARENT)
    }

    private fun drawPad() {
        val all = look.column()
        val touch = Pad(this, look, ::letGo)
        val top = LinearLayout(this).apply {
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(4), dp(4), dp(4), dp(4))
        }
        val name = look.text("", 14f, look.soft).apply {
            gravity = Gravity.CENTER
            maxLines = 2
        }
        top.addView(button("Back") { act("back") })
        top.addView(name, LinearLayout.LayoutParams(0, WRAP_CONTENT, 1f))
        top.addView(button("Keyboard") { touch.toggleKeyboard() })
        all.addView(top)
        all.addView(touch, LinearLayout.LayoutParams(MATCH_PARENT, 0, 1f).apply { setMargins(dp(12), dp(2), dp(12), dp(4)) })
        val keys = LinearLayout(this).apply { setPadding(dp(12), dp(8), dp(12), dp(10)) }
        for ((label, key) in KEYS) {
            val one = button(label, Kind.KEY) { if (key in MODIFIERS) toggle(key) else touch.press(key) }
            if (key in MODIFIERS) modifiers[key] = one else one.setOnLongClickListener { repeat(one, touch, key) }
            val room = if (keys.childCount == 0) 0 else if (key in GROUPS) 18 else 6
            keys.addView(one, LinearLayout.LayoutParams(WRAP_CONTENT, dp(46)).apply { leftMargin = dp(room) })
        }
        all.addView(HorizontalScrollView(this).apply {
            isHorizontalScrollBarEnabled = false
            addView(keys)
        })
        root.addView(all, MATCH_PARENT, MATCH_PARENT)
        pad = touch
        title = name
        touch.requestFocus()
    }

    /** Presses again and again while the button is held. */
    private fun repeat(button: View, pad: Pad, key: String): Boolean {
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
    }

    private fun nameModifiers(mac: Boolean) {
        modifiers["LAlt"]?.text = if (mac) "⌥" else "Alt"
        modifiers["LGui"]?.text = if (mac) "⌘" else "Win"
    }

    // -- views --------------------------------------------------------------

    private fun dp(v: Int) = look.dp(v)

    /** Never in focus: the pad keeps the keyboard. */
    private fun button(label: String, kind: Kind = Kind.PLAIN, act: () -> Unit) =
        look.button(label, kind, act).apply { isFocusable = false }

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
        val MODIFIERS = setOf("LCtrl", "LShift", "LAlt", "LGui")

        /** The first key of each kind, which stands a little apart. */
        val GROUPS = setOf("LCtrl", "Left", "Delete", "F1")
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
