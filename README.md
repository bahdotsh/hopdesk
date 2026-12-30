# hopdesk

[![ci](https://github.com/bahdotsh/hopdesk/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/bahdotsh/hopdesk/actions/workflows/ci.yml)
[![license: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

**One keyboard and mouse for all your computers.** Push the pointer off the edge
of one screen and it lands on the next. Your typing follows it, and so does
whatever you copied.

```text
        MacBook                    Windows PC                 Linux PC
  ┌─────────────────┐         ┌─────────────────┐       ┌─────────────────┐
  │                 │         │                 │       │                 │
  │             ↖ ──┼── ── ──▶│ ↖ ── ── ── ── ──┼── ──▶ │ ↖               │
  │                 │         │                 │       │                 │
  └─────────────────┘         └─────────────────┘       └─────────────────┘
     you type here       ...and the letters appear where the pointer is
```

hopdesk is a software KVM: a program that does the job of a keyboard and mouse
switch, with no switch and no cables. It runs on macOS, Windows and Linux, and
an Android phone can be a trackpad and keyboard for any of them. Everything goes
straight from one device to the other over your own network, encrypted. There is
no server, no account and nothing to set up on a router.

> [!NOTE]
> hopdesk is young: the version is 0.4.0. macOS and Windows have had the most
> use. Linux and Android have had less testing on real devices. The downloads are
> not signed with a paid certificate, so macOS and Windows ask you to confirm the
> first start. [Install](#install) says how.

[What it is like](#what-it-is-like-to-use) ·
[Features](#features) ·
[Platforms](#platforms) ·
[Install](#install) ·
[Get started](#get-started) ·
[Update or remove](#update-or-remove) ·
[How it works](#how-it-works) ·
[Security](#security-and-privacy) ·
[Troubleshooting](#troubleshooting) ·
[Known limits](#known-limits) ·
[Contributing](#contributing)

## What it is like to use

Say you have a MacBook and a Windows PC side by side on your desk.

1. You start hopdesk on both. They find each other on the network.
2. You link them once: pick the other one in a list, and type the number that
   the first one shows.
3. On the settings page you drag the two screens to where they stand on the
   desk, the PC to the right of the Mac.
4. You push the Mac's pointer off the right edge of its screen. It appears on
   the PC. The Mac's keyboard now types on the PC.
5. You copy some text on the PC, push the pointer back to the left, and paste it
   on the Mac.

That is all there is to it. Nothing shows the other computer's screen: each
computer keeps its own display, and hopdesk only moves the keyboard and mouse
between them.

If you know [Deskflow](https://github.com/deskflow/deskflow), Synergy, Barrier,
Mouse Without Borders or Apple's Universal Control, hopdesk does the same job.
What is different:

- Neither computer is the "server". Either keyboard can take over at any time.
- You type no IP addresses and exchange no certificates. You pick a device in a
  list, and type a six-digit number once.
- Shortcuts and keyboard layouts are translated between systems, so muscle
  memory keeps working.

## Words this page uses

| Word | Meaning |
| --- | --- |
| **Device** | A computer or phone that runs hopdesk |
| **Linked** | Two devices that you joined, once, on both of them. Only linked devices can control each other |
| **Group** | All the devices that are linked with each other. A device is in one group at a time |
| **Has control** | The device whose keyboard and mouse are in use right now. One device has control at a time |
| **Settings page** | hopdesk's own page in your browser, served only to your own computer. This is where you link devices and place screens |

## Features

- **No main computer.** The keyboard and mouse of any linked computer can
  control the others.
- **No addresses to type.** Devices on the same network find each other. You
  pick one in a list and link it once, with a short number and no code to copy.
- **Shortcuts are translated.** Cmd+C on a Mac is Ctrl+C on the others. Typed
  text comes out right even when the keyboard layouts differ.
- **A shared clipboard.** Text and pictures up to 24 MB, and files and folders up
  to 1 GB, follow the pointer.
- **Drag files across.** This works between Macs and Windows PCs, once you turn it
  on in the settings of both.
- **Media keys follow too.** Volume and play keys go where the pointer is.
- **Swipes with three fingers.** From a phone or a Mac's trackpad, they show all
  windows or switch desktops on the computer that you control.
- **No stuck keys.** If a connection drops, every key and button is let go on
  both sides, and hopdesk reconnects by itself.
- **A way back, always.** **Ctrl+Alt+Shift+Esc** returns the pointer to your own
  computer (Option is Alt on a Mac).

## Platforms

| System | Controls others | Can be controlled | Needs |
| --- | --- | --- | --- |
| macOS | Yes | Yes | macOS 11 or later, Apple silicon or Intel |
| Windows | Yes | Yes | Windows 10 or later, 64-bit (x64) |
| Linux, Wayland | Yes | Yes | GNOME 45 or KDE Plasma 6.1, or later |
| Linux, X11 | Yes | Yes | |
| Android | Yes, as a trackpad and keyboard | No | Android 8 or later, 64-bit ARM |

All devices have to be on the same local network, such as the same Wi-Fi.

Linux and Android have had less testing on real devices than macOS and Windows.
If you try them, please [report](https://github.com/bahdotsh/hopdesk/issues) what
works and what does not.

## Install

Install hopdesk on every device you want to use together. Download the file for
each one from the [latest release](https://github.com/bahdotsh/hopdesk/releases/latest):

| Device | File |
| --- | --- |
| Mac with Apple silicon (M1 or later) | `hopdesk-VERSION-macos-arm64.zip` |
| Mac with an Intel processor | `hopdesk-VERSION-macos-x64.zip` |
| Windows PC | `hopdesk-VERSION-windows-x64.zip` |
| Linux PC, Intel or AMD | `hopdesk-VERSION-linux-x64.tar.gz` |
| Linux, 64-bit ARM | `hopdesk-VERSION-linux-arm64.tar.gz` |
| Android phone | `hopdesk-VERSION-android-arm64.apk` |

On a Mac, **Apple menu > About This Mac** shows the chip or processor. On Linux,
`uname -m` prints `x86_64` for x64 and `aarch64` for arm64.

You can also [build hopdesk from source](#build-from-source).

### macOS

1. Open the zip, and move `hopdesk.app` from the folder it makes to
   **Applications**. Move it before you open it.
2. Open hopdesk. The first time, macOS says that it cannot check the app, because
   the download is not signed with an Apple developer certificate. Close that
   message, open **System Settings > Privacy & Security**, scroll down, and press
   **Open Anyway**. On macOS 14 and earlier you can also Control-click the app and
   choose **Open**.
3. Allow what macOS asks for:
   - **Accessibility**, to read and control the keyboard and mouse. The settings
     page links to it.
   - **Local network**, to reach your other devices.
   - **Desktop, Documents or Downloads**, the first time you copy or drag a file
     from one of them.

hopdesk has no window and no Dock icon. It lives in the menu bar, and its settings
open in your browser.

If you prefer the terminal to step 2, this does the same:

```sh
xattr -dr com.apple.quarantine /Applications/hopdesk.app
```

### Windows

1. Right-click the zip, choose **Extract All**, and put the folder where it can
   stay, such as `C:\Users\YOU\hopdesk`. Keep `hopdesk.exe` and `hopdeskw.exe`
   together.
2. Open `hopdeskw.exe`. The first time, Windows may say that it "protected your
   PC", because the download is not signed. Choose **More info**, then **Run
   anyway**.
3. When the firewall asks, allow hopdesk on private networks.

`hopdeskw.exe` runs hopdesk without a console window, and shows an icon in the
tray, near the clock. `hopdesk.exe` is for [commands](#from-the-command-line).

If Windows says that `VCRUNTIME140.dll` is missing, install the
[Microsoft Visual C++ Redistributable](https://aka.ms/vs/17/release/vc_redist.x64.exe)
and start hopdesk again.

### Linux

The download needs glibc 2.34 or later (Ubuntu 22.04, Debian 12, Fedora 35, or
later) and libxkbcommon, which a desktop already has.

```sh
tar -xzf hopdesk-*-linux-*.tar.gz
install -Dm755 hopdesk-*/hopdesk ~/.local/bin/hopdesk
hopdesk
```

If the shell does not find `hopdesk`, add `~/.local/bin` to your `PATH`, or start
it as `~/.local/bin/hopdesk`. After the first start, hopdesk is among the
desktop's apps, and you can open it from there.

- hopdesk keeps its key in a keyring, such as GNOME Keyring or KWallet, so one has
  to be running and unlocked.
- On Wayland, the desktop asks whether hopdesk may capture input and whether it
  may control the desktop. Allow both. X11 asks nothing.
- If you run a firewall, start hopdesk with `--port PORT` to give it a fixed port,
  and allow that port.

### Android

1. Open the release page on the phone and download the `.apk` file.
2. Open the file. Android asks whether the browser or file manager may install
   apps: allow it, and install. If Play Protect asks, choose to install anyway.
3. Open hopdesk. It asks for the camera only when you scan a link code.

The phone has to be on the same Wi-Fi as the computers.

### Check the download

This is optional. Every release has a file `SHA256SUMS`. Download it to the same
folder, and compare:

```sh
shasum -a 256 -c SHA256SUMS --ignore-missing      # macOS
sha256sum -c SHA256SUMS --ignore-missing          # Linux
Get-FileHash hopdesk-VERSION-windows-x64.zip      # Windows: compare with the line in SHA256SUMS
```

### Build from source

You need [Rust](https://rustup.rs) 1.89 or later, and the code:

```sh
git clone https://github.com/bahdotsh/hopdesk.git
cd hopdesk
```

From 0.3.0 on, releases are also on [crates.io](https://crates.io/crates/hopdesk).
On Windows and Linux, once you have what the sections below ask for, you can build
the newest one from there, without the code:

```sh
cargo install --locked hopdesk
```

Keep `--locked`: without it, Cargo picks newer versions of some libraries that do
not build. On a Mac, build the app as below instead, because macOS gives its
permissions to an app and not to a bare program.

**macOS.** You need the Xcode command line tools (`xcode-select --install`).

```sh
scripts/build-mac-app.sh      # makes target/hopdesk.app
```

Move `target/hopdesk.app` to Applications and open it. The script signs the app
if it finds a certificate of yours, and the permissions then last from one build
to the next. Without one, macOS asks for them again after every build.

Use the app, not `target/release/hopdesk`. By itself, that program has the
permissions of the terminal it was started from.

**Windows.** Install the Visual Studio C++ build tools and CMake first. Then, in
PowerShell:

```powershell
$env:AWS_LC_SYS_PREBUILT_NASM = 1
cargo build --release --locked -p hopdesk
```

The programs are `hopdesk.exe` and `hopdeskw.exe` in `target\release`.

**Linux.** Install CMake, a C compiler and the xkbcommon headers first. On Debian
and Ubuntu:

```sh
sudo apt install build-essential cmake clang libxkbcommon-dev
```

Then:

```sh
cargo build --release --locked -p hopdesk
install -Dm755 target/release/hopdesk ~/.local/bin/hopdesk
```

**Android.** You need the Android SDK with NDK 29, Java 17, and:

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

Android does not install this build over a downloaded one, or the other way
round, because they are signed with different keys. Remove the one before you
install the other.

## Get started

1. Start hopdesk on both devices: open the app on a Mac, `hopdeskw.exe` on
   Windows, and run `hopdesk` on Linux. The settings page opens in your browser
   by itself the first time. Later, open it from the menu bar or tray icon, or
   with `hopdesk settings`.
2. The other device is in the list **On this network**. Press **Link** next to it,
   and a number shows. Type it on the settings page of the other device. Once it
   is taken there, press **Yes, link** on the first. You only do this once.
   If the other device does not take the number, press **Cancel**: you picked
   some other device.
3. Drag the screens to where they stand on your desk.

Now push the pointer off the edge of the screen.

Turn on **Start at login** on the settings page, and hopdesk is there each time
you sign in. To stop it, choose **Quit hopdesk** in its menu, or run
`hopdesk quit`.

### On a phone

Tap a computer in the list, and type the number that the phone shows on that
computer's settings page. Once it is taken there, tap **Yes, link** on the phone.
Then tap the computer again to control it. You can also press **Link** on the
computer, and type its number on the phone.

| To | Do this |
| --- | --- |
| Move the pointer | Slide one finger |
| Click | Tap |
| Right-click | Tap with two fingers |
| Middle-click | Tap with three fingers |
| Scroll | Slide two fingers |
| Show all windows, or the desktop | Swipe up or down with three fingers |
| Switch desktops, or apps on Windows | Swipe left or right with three fingers |
| Drag | Tap, then touch again and keep the finger down |
| Type | **Keyboard** opens the phone's own keyboard, in any language it has |

Ctrl and the other modifiers stay held until the next key, click or swipe.

**Clipboard** lists what was copied lately, on the phone or on a computer. Tap an
item to copy it again. You can also save or share files from there. The list is
gone when the app ends. To copy a file on the phone, choose "Copy to clipboard" in
its file manager: a plain "Copy" may never leave that app.

### Swipes with three fingers

They work from a phone and from a Mac's trackpad, and do what they usually do on
the computer that you control:

| Swipe | Windows | Mac | Linux |
| --- | --- | --- | --- |
| Up | Task View | Mission Control | All windows |
| Down | The desktop | App Exposé | The desktop |
| Left or right | The app used before | The next desktop | The next workspace |

A swipe down after one up goes back, and so does one up after one down. hopdesk
presses that system's own shortcuts for this, so a swipe does nothing where you
have changed or switched off the shortcut. GNOME by itself has none for the
desktop, though Ubuntu does.

### From the command line

| Command | What it does |
| --- | --- |
| `hopdesk` | Runs the app |
| `hopdesk settings` | Opens the settings page |
| `hopdesk status` | Shows the devices and who has control |
| `hopdesk nearby` | Shows the devices on this network that can be linked, and their addresses |
| `hopdesk link DEVICE` | Links with one of them, or answers one that asks |
| `hopdesk code`, `hopdesk link CODE` | Links two devices with a code |
| `hopdesk unlink DEVICE` | Unlinks a device |
| `hopdesk lock`, `hopdesk unlock` | Keeps the pointer on this device, as for a game, or lets it go again |
| `hopdesk back` | Brings the pointer back to this device |
| `hopdesk speedtest` | Measures round trips to a connected device |
| `hopdesk quit` | Stops hopdesk |

`hopdesk --help` lists the rest. On a Mac, the command is
`/Applications/hopdesk.app/Contents/MacOS/hopdesk`. On Windows, it is
`hopdesk.exe` in the folder you unpacked.

### Try it with one computer

hopdesk can pretend to be a second computer, so you can try it with only one:

```sh
hopdesk run                              # this computer
hopdesk run --virtual                    # a pretend PC, in another terminal
hopdesk --profile virtual settings       # the settings page of the pretend PC
```

Link the two as above. What you do to the pretend PC shows on its settings page.

## Update or remove

**To update**, quit hopdesk, put the new version where the old one was, and start
it. Your devices stay linked. Update all your devices together: see
[Known limits](#known-limits).

- On a Mac, a downloaded update needs **Open Anyway** again, and macOS asks for
  the permissions again, because each download has a signature of its own. If
  Accessibility is on and hopdesk still says that it lacks it, remove hopdesk from
  that list and add it again. If macOS asks whether hopdesk may use the key in
  your keychain, choose **Always Allow**.
- On Android, install the new `.apk` over the old one.

**To remove hopdesk:**

1. On the settings page, unlink the device, and turn off **Start at login**. On
   Windows, also turn off the control of administrator programs if it is on.
2. Quit hopdesk and delete the app or program. On Linux, also delete
   `~/.local/share/applications/hopdesk.desktop`.
3. Delete the [folder with the settings and the log](#troubleshooting).
4. hopdesk's key stays in the system's key store, under the name `hopdesk`. Delete
   it there if you like: in Keychain Access on a Mac, in Credential Manager on
   Windows, or in the keyring's app on Linux.

On Android, uninstall the app as any other.

## How it works

You do not need this section to use hopdesk. It is here for the curious, and for
anybody who wants to know what runs on their computer.

```mermaid
flowchart LR
    subgraph A["Device with control (say, the Mac)"]
        hook["Hook on the keyboard<br>and mouse"] --> gateA["Is the pointer<br>here or away?"]
    end
    subgraph B["Device being controlled (say, the PC)"]
        translate["Translate keys for<br>this system and layout"] --> inject["Act as the keyboard<br>and mouse"]
    end
    gateA == "input: real-time link (UDP)" ==> translate
    A <-. "clipboard, files, settings: sealed messages (TCP)" .-> B
```

**Finding each other.** Each device announces itself on the local network with
DNS-SD (also called mDNS or Bonjour), and listens for the others. That is why
there are no addresses to type. Where a network blocks discovery, you can name a
device by address instead: see [Troubleshooting](#troubleshooting).

**Linking.** A device has an identity: a key that hopdesk makes the first time it
runs and keeps in the system's key store (the Keychain, Windows Credential
Manager, or a Linux keyring). To link two devices is to let them learn each
other's identity. Anyone on the network can call their computer "MacBook", so a
name proves nothing: both devices work out a number from the two identities and
something random from each, and it is the same on both only if no other device
is in between. The device where you pressed **Link** shows it, and you type it on
the other. So a request from a stranger cannot be let in with one press. Once you
say yes on the first as well, one sends the other a code that works once and
expires, encrypted. You can also carry such a code across yourself.
After that the devices know each other for good, and input from a device that is
not linked is never accepted.

**Crossing an edge.** hopdesk knows where you placed the screens. When the
pointer is pushed past an edge that leads to another device, this device takes
control: it hides and holds its own pointer, and from then on sends what the
keyboard and mouse do to the other device instead of to its own apps. The other
device acts it out as if a keyboard and mouse were plugged into it. Push back
over the edge, or press **Ctrl+Alt+Shift+Esc**, and control comes home.

**Two ways across the network.** Input and everything else travel apart, so that
a large copied file never makes the pointer stutter:

- *Input* goes over a real-time link: encrypted UDP, straight between the two
  devices. Pointer and scroll positions are sent as "latest wins": if one is
  lost, the next replaces it, and nothing waits for a resend. Key presses and
  clicks are sent reliably and in order, so none is lost or doubled.
- *The clipboard, files and screen layout* go as ordinary encrypted messages over
  TCP. They can take their time.

**Who has control.** One device has control at a time. If two take over at the
same moment, a rule both follow picks the same winner on each, so they never
fight over the pointer. Input that belongs to an older claim is ignored.

**Keys.** A key travels as its place on the keyboard, together with what it
typed. The device being controlled decides what to do with it, because only it
knows its own layout and which app is in front:

- Typed text comes out as the same character, even between different keyboard
  layouts.
- A shortcut becomes the one the receiving system uses: Cmd+C from a Mac is
  Ctrl+C on Windows, and Ctrl+Shift+C in a terminal, where Ctrl+C means "stop".

**When things go wrong.** A lost connection is noticed in about a second. Both
sides then let go of every key and button, so nothing stays held down, and
hopdesk opens a new link by itself.

**In the code.** One thread does nothing but move input. It never waits for
encryption of messages, the clipboard, the disk or the settings page. The
networking is built on the
[Offline Protocol SDK](https://github.com/Offline-Protocol/offline-protocol-sdk),
which provides the identities, the linking and the encrypted links. See
[How the code is laid out](#how-the-code-is-laid-out).

## Security and privacy

A program that sees every key you press has to earn your trust. This is what
hopdesk does:

- **Only linked devices** can send input to a computer or receive input from it.
  Linking takes your yes on both devices, or a code that works once and expires.
- **Everything between devices is encrypted**, and goes straight from one to the
  other over your network. There is no relay and no cloud service.
- **Other devices on your network can see this one's name** and system, and that it
  runs hopdesk, as with a shared printer or folder.
- **They can ask to link with it.** That only shows a question, and nothing happens
  without your yes. Say no to one that you did not start. To see no such questions,
  turn them off on the settings page, or in the app on a phone: a device is then
  heard only while you press **Link** for it yourself.
- **A name in the list proves nothing**, because any device can call itself
  "MacBook". After you press **Link**, say yes only once your other device has taken
  the number. If you say yes without that, you may link a stranger's device.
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

**A device is not in the list.** Check that hopdesk is running there and is 0.4.0
or later, that both are on the same network, and that the firewall lets hopdesk
through. Guest and office networks often keep devices apart or block discovery
(mDNS). Where only discovery is blocked, start hopdesk with a fixed port on one
device, and name it on the other:

```sh
hopdesk run --port 47000                       # on the first
hopdesk run --peer 192.168.1.20:47000          # on the second: the first's address
```

To link without the list, open **Link with a code** on the settings page. Make a
code on one device and paste it on the other, or scan it with a phone. It works
once, for ten minutes, and also with versions before 0.4.0.

**macOS says the app cannot be opened, or is damaged.** See step 2 under
[macOS](#macos). If you opened the app before you moved it to Applications, quit
it, move it, and open it again.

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
- Swipes go to another device only if they do something on the Mac too: see
  **System Settings > Trackpad > More Gestures**. If you chose four fingers there,
  it is four for hopdesk as well.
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
- Some phones use three fingers themselves, as for a screenshot. Switch that off in
  the phone's settings to swipe with three in hopdesk.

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

- Swipes with three fingers on the trackpad of a Windows or Linux computer stay on
  it. Both devices need hopdesk 0.3.0 or later: an older version ignores swipes.
  A Mac that you control needs 0.4.0 or later to switch desktops.
- A lost connection is noticed after about a second. The hotkey does not wait.
- A device is in one group at a time. A new device that you link with one of a
  group is linked with all of it. When both are in a group already, the one where
  you pressed **Link** leaves its own, and hopdesk says so first. With a code, it
  is the one that uses the code that joins.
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

The crates depend on each other from the top of this table down: `hopdesk-core`
knows nothing of networks or systems, which is why all of it can be tested
directly.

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
The files in [`licenses`](licenses) say so, and go into every release.
