# hopdesk

[![ci](https://github.com/bahdotsh/hopdesk/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/bahdotsh/hopdesk/actions/workflows/ci.yml)

One keyboard and mouse for all your devices. Push the pointer off the edge of
one screen and it lands on the next. Your typing and whatever you copied follow
it.

hopdesk is a software KVM for macOS, Windows and Linux. It works over your own
network, with no server and no account. An Android phone can be the trackpad and
keyboard for any of your computers.

[Features](#features) ·
[Platforms](#platforms) ·
[Install](#install) ·
[Get started](#get-started) ·
[Security](#security-and-privacy) ·
[Troubleshooting](#troubleshooting) ·
[Known limits](#known-limits) ·
[Contributing](#contributing)

## Features

- **No main computer.** The keyboard and mouse of any linked computer can
  control the others.
- **No addresses to type.** Devices on the same network find each other. You
  link them once, with a one-time code.
- **Shortcuts are translated.** Cmd+C on a Mac is Ctrl+C on the others. Typed
  text comes out right even when the keyboard layouts differ.
- **A shared clipboard.** Text and pictures up to 24 MB, and files and folders up
  to 1 GB, follow the pointer.
- **Drag files across.** This works between Macs and Windows PCs, once you turn it
  on in the settings of both.
- **Media keys follow too.** Volume and play keys go where the pointer is.
- **No stuck keys.** If a connection drops, every key and button is let go on
  both sides, and hopdesk reconnects by itself.
- **A way back, always.** **Ctrl+Alt+Shift+Esc** returns the pointer to your own
  computer (Option is Alt on a Mac).

## Platforms

hopdesk is young: the version is 0.2.0 and there is no release yet.

| System | Controls others | Can be controlled | Needs |
| --- | --- | --- | --- |
| macOS | Yes | Yes | macOS 11 or later |
| Windows | Yes | Yes | |
| Linux, Wayland | Yes | Yes | GNOME 45 or KDE Plasma 6.1, or later |
| Linux, X11 | Yes | Yes | |
| Android | Yes, as a trackpad and keyboard | No | Android 8 or later, 64-bit ARM |

Linux and Android have had less testing on real devices than macOS and Windows.
If you try them, please [report](https://github.com/bahdotsh/hopdesk/issues) what
works and what does not.

## Install

There are no ready-made downloads yet, so build hopdesk from source on each kind
of computer. You need [Rust](https://rustup.rs) 1.89 or later, and the code:

```sh
git clone https://github.com/bahdotsh/hopdesk.git
cd hopdesk
```

### macOS

```sh
scripts/build-mac-app.sh      # makes target/hopdesk.app
```

Move `target/hopdesk.app` to Applications and open it. macOS asks for:

- **Accessibility**, to read and control the keyboard and mouse. The settings
  page links to it.
- **Local network**, to reach your other devices.
- **Desktop, Documents or Downloads**, the first time you copy or drag a file from
  one of them.

The script signs the app if it finds a certificate of yours, and these
permissions then last from one build to the next. Without one, macOS asks again
after every build.

Use the app, not `target/release/hopdesk`. By itself, that program has the
permissions of the terminal it was started from.

### Windows

Install the Visual Studio C++ build tools and CMake first. Then, in PowerShell:

```powershell
$env:AWS_LC_SYS_PREBUILT_NASM = 1
cargo build --release --locked -p hopdesk
```

Keep `hopdesk.exe` and `hopdeskw.exe` from `target\release` in the same folder.
Open `hopdeskw.exe` to run hopdesk without a console window, and use
`hopdesk.exe` for commands. When the firewall asks, allow hopdesk on private
networks.

### Linux

Install CMake, a C compiler and the xkbcommon headers first. On Debian and Ubuntu:

```sh
sudo apt install build-essential cmake clang libxkbcommon-dev
```

Then:

```sh
cargo build --release --locked -p hopdesk
install -Dm755 target/release/hopdesk ~/.local/bin/hopdesk
```

- hopdesk keeps its key in a keyring, such as GNOME Keyring or KWallet, so one has
  to be running.
- On Wayland, the desktop asks whether hopdesk may capture input and whether it
  may control the desktop. Allow both. X11 asks nothing.
- If you run a firewall, start hopdesk with `--port PORT` to give it a fixed port,
  and allow that port.

### Android

You need the Android SDK with NDK 29, Java 17, and:

```sh
rustup target add aarch64-linux-android
cargo install cargo-ndk
```

Then, with the phone connected and USB debugging on:

```sh
cd android
./gradlew assembleDebug
adb install app/build/outputs/apk/debug/app-debug.apk
```

## Get started

1. Start hopdesk on both devices. The settings page opens by itself the first
   time. Later, open it from the menu bar or tray icon, or with
   `hopdesk settings`.
2. Press **Make a code** on one device and paste the code on the other. You only
   do this once.
3. Drag the screens to where they stand on your desk.

Now push the pointer off the edge of the screen.

### On a phone

Choose **Scan a link code** and point the phone at the code on the computer's
settings page. Then tap a computer to control it.

| To | Do this |
| --- | --- |
| Move the pointer | Slide one finger |
| Click | Tap |
| Right-click | Tap with two fingers |
| Middle-click | Tap with three fingers |
| Scroll | Slide two fingers |
| Drag | Tap, then touch again and keep the finger down |
| Type | **Keyboard** opens the phone's own keyboard, in any language it has |

Ctrl and the other modifiers stay held until the next key or click.

**Clipboard** lists what was copied lately, on the phone or on a computer. Tap an
item to copy it again. You can also save or share files from there. The list is
gone when the app ends. To copy a file on the phone, choose "Copy to clipboard" in
its file manager: a plain "Copy" may never leave that app.

### From the command line

| Command | What it does |
| --- | --- |
| `hopdesk` | Runs the app |
| `hopdesk settings` | Opens the settings page |
| `hopdesk status` | Shows the devices and who has control |
| `hopdesk code`, `hopdesk link CODE` | Links two devices |
| `hopdesk lock`, `hopdesk unlock` | Keeps the pointer on this device, as for a game, or lets it go again |
| `hopdesk back` | Brings the pointer back to this device |
| `hopdesk speedtest` | Measures round trips to a connected device |

`hopdesk --help` lists the rest. On a Mac, the command is
`/Applications/hopdesk.app/Contents/MacOS/hopdesk`.

### Try it with one computer

hopdesk can pretend to be a second computer, so you can try it with only one:

```sh
hopdesk run                              # this computer
hopdesk run --virtual                    # a pretend PC, in another terminal
hopdesk --profile virtual settings       # the settings page of the pretend PC
```

Link the two as above. What you do to the pretend PC shows on its settings page.

## Security and privacy

A program that sees every key you press has to earn your trust. This is what
hopdesk does:

- **Only linked devices** can send input to a computer or receive input from it.
  Linking takes a code that works once and expires.
- **Everything between devices is encrypted**, and goes straight from one to the
  other over your network. There is no relay and no cloud service.
- **Keystrokes and clipboard contents are never written to the settings or the
  log.** Copied files that arrive are kept on disk only until
  hopdesk ends, or until its next start after a crash.
- **Password manager items stay put.** hopdesk does not send clipboard items that
  are marked as secret.
- **The settings page** is served only to your own computer, and needs a token.

A linked device can do whatever you can do at the keyboard, so link only devices
you trust. To remove one, use the settings page or `hopdesk unlink DEVICE`.

hopdesk has not had an independent security audit. If you find a vulnerability,
please do not put the details in a public issue: open one that only asks the
maintainer for a private way to reach them.

## Troubleshooting

**The devices do not find each other.** Check that they are on the same network,
and that the firewall lets hopdesk through. Guest and office networks often keep
devices apart or block discovery (mDNS). Where only discovery is blocked, start
hopdesk with a fixed port on one device, and name it on the other:

```sh
hopdesk run --port 47000                       # on the first
hopdesk run --peer 192.168.1.20:47000          # on the second: the first's address
```

**The pointer does not cross.** Look at the settings page. It shows whether the
other device is connected, whether two screens touch, and whether hopdesk lacks a
permission.

**Ctrl+C does not work as it should in a terminal.** Add the program under "More
apps to treat as terminals" in the settings.

**Something else.** Run hopdesk with `--verbose` and look at `hopdesk.log`:

| System | Folder with the settings and the log |
| --- | --- |
| macOS | `~/Library/Application Support/hopdesk/default` |
| Windows | `%LOCALAPPDATA%\hopdesk\default` |
| Linux | `~/.local/share/hopdesk/default` |

When you [open an issue](https://github.com/bahdotsh/hopdesk/issues), include the
system and version of both devices and the part of the log that matters. Read the
log first: it can name your devices and their addresses.

## Known limits

<details>
<summary><b>Windows</b></summary>

- The sign-in screen and UAC prompts cannot be controlled. Neither can programs
  that run as administrator, unless you allow it in the settings on that PC.
- While one of those is in front, the pointer cannot leave that PC either. hopdesk
  says so on both computers. Click another window there to go on.
- Allowing control of administrator programs lets linked devices change anything
  on that PC. After an update of hopdesk, switch it off and on again.

</details>

<details>
<summary><b>macOS</b></summary>

- While secure input is on (a password field, or a terminal's Secure Keyboard
  Entry), the Mac's keyboard and mouse stay on it. hopdesk says why.
- If macOS does not let hopdesk read the folder you copied from, the settings page
  says so and links to the setting.

</details>

<details>
<summary><b>Linux with Wayland</b></summary>

The desktop allows no more than this:

- Most desktops ask whether hopdesk may capture input each time it starts. GNOME
  45 to 48 ask again when the screens change. There, after a device moves to
  another side, the pointer does not cross within 100 pixels of a corner on that
  side until hopdesk starts again.
- Outside KDE, hopdesk learns which program is in front from what programs tell
  screen readers. Some terminals, such as kitty and Alacritty, tell nothing, so
  Cmd+C from a Mac is Ctrl+C in them. Use Ctrl+Shift+C there.
- Using the keyboard or mouse of a computer that another one controls does not
  take it back. Press the hotkey on the other one.
- A character that the keyboard layout cannot make, even with a dead key, cannot
  be typed.
- GNOME shows no tray icon without an extension. Open hopdesk from the apps
  instead, once it has run for the first time.

</details>

<details>
<summary><b>Android</b></summary>

- A phone controls computers but is not controlled.
- It lets go when its app is not in front, and files may then stop on their way.
  Keep the app open until they have arrived.

</details>

<details>
<summary><b>Copying and dragging files</b></summary>

- Copied files leave when the pointer crosses, and can be pasted once all of them
  have arrived. The settings page and the menu show the progress.
- Links inside a copied folder are left out, so a copied Mac app may not open.
- hopdesk keeps the last two copies it received, dragged ones included, until it
  ends. If an app opened a file from there, save it somewhere else.
- Dragging is new, and off at first. A computer where it is off gives no files
  away, and puts those that arrive on its clipboard. It takes none if its
  clipboard setting is off too.
- Dragged files leave after a short stop at the edge, and hang on the pointer
  again once all of them have arrived. If you let go sooner, they drop where you
  did. If you have moved away or clicked by then, they are on the clipboard.
- On Linux, dragged files always arrive on the clipboard, and none can be dragged
  away.
- Files that are too large, or that hopdesk may not read, stay where they are.
- Only files on the disk can be dragged, not a picture out of a web page.
- Files cannot be dragged off a PC where hopdesk may control administrator
  programs, because Windows does not let it see what is dragged.

</details>

<details>
<summary><b>All systems</b></summary>

- A lost connection is noticed after about a second. The hotkey does not wait.
- A device is in one group at a time. To add one, make the code on a linked
  computer and use it on the new device. A linked device that uses another group's
  code has to leave its own, and hopdesk asks first.
- Keep hopdesk up to date on every device. Versions from before Linux and phones
  were supported do not work properly with either. When one device has an older
  version, shortcuts go by the place of the key and not its letter: Ctrl+Z and
  Ctrl+Y then trade places between a German and a US keyboard.

</details>

## Coming from the Python version

This version uses the same settings and identity, and talks to the Python one, so
your devices stay linked and can change over one at a time.

1. Quit the Python version before you start this one.
2. On a Mac, choose **Always Allow** when it asks whether hopdesk may use the key
   in the keychain.
3. If "Start at login" was on, switch it off and on again so that it starts this
   version.

## Contributing

Bug reports, fixes and reports from real devices are welcome, above all from Linux
and Android. For a larger change, please open an issue first.

### How the code is laid out

| Path | What it does |
| --- | --- |
| `crates/hopdesk-core` | Who has control, where the screens stand, what a key means. No input or output |
| `crates/hopdesk-net` | Finds, links and reaches devices, on the [Offline Protocol SDK](https://github.com/Offline-Protocol/offline-protocol-sdk) |
| `crates/hopdesk-platform` | Keyboard, mouse, screens and clipboard of each system, and a pretend one |
| `crates/hopdesk` | The app, its settings page and the command line |
| `crates/hopdesk-android` | The same app, as a library for the Android one |
| `android` | The screens of the Android app, in Kotlin |

One thread moves input and never waits for the rest: not for the encryption of
messages, the clipboard, the disk or the settings page. Please keep it that way.

### Before you open a pull request

CI runs these on macOS, Windows and Linux:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

The tests use real SDK engines and sockets on your computer, with a pretend
keyboard, mouse and screen.

- **On Linux**, install `xvfb` and put
  `xvfb-run -a -s "-screen 0 1280x1024x24 -noreset"` in front of `cargo test`.
  Otherwise the tests that need an X server are skipped.
- **On a Mac**, `scripts/check-windows.sh` type-checks the Windows code.
- **For Android**, run `./gradlew testDebugUnitTest lintDebug` in `android`.

Commit messages follow [Conventional Commits](https://www.conventionalcommits.org),
such as `fix: end a drag on Windows without pressing Escape`.

## License

The code in this repository is under the [MIT License](LICENSE).

hopdesk is built on the
[Offline Protocol SDK](https://github.com/Offline-Protocol/offline-protocol-sdk),
which has its own license: AGPL-3.0-only, or a commercial one. A built hopdesk
includes the SDK, so if you share one, you have to follow the SDK's license too.
