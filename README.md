# hopdesk

One keyboard and mouse for all your devices. Push the pointer off the edge of
one screen and it lands on the next; typing and whatever you copied follow it.
Mac and Windows, over your own network, with nothing in between.

- Input is encrypted and goes straight from one computer to the other. Only
  devices you linked with a one-time code can send or receive it.
- Cmd+C on one is Ctrl+C on the other, and typed text is right whatever the two
  keyboard layouts are.
- Copied text and pictures follow the pointer, up to 24 MB. Items a password
  manager marks as secret stay.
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
to which the settings page links, and to use the local network. The permission
belongs to one build unless it is signed; the script says how to sign it.

**Windows** (also the Visual Studio C++ build tools and CMake)

```
set AWS_LC_SYS_PREBUILT_NASM=1
cargo build --release --locked -p hopdesk
```

Keep `hopdesk.exe` and `hopdeskw.exe` from `target\release` together. The second
is the same program without a console window. Let Windows allow it on private
networks when the firewall asks.

## Use

1. The menu bar or tray icon opens the settings page, as does
   `hopdesk settings`. The first run opens it by itself.
2. Press **Make a code** on one device and paste it on the other. Once is enough.
3. Drag the screens to where they stand on your desk.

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

- Windows programs running as administrator, the sign-in screen and UAC prompts
  cannot be controlled. While such a program is in front, the pointer cannot
  leave that PC either. The app says so on both computers; click another window
  there to go on.
- While a Mac has secure input on (a password field, or a terminal's Secure
  Keyboard Entry), its keyboard and mouse stay on it. The app says why.
- A lost connection is noticed after about 3 seconds. The hotkey does not wait.
- Shortcuts go by the place of the key, so between a German and a US keyboard
  Ctrl+Z and Ctrl+Y trade places. Typed text is always right.
- No Linux, and no dragging files between devices.

## How it is made

| Crate | What it does |
| --- | --- |
| `hopdesk-core` | who has control, where the screens stand, what a key means; no input or output |
| `hopdesk-net` | finding, linking and reaching devices, on the Offline Protocol SDK |
| `hopdesk-platform` | keyboard, mouse, screens and clipboard of each system, and a pretend one |
| `hopdesk` | the app, its settings page and the command line |

One thread moves input and never waits for the rest: not for encryption of
messages, the clipboard, the disk or the settings page.

`cargo test --workspace` runs everything, with real SDK engines and sockets on
this computer and a pretend keyboard, mouse and screen.
`scripts/check-windows.sh` type-checks the Windows code on a Mac.

The Python version it replaces is still in `hopdesk/` and `tests/`.
