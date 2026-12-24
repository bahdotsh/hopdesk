# hopdesk

One keyboard and mouse for all your devices. Push the pointer off the edge of
one screen and it lands on the next; typing and whatever you copied follow it.
Mac, Windows and Linux, over your own network, with nothing in between. An
Android phone can be the trackpad and keyboard for any of them.

- Input is encrypted and goes straight from one computer to the other. Only
  devices you linked with a one-time code can send or receive it.
- Cmd+C on a Mac is Ctrl+C on the others, and typed text is right whatever the two
  keyboard layouts are.
- Copied text and pictures follow the pointer, up to 24 MB, and files and folders
  up to 1 GB. Items a password manager marks as secret stay.
- Files can be dragged from a Mac or a Windows PC to the other, and back, once you
  turn that on in the settings of both.
- Volume and play keys go where the pointer is.
- If a connection drops, every key and button is let go on both sides, and it
  comes back by itself. **Ctrl+Alt+Shift+Esc** always brings the pointer back
  (Option is Alt on a Mac).

## Install

It is written in Rust. There is no download yet, so build it with
[rustup](https://rustup.rs) on each kind of computer.

**Mac**

```
scripts/build-mac-app.sh      # makes target/hopdesk.app
```

Move it to Applications and open it. macOS asks for Accessibility permission,
to which the settings page links, and to use the local network. The first time
you copy or drag a file from the Desktop, Documents or Downloads, it asks for
that folder too. All of these belong to hopdesk itself, also when you start the
app from a terminal. They last from one build to the next if the app is signed,
which the script does when it finds a certificate of yours.

`target/release/hopdesk` by itself is not an app: it has the permissions of the
terminal it was started from.

**Windows** (also the Visual Studio C++ build tools and CMake)

```
set AWS_LC_SYS_PREBUILT_NASM=1
cargo build --release --locked -p hopdesk
```

Keep `hopdesk.exe` and `hopdeskw.exe` from `target\release` together. The second
is the same program without a console window. Let Windows allow it on private
networks when the firewall asks.

**Linux** (also CMake, a C compiler and the xkbcommon headers: on Debian and
Ubuntu, `sudo apt install build-essential cmake clang libxkbcommon-dev`)

```
cargo build --release --locked -p hopdesk
install -Dm755 target/release/hopdesk ~/.local/bin/hopdesk
```

It needs a keyring, as GNOME and KDE have, to keep its key in. On Wayland it
needs GNOME 45 or KDE Plasma 6.1, or later. The desktop asks two questions the
first time: whether hopdesk may capture input, and whether it may control the
desktop. Allow both. On X11 it asks nothing. A firewall has to let hopdesk
through; `--port` gives it a port that does not change.

**Android** (8 or later; needs the Android SDK with NDK 29, Java 17,
`rustup target add aarch64-linux-android` and `cargo install cargo-ndk`)

```
cd android && ./gradlew assembleDebug
adb install app/build/outputs/apk/debug/app-debug.apk
```

## Use

1. The menu bar or tray icon opens the settings page, as does
   `hopdesk settings`. The first run opens it by itself.
2. Press **Make a code** on one device and paste it on the other. Once is enough.
3. Drag the screens to where they stand on your desk.

On a phone, choose **Scan a link code** and point it at the code on the
computer's settings page. Then tap a computer to control it. One finger moves
the pointer, a tap clicks, two fingers scroll or right-click, and a tap followed
by a finger that stays down drags. **Keyboard** types with the phone's own
keyboard, in any language it has. Ctrl and the like stay held until the next key
or click. **Clipboard** lists what was copied lately, on the phone or on a
computer, and a tap copies it again. Files can also be saved or shared from
there. The list goes when the app ends. To copy a file on the phone, choose
“Copy to clipboard” in its file manager: a plain “Copy” may never leave that app.

`hopdesk --help` lists the rest. `hopdesk speedtest` measures your own network,
and `hopdesk lock` keeps the pointer on this device, as for a game. On a Mac the
command is `hopdesk.app/Contents/MacOS/hopdesk`.

### Try it with one computer

```
hopdesk run                              # this computer
hopdesk run --virtual                    # a pretend PC, in another terminal
hopdesk --profile virtual settings       # its screen
```

Link the two as above. What you do to the pretend PC shows on its page.

### Coming from the Python version

This one uses the same settings and identity and talks to the Python version, so
devices stay linked and can change over one at a time. Quit the Python one
first. The Mac asks once whether hopdesk may use the key the Python one kept in
the keychain: choose Always Allow. If you had Start at login on, switch it off
and on again so that it starts this one.

## Limits

- The Windows sign-in screen and UAC prompts cannot be controlled, nor, unless
  you allow it in the settings on that PC, programs running as administrator.
  While one of those is in front, the pointer cannot leave that PC either. The
  app says so on both computers; click another window there to go on. Allowing
  it lets linked devices change anything on that PC. After an update, switch it
  off and on again.
- While a Mac has secure input on (a password field, or a terminal's Secure
  Keyboard Entry), its keyboard and mouse stay on it. The app says why.
- A lost connection is noticed after about a second. The hotkey does not wait.
- Shortcuts go by the letter on the key when both devices have this version, and
  else by its place: then Ctrl+Z and Ctrl+Y trade places between a German and a
  US keyboard. Typed text is always right.
- Copied files leave when the pointer crosses, and can be pasted when all of
  them are there: the settings page and the menu say how far they are. Links
  inside a copied folder are left out, so a copied Mac app may not open. hopdesk
  keeps the last two copies it received, dragged ones too, until it ends: save
  a file that an app opened from there somewhere else. If macOS does not let
  hopdesk read the folder you copied from, the settings page says so and links
  to the setting.
- Dragging files is new and off at first. A computer where it is off gives none
  away, and puts those that come on its clipboard, or takes none if copies do
  not follow the pointer there either. Files that are too much, or that
  hopdesk may not read, stay on the pointer where they are.
- Dragged files leave when the pointer crosses with them, after a short stop at
  the edge, and hang on it again once all of them are there. Let go sooner and
  they drop where you did, unless you have moved away or clicked by then: then
  they are on the clipboard. That is also where they go on Linux. Only files
  that are on the disk can be dragged, not a picture out of a web page. On a PC
  where hopdesk may control programs that run as administrator, Windows does not
  let it see what is dragged, so files cannot be dragged off that one.

- A phone controls computers but is not controlled. It lets go when its app is
  not in front, and files may then stop on their way: keep it open until they
  are there.
- A device is in one group at a time. To add one more, make the code on a linked
  computer and use it on the new device. A linked device that uses another
  group's code has to leave its own, and hopdesk asks first.

On Linux with Wayland, because the desktop allows no more:

- Most desktops ask whether hopdesk may capture input each time it starts. GNOME
  45 to 48 ask again when the screens change. There, after a device moves to
  another side, the pointer does not cross within 100 pixels of a corner on that
  side until hopdesk starts again.
- Outside KDE, hopdesk knows which program is in front from what programs tell
  screen readers. Some terminals tell nothing, such as kitty and Alacritty, and
  Cmd+C from a Mac is Ctrl+C in those. Use Ctrl+Shift+C there.
- Using the keyboard or mouse of a computer that another one controls does not
  take it back. Press the hotkey on the other.
- A character that the keyboard layout cannot make, also not with a dead key,
  cannot be typed.
- GNOME shows no tray icon without an extension. Open hopdesk from the apps
  instead, once it has run for the first time.

A device with a version from before Linux and phones were supported does not work
properly with either. Update it.

## How it is made

| Crate | What it does |
| --- | --- |
| `hopdesk-core` | who has control, where the screens stand, what a key means; no input or output |
| `hopdesk-net` | finding, linking and reaching devices, on the Offline Protocol SDK |
| `hopdesk-platform` | keyboard, mouse, screens and clipboard of each system, and a pretend one |
| `hopdesk` | the app, its settings page and the command line |
| `hopdesk-android` | the same app inside the Android one, whose screens are in `android/` |

One thread moves input and never waits for the rest: not for encryption of
messages, the clipboard, the disk or the settings page.

`cargo test --workspace` runs everything, with real SDK engines and sockets on
this computer and a pretend keyboard, mouse and screen.
`scripts/check-windows.sh` type-checks the Windows code on a Mac. On Linux, run
the tests with `xvfb-run -a -s "-screen 0 1280x1024x24 -noreset"` in front, or
those that need an X server are skipped. `./gradlew testDebugUnitTest` in
`android/` tests what fingers do.
