# The driver's protocol

A driver is one program on the computer it operates. The plugin starts it over the machine's own connection and talks to
it over its standard input and output. This page is what a driver has to do; `driver/wire.swift` is the macOS side,
`driver-windows/src/wire.rs` the Windows side, `driver-linux/src/wire.rs` the Linux side (pi-phone's fork), `protocol.ts`
the plugin's. `scripts/conformance.mjs` runs the same scenarios against any of them.

## Frames

Both ways, one after the other, all numbers little endian:

| Bytes | What |
| --- | --- |
| 4 | the length of what follows, 5 to 1,048,576 |
| 1 | the kind; its high bit (`0x80`) is set while more of the same message follows |
| 4 | the id of the request or stream |
| the rest | the body |

A message longer than 64 KiB goes in pieces of 64 KiB. Pieces of different messages may be mixed, so a click never waits
for a picture. Order holds within one kind and id, and between a request's bytes and its answer. Requests may come in pieces
too, at most 1 MiB together. A frame outside the bounds or a message without end ends the connection. Logs go to standard
error. When its input ends the driver lets go of what a viewer holds down, finishes the action under way, closes a menu it
opened, and ends. What is held down is let go even when the driver is killed. It also ends itself when it hears nothing at
all for ten minutes: a plugin with a use for it sends `ping` every two.

| Kind | From | Body |
| --- | --- | --- |
| 1 hello | driver, id 0, first and once | JSON `{ protocol: 2, version: "driver-v7", system: "macos", pid }` |
| 2 request | plugin | JSON `{ do, … }`; the plugin chooses the id |
| 3 answer | driver | JSON, the answer to the request with that id |
| 4 failure | driver | JSON `{ code, message, … }`, instead of an answer |
| 5 bytes | driver | a picture, sent before the answer of the same id that describes it |
| 6 event | driver | JSON, the news of the stream with that id |
| 7 video, 8 still | driver | a picture of the stream with that id (below) |
| 9 input | plugin | what a viewer did (below) |
| 10 feedback | plugin | what a viewer has drawn (below) |

Requests run one after the other. Three wait for no other: `cancel`, `unview` and `control`. The plugin refuses a driver
whose `protocol` is not its own.

## Requests

Points are in the window, from its top left, in points (not pixels). A frame is `[x, y, width, height]`.

Numbers are bounded: places 0 to 100,000, `dx` and `dy` 10,000 either way, `display` 32 bits. Anything else is refused with
`bad_request`, as is everything a driver can't turn into what its system takes.

Every request from `tree` to `close_menu` names a target: `app` (bundle id, name or process
id) and optionally `window` (its number, or a part of its title; left out: the app's main window). An element is named by
`ref`, or by `label` and `role`: the same label wins over one that starts with it, over one that holds it, in any case.

| `do` | Takes | Answers |
| --- | --- | --- |
| `ping` | | `{ at? }`: the computer's clock in microseconds, the one pictures are captured by |
| `cancel` | `request` | `{}`; takes the request with that id back: one that waits is not begun, one under way stops where it is. It fails with `stopped` |
| `status` | | `{ system, osVersion, locked, permissions: [{ id, name, granted }], holder?: { name, path } }` and more a system has to say: `private` on macOS; on Windows `signedIn`, `session`, `limits` (what can never be seen or operated) and, where there is no desktop to work on, `problem` (why, for a person). Windows asks for no permissions |
| `permissions` | `settings?` | brings up the system's own prompts for what is missing, with `settings` also its settings page; answers as `status` |
| `apps` | `app?` | `{ apps: [{ app, bundle, pid, inFront, windows: [{ window, title, at, onScreen }], administrator? }] }`; `administrator`: Windows keeps the driver away from it |
| `tree` | `label?`, `role?`, `limit?` (300), `offscreen?` | `{ app, window, elements, more?, scrolledOut?, cut? }` |
| `screenshot` | `size?` (longest edge, pixels), `region?` | a PNG as bytes, and `{ window, mimeType, width, height, region, pixelsPerPoint }` |
| `press` | an element, or `menu` (`File > Save`); `contextMenu?` | `{ did, element }` |
| `type` | `text`, an element?, `replace?` | `{ did, element, arrived: "yes" \| "changed" \| "unknown" }` |
| `key` | `key` (`shift+tab`), an element?, `count?` | `{ did, focus?, selection?, warning? }`, or as `press` for a menu's shortcut |
| `click` | an element or `x`, `y`; `button?`, `count?`; needs `mayDisturb` | `{ did, element?, pictureChanged? }`: the last where the app names nothing there |
| `scroll` | `dx?`, `dy?` (down and right positive), an element or `x`, `y`? | `{ did, element? }` |
| `close_menu` | | `{ did }` |

An element is `{ ref, role, at, label?, value?, valueLength?, states? }`. A `ref` (`e12`) names the same element for as
long as it lives. Roles are macOS's without `AX`: `Button`, `CheckBox`, `RadioButton`, `TextField`, `TextArea`,
`PopUpButton`, `ComboBox`, `MenuItem`, `Link`, `Row`, `Cell`, `StaticText`, `Image`, `Slider`, `Tab`, `Heading`, `Group`,
`Window`. States: `disabled`, `focused`, `selected`, `expanded`, `collapsed`, `password`.

Every action (`press` to `close_menu`) also takes and answers:

- `see: "changes"`: `changes: { came, went, changed }`, each a list of elements, at most 25 (`cameMore`, … say how many
  more); `see: "screenshot"`: `screenshot` as that request answers it, and its bytes.
- `choose`: the item to take of the menu the action opens (`Green`, `Font > Bold`); answers `chose`.
- `mayDisturb`: the caller accepts what the person at the computer notices: a click that brings the window above others, a
  menu that has the keyboard while it is open.
- `surroundings: { before, after }`, each `{ front, keyboard, pointer: [x, y], windowOrder: [window, …] }`. `keyboard` is
  the app that gets what is typed; it is not always the one in front.
- `raised: true` when the window came above others, `keyboardAwayMs`, and `note` when a person used the computer meanwhile.

**The promise.** An action leaves the app in front, the keyboard, the order of the windows and the pointer as they were,
and fails if it did not. An app in front is refused: someone is using it. A menu in a window of its own is never left open:
with `choose` its item is taken, without it the items come back as `menu: [{ item, disabled }]` and it is closed. Without
`mayDisturb` it is not opened, or closed at once if it opens after all. No key is sent that nothing takes.

**The person wins.** Before every event, press and change of an action a driver asks again: was the request taken back, is
the screen locked, does someone use the app now? Then it stops there, what it pressed comes up, a menu it opened closes, and
the request fails; text says how many characters are `typed`. Text also stops where the focus leaves its field. What a
request read or saw is not told once the screen is locked, however late. (pi-phone's fork, Windows from
`driver-windows-v2-pp.1`: `apps`, `tree` and `screenshot` still answer while the screen is locked, marked `locked: true`,
in a refusal too; Windows may give no picture of a window then.)

| Failure | Means |
| --- | --- |
| `no_desktop` | nobody is signed in at the computer's screen, or not the user the connection signs in as; the message says which |
| `locked` | the screen is locked: only `status`, `permissions` and `ping` answer (pi-phone's fork on Windows: `apps`, `tree` and `screenshot` too, marked `locked: true`) |
| `not_permitted` | a permission is missing (`permission`, `holder`) |
| `no_app`, `no_window`, `no_match`, `gone` | not there (any more) |
| `ambiguous` | several elements fit (`candidates`) |
| `in_use` | someone uses the app: nothing was done, or it stopped where it was |
| `stopped` | the request was taken back |
| `busy` | someone types at the computer and the action needs a pause, or someone drags in this window; it was not begun, or stopped halfway |
| `may_disturb` | needs `mayDisturb`; nothing was done, or the menu was closed again |
| `took_keyboard`, `took_focus`, `raised_window`, `moved_pointer` | it was done, and broke the promise |
| `disabled`, `no_action`, `no_focus`, `not_typed`, `scrolled_out`, `not_on_screen`, `menu_open` | it can't be done like this |
| `bad_request`, `unsupported`, `failed` | the request is wrong; the system lacks what it needs; anything else |

## The live view

`{ do: "view", display?, codecs, width, height }` starts a stream with the request's own id: `codecs` in the viewer's order
of preference (`"hevc"`, `"h264"`), `width` and `height` what it shows, in pixels. It answers `{ codec, width, height,
displays: [{ display, name, width, height, main }], system?, hardware? }`, `codec` the one taken, `system` where the
keyboard is not a Mac's (`windows`), `hardware` whether the graphics card encodes. `{ do: "unview", stream }` ends it, also
before it started: nothing is captured then, whatever answers late.

`{ do: "control", stream, on }` gives the viewer the mouse and keyboard, or takes them: `{ controls }`. A viewer has neither
until then, and what it sends is dropped. Given back they are gone at once: what is held comes up, and what was sent and not
done yet is dropped. It fails with `not_permitted`, `locked`, or `failed` where the driver can't let go of what is held or
can't notice the person at the computer.

Events: `{ stopped: why, byPerson? }`: the stream is over. `byPerson`: someone at the computer ended it, which ends every
stream, and nobody asks again by itself. `{ locked: true }`: the screen was locked, and the stream is over but for one thing:
nothing is captured or sent any more, the control is gone, and it says `{ locked: false }` once the screen is unlocked. The
viewer then asks for another. `{ controls: false }`: the driver took the control away for another reason.

Any number of streams may show a computer and control it at once. The driver does the input messages of all of them one
after the other, each whole. Whose turn it is with a drag or the keyboard is the plugin's to say, and it needs two events
of every stream that has the control:

- `{ did: n }`: n input messages of this stream are done, or dropped. Moves alone don't count. It comes when the last key of
  a text is out, not when the text came in; until then nobody else gets the keyboard. With `late: true` this one was left
  out: it had waited for more than a second for what came before it, or, with `refused: true` too, the computer did not take
  it. What goes up is never late, and a move is left out alone. Whatever this stream sent after a lost one goes with it,
  and nothing of it counts until the plugin sends a release: a word is not typed without the click it was meant to follow.
  Typing that waits for the same viewer's own typing right before it may be done late: it goes to the same place.
- `{ ignored: "no_control", message }`: input came though nobody controls the view: it goes nowhere. Said once until control is
  given.
- `{ caret: [x, y] }`: where the text cursor is, as places in input: to who controls the view, where the app in front says it.
- `{ pointer: [x, y], shape }`: the computer's own pointer is there now, or looks different; to every viewer. `shape`: `arrow`,
  `text`, `hand`, or where a window can be made larger `ew`, `ns`, `nwse`, `nesw`. It is in the picture too: a viewer whose
  fingers move a pointer of its own draws that one by this.
- `{ used }`: someone at the computer uses its own mouse or keyboard, or rests: a second after their last event, and never
  while they hold a button or key. It also comes with every `control` given, before the answer. While it is true nothing of
  any viewer counts, and what they held comes up.

A driver that can't notice the person at the computer refuses the control, and takes it back when it can't any more.

**Video and stills** start with a header, then the picture:

| Bytes | What |
| --- | --- |
| 4 | the picture's number, rising by one; video and stills are numbered apart |
| 8 | when it was captured, in microseconds of the driver's clock |
| 2, 2 | width, height of the whole screen as it is sent, in pixels |
| 1 | the format: 1 H.264, 2 HEVC, 3 AV1, 16 PNG, 17 WebP |
| 1 | flags: 1 a key frame |
| 2 | how many rectangles follow |
| 8 each | a rectangle that is new: x, y, width, height, 2 bytes each |

A viewer draws only the rectangles of a video picture, so what it drew sharp before stays sharp. A still is one rectangle,
lossless, and holds just that part: a driver sends it for a place that was sent as video and has been quiet for a moment.
A viewer leaves out a still that a later captured video picture has drawn over. A key frame is new everywhere, and its size
may differ from the one before.

H.264 and HEVC are Annex B, with the parameter sets in every key frame; no frame refers to a later one. Colours are sRGB.

**Input** is one record after the other, a byte for the type first. Places are 0 to 65535 over the picture.

| Type | Then |
| --- | --- |
| 1 move | u16 x, u16 y |
| 2 button | u8 button (0 left, 1 right, 2 middle), u8 down, u8 click count, u16 x, u16 y |
| 3 scroll | i16 dx, i16 dy (points, down and right positive), u16 x, u16 y |
| 4 key | u8 down, u16 USB HID usage (page 7), u8 modifiers |
| 5 text | u16 length, at most 20,000, UTF-8 |
| 6 shortcut | u8 modifiers, u8 length, one character as UTF-8: the driver finds its key on the computer's own layout |
| 7 release | every button and key that is down; alone in its message it goes before all that waits, which is dropped |

Modifiers: 1 shift, 2 ctrl, 4 alt, 8 cmd (Windows: win). The driver releases everything when the stream or its input ends.

**Feedback**, 18 bytes: u32 the last video picture drawn, u32 the last still drawn, u8 flags (1 send a key frame, 2 send
everything sharp), u8 zero, u16 width, u16 height the viewer shows now, u32 the kbit/s it may use (0: not known). A viewer
sends it after each picture and when something in it changes. A driver sends no more pictures ahead of it than the line
holds and then the newest, follows the line with its bit rate, sends stills in small pieces, and takes a new size with a key
frame. The drivers take what the line carries from these answers alone.

## Windows

The driver is one program (`driver-windows/`). It needs a desktop, and a program started over SSH or by a service has none:
started there, it says hello, asks the Task Scheduler to start the same file in the desktop of the user it runs as, and
passes the frames on. The task has no trigger, runs only while that user is signed in, with the user's ordinary rights even
where the connection has an administrator's, and is deleted as soon as it runs. The two sides meet on two named pipes with
random names that only that user may open, from that computer only. Either side ends with the other. While there is no desktop
every request says why (`no_desktop`), and the next one looks again.

A request that takes longer than 40 seconds, because an app doesn't answer, fails with `failed`; the ones after it go on.

A driver on a machine whose Pi already runs in the desktop needs none of that: it runs there directly.

Windows counts clicks by itself: a press right after another at the same place is a double click, whatever the input says. So
where a button's click count is 1 the driver presses a few pixels beside the last one, or a tap and then a drag of a title bar
would make the window as large as the screen.

Roles are named as on macOS; `cmd` in a key is Ctrl. A window's points are its pixels at 100 % scaling. An app is named by
its name, its program's file (`notepad.exe`), its package's id or its process id.

## Linux

pi-phone's fork has a Linux driver (`driver-linux/`). It works on X11, a person's desktop or a virtual one (Xvfb), through
the apps' accessibility (AT-SPI) on the accessibility bus; on Wayland every request but `status` and `ping` fails with
`unsupported`, and `status` says why in `problem`. Started over SSH it finds the desktop of the user it runs as by
itself: the display, its key and the buses of the newest program of that user that has a display. Where there is none,
requests fail with `no_desktop`.

`status` also says `signedIn`, `session` (`x11`, `wayland`), `display`, `limits`, and `problem` where something is missing.
Its one permission, `accessibility`, is whether apps that ask first (Qt, Chromium, Electron, Java) show their
accessibility; `permissions` turns it on (`org.a11y.Status`). GTK apps always show it. The live view is not on Linux yet:
`view` and `control` fail with `unsupported`.

An app is named by its accessibility's name, its window class or its process id; a window by its X window's number or a
part of its title. Points are pixels. Locked is what logind says of the user's graphical session, or a screen saver on
the session bus; as in pi-phone's Windows driver, `apps`, `tree` and `screenshot` still answer then, marked `locked: true`.
An app run as another user (root) is marked `administrator: true` and kept away.

In the background `press`, `type`, `choose`, `menu`, `scroll` and many keys are done through the element's own
accessibility: its action, its editable text, its selection, its scroll bars' value. What a pop-up button or a menu would
open is listed without opening it. X gives keys only to the window in front, so a key that is not one of editing in a
field (characters, Backspace, Delete, left, right, Home, End, Ctrl+A) or Return and Space on what can be pressed fails
with `may_disturb`; with `mayDisturb` the window is brought to the front for it and the key typed with the computer's
own keyboard (XTest), and the window that was in front comes back after. The person's own input is told from the
driver's by X's idle time.
