# hopdesk: build plan

One keyboard and mouse for all your devices. Push the pointer off the edge of
one screen and it lands on the next; typing follows it. Similar in purpose to
[Deskflow](https://github.com/deskflow/deskflow), built on the Offline Protocol
SDK. `hopdesk` is a working name.

This file is the brief for the agent that builds it. Nothing is built yet.
Written 2026-12-22 against SDK commit `e287f8bf`.

## What we are building

**First release: Mac and Windows, both directions, on one local network.**
Pointer, keyboard, shortcuts, scrolling and text clipboard. Android, iPhone and
direct Wi-Fi come later (milestones 6 to 8).

What should make it better than Deskflow:

- **No addresses to type.** Devices find each other, and you link one once
  with a code.
- **Shortcuts translate.** Ctrl+C on a Windows keyboard is Cmd+C on the Mac,
  and the reverse.
- **No fixed main computer.** Any linked device's keyboard can take over.
- **Typing is right across layouts.** Text sends the intended character;
  shortcuts and held keys send the physical key.
- **No stuck keys**, whatever happens to the connection.

What is and is not possible:

| Device | Control others | Be controlled |
|---|---|---|
| Mac | Yes | Yes, with Accessibility permission |
| Windows | Yes | Yes, except programs running as administrator and the login and UAC screens |
| Linux | Yes | Yes; on Wayland with GNOME 45, KDE Plasma 6.1 or later |
| Android | Yes, as a trackpad and keyboard app | Mostly: an accessibility service for taps, a custom keyboard for typing |
| iPhone | Yes, while the app is open | No: iOS lets no app drive others |

**Licence:** Deskflow is GPL-2.0. Do not copy or port its code. The SDK is
AGPL-3.0-only or commercial, so settle this app's licence before publishing it.

## What the SDK gives us

SDK checkout: `~/projects/offline/offline-protocol-sdk`. Treat it as read-only
from here. If the SDK needs a change, stop and tell the user.

| Need | SDK feature | Read first |
|---|---|---|
| Find devices on the network | `PeerStreamManager` with `advertise` and `discover` (needs the `lan` extra) | `bindings/python/offline_protocol_sdk/peer_stream_manager.py` |
| Link my own devices | `create_device_link_code`, `link_device_with_code`, `linked_devices`, `unlink_device` | `docs/spec/device-linking.md`, ADR 0042 and 0043 |
| Fast input | `RealtimeChannel` | `bindings/python/offline_protocol_sdk/realtime.py`, ADR 0040, `docs/bridges/python.md` P19 |
| Working example of two engines and a channel | | `bindings/python/tests/test_realtime.py` |

Facts that shape the design:

- **Real-time links are not in a published release.** They are absent from
  0.35.1 and expected in 0.36.0. Check PyPI first. Until then, build a wheel
  (milestone 0).
- **Only Python has a driver for real-time links on the desktop.** The C# and C
  bindings have the calls but no driver.
- **The SDK's local API refuses `realtime_*`.** The app must hold
  `ProtocolManager` in its own process. The other demos in `../` talk to the
  local service, so do not copy that part of them.
- A channel has two kinds of send, each at most 1,024 bytes:
  `send_latest(key, data)` may be lost and the newest wins;
  `send_reliable(data)` arrives once and in order.
- Opening one needs a confirmed session and a live direct link to the peer.
  There is no relay or Bluetooth fallback.
- A silent link ends after 3 seconds. A link that ends does not come back: open
  a new one. Opening can take seconds on a lossy network, so show "connecting".
- Offers arrive as `realtime_link_offered` on the engine's thread. Hop to the
  event loop before accepting.
- `host` must be this device's own private address on the shared network, never
  a wildcard. Re-pick it when the network changes.
- **Never send input as ordinary SDK messages.** They save encryption state to
  disk each time; before the recent speedups they managed about 48 a second in
  a test on this Mac, and a mouse needs 125.

## Design

Python 3.10+, one background process per computer, with a small settings page
served on `127.0.0.1`. Python is the choice because it has the driver on both
systems. It may prove too slow for input, so milestone 1 measures that before
anything is built on top.

```
hopdesk/
  engine.py      ProtocolManager, discovery, linking
  link.py        one RealtimeChannel per linked device, reconnect
  wire.py        encode and decode input frames (pure, no I/O)
  layout.py      screen arrangement and edge crossing (pure)
  session.py     who has control, held keys, takeover (pure state machine)
  keymap.py      key codes, shortcut translation (pure)
  clipboard.py
  platform/
    base.py      Capture and Inject interfaces
    macos.py     CGEventTap, CGEventPost (pyobjc)
    windows.py   low-level hooks, SendInput (ctypes)
    fake.py      for tests
  web/           settings page
```

Keep the pure modules free of platform and SDK imports, so most of the logic
is tested without two computers. Run capture on its own thread; the system
disables a hook or event tap that answers slowly, so its callback only queues
the event and returns. Detect a disabled tap on macOS and enable it again.

### Input on the wire

| Input | Send as | Content |
|---|---|---|
| Pointer | latest | Running totals of dx and dy, plus a control-session number |
| Scroll | latest, own key | Running totals |
| Keys, buttons | reliable | Press or release, physical key, character if any, modifiers, and the pointer totals at that moment |
| Enter, leave, takeover | reliable | Screen, position, session number |
| Clipboard | ordinary SDK message | Text, fetched on paste or crossing |

- Send totals, never steps, so the next value repairs a lost one.
- Pointer and keys travel separately, so a click can overtake a move. That is
  why a button event carries the pointer totals: apply them before the click.
- Ignore anything with an old session number.
- Version the format from the first byte, and drop frames that do not parse.

### Rules that must always hold

1. **Input is injected only from a linked device.** Check the sender is in
   `linked_devices()` before accepting an offer, and end the channel when that
   device is unlinked. Being nearby, or having a session, is not permission.
2. **Every held key and button is released** when a channel ends, control moves,
   the app quits or the computer sleeps. The receiver does this itself, in
   `on_ended`; it cannot rely on a message arriving.
3. **The user can always get control back.** One fixed hotkey returns the
   pointer locally, handled before anything touches the network. If the link
   drops, local input comes back at once.
4. **Injected events are never captured again.** Tag them, or two devices will
   feed each other.
5. **One device has control at a time.** Two devices taking over at once must
   settle on the same winner.
6. **Keystrokes are never logged or saved**, debug logs and crash reports
   included. Clipboard contents too.
7. **Do not forward input while macOS secure input is on** (password fields).
   Show why.

## Milestones

Finish each one, show its check passing, then go on. Commit at each.

**0. Setup.** Package skeleton, tests, and an SDK that has `RealtimeChannel`.
If 0.36.0 is on PyPI, use `offline-protocol-sdk[lan]>=0.36.0`. If not, build a
wheel from the SDK:
- Work in a throwaway copy made with `git archive`, never the checkout: the
  scripts edit files in place.
- `bindings/python/scripts/build-desktop.sh` builds the library with real-time
  links on. A plain `cargo build` leaves them off, and the calls are refused.
- `bindings/python/scripts/build-wheel.sh macos-arm64 <library> <version>`
  makes the wheel. The Windows wheel has to be built on Windows.
- *Check:* two engines on this Mac open a channel, as `test_realtime.py` does.

**1. Speed test, before any app code.** Send mouse-like traffic (125 pointer
values and 10 key events a second) between the Mac and the Windows PC over
Wi-Fi. Echo each event and report round trip at 50%, 95% and 99%, plus loss
and CPU. Two clocks do not agree, so measure round trips, not one-way delay.
- *Target:* 95% of round trips under 20 ms on good Wi-Fi (about 10 ms each
  way). This is a goal; nothing has been measured over a radio yet.
- *If it misses,* find out whether the time goes to Python, the SDK or the
  Wi-Fi, and bring the numbers to the user before continuing. Moving capture,
  injection and the channel driver to native code is the likely fallback.

**2. Link two devices.** Discovery, link code, device list, unlink, reconnect
after sleep and after a network change.
- *Check:* link once, restart both, and they reconnect with no input. An
  unlinked device's offer is declined.

**3. Pointer and keyboard, Mac to Windows and back.** Edge crossing, clicks,
scrolling, modifiers, key repeat, the return hotkey, permission prompts.
- *Check:* hold Shift and drag, then cut the Wi-Fi: nothing stays held on
  either side, and the local pointer returns.

**4. Shortcuts, layouts and clipboard.** Shortcut translation with per-app
exceptions (Ctrl+C in a terminal), different layouts on each side, dead keys,
input methods, text clipboard both ways. Skip clipboard items that password
managers mark as concealed.
- *Check:* a table of key cases per layout pair, run as tests on `keymap.py`.

**5. Make it usable.** Settings page to drag screens into place, several
monitors, mixed scaling, takeover from any device, menu bar or tray icon, start
at login, installers. The settings page must reject requests from other sites
(check Host and Origin, and require a token).
- *Check:* a new user goes from install to a working setup in five minutes.

**6. Android** as a trackpad and keyboard, then as a target. The first half is
built, with the same Rust crates as the computers. Tried in an emulator with a
pretend PC, not yet on a real phone. As a target, Google Play makes
apps declare and justify an accessibility service, so approval is a risk.

**7. iPhone** as a trackpad and keyboard. The Rust crates may serve here too. A
web page on the SDK's browser binding is the other way: it needs a public HTTPS
address, a new code each time hopdesk restarts, and has no real-time link.

**8. No shared network.** The SDK sets up direct Wi-Fi between iPhone and
Android, not for Mac or Windows. Research first.

**9. Linux.** Built: Wayland through the desktop's portals, and X11. Tried on
GNOME 48 and Xvfb in containers with made-up input, not yet on a real computer,
nor on KDE.

**10. Dragging files.** Built for macOS and Windows: the drag is ended where it
began, the files are sent as copied ones are, and the other computer begins a
drag of its own. Tried by a program on build machines, not yet by hand between
two real computers. Linux can only take them, onto its clipboard.

Not planned: the Windows login and UAC screens.

## Ask the user before starting

1. Is there a Windows PC for testing? Milestones 1, 3 and 4 need a real one. If
   not, milestone 1 can run between two Macs.
2. Is Python acceptable for the first release if milestone 1 meets the target?
3. Name, licence, and whether the repository is public.

## Working rules

- Do not claim a speed that was not measured, and say on what hardware it was.
- Say plainly when something was tested only with `platform/fake.py`.
- Test on real devices before calling milestones 1 to 5 done.
- Do not push, publish or create a remote repository without being asked.
