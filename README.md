# hopdesk

One keyboard and mouse for all your devices. Push the pointer off the edge of
one screen and it lands on the next; typing and copied text follow it. Mac and
Windows, over your own network, with nothing in between.

## Install

The Offline Protocol SDK release this needs (0.36.0) is not on PyPI yet, so
build its wheel once on each kind of computer. It lands in `vendor/`.

**Mac** (Rust, and the two generators the SDK's build script names):

```
scripts/build-sdk-wheel.sh
python3 -m venv .venv
.venv/bin/pip install --find-links vendor -e '.[dev]'
.venv/bin/hopdesk run
```

macOS asks for Accessibility permission. The settings page links to it.

**Windows** (Python 3.10+, Git, Rust, and the Visual Studio C++ build tools).
In Git Bash, with a checkout of the SDK or a `.tar` of it from `git archive`:

```
scripts/build-sdk-wheel.sh path/to/sdk
python -m venv .venv
.venv/Scripts/pip install --find-links vendor -e '.[dev]'
.venv/Scripts/hopdesk run
```

Let Windows allow it on private networks when the firewall asks.

## Use

1. `hopdesk settings` opens the settings page, as does the menu bar or tray icon.
2. Press **Make a code** on one device and paste it on the other. Once is enough.
3. Drag the screens to where they stand on your desk.

**Ctrl+Alt+Shift+Esc** always brings the pointer back (Option is Alt on a Mac).
`hopdesk --help` lists the rest, including `speedtest`.

### Try it with one computer

```
hopdesk run                              # this computer
hopdesk run --virtual                    # a pretend PC, in another terminal
hopdesk --profile virtual settings       # its screen
```

Link the two as above. What you do to the pretend PC shows on its page.

## Limits

- Windows programs running as administrator, the sign-in screen and UAC
  prompts cannot be controlled.
  While such a program is in front, the pointer cannot leave that PC either.
  The app says so on both computers; click another window there to go on.
- While a Mac has secure input on (a password field, or a terminal's Secure
  Keyboard Entry), its keyboard and mouse stay on it. The app says why.
- A lost connection is noticed after 3 seconds. The hotkey does not wait.
- Copied text up to 250 KB. Items a password manager marks as secret stay.
- Shortcuts go by the place of the key, so between a German and a US keyboard
  Ctrl+Z and Ctrl+Y trade places. Typed text is always right.

## Tests

`pytest` runs everything, with real SDK engines and sockets on this computer
and a pretend keyboard, mouse and screen (`platform/fake.py`).
