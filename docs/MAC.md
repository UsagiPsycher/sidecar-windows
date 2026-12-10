# Mac host

The host is a menu bar app (`host-mac/`, Swift Package). It creates a virtual display, streams
it to the Windows client and injects the client's input.

**Status:** `HostCore` (protocol, framing, packets, key map, input translation, session state
machine) is written and tested: 24 tests, run on Linux, including byte-for-byte checks against
the Rust implementation. `HostApp` (everything that touches macOS frameworks) is written from
this spec but has **never been compiled**: the first job on a Mac is to build it and work
through the checklist at the end of this file.

## Requirements

- macOS 14 Sonoma or later (ScreenCaptureKit APIs used here, `MenuBarExtra`).
- Xcode 15+ (Swift 5.9+). Apple silicon or Intel.

## Build and run

```sh
cd host-mac
swift test                     # HostCore tests
swift build                    # debug build of everything
scripts/bundle.sh              # release build → build/Sidecar Windows Host.app
open "build/Sidecar Windows Host.app"
```

Run it as an `.app`, not as the bare binary: Screen Recording, Accessibility and Local Network
permissions are granted per app bundle and code signature. With the default ad-hoc signature
macOS asks again after every rebuild; `SIGN_IDENTITY="Apple Development: …" scripts/bundle.sh`
keeps them.

For debugging in Xcode: `open Package.swift`, pick the `HostApp` scheme. Permissions then
apply to Xcode's build product; expect the prompts once.

To test without a PC: run the Windows client's Rust end-to-end test against the Mac instead of
the simulator, or build `scw-client-core` on the Mac (it is portable) and use a small test
binary. The simplest path is still a PC on the same network.

## Source map

```
host-mac/
  Package.swift                         HostCore everywhere; the app targets only on macOS
  Sources/HostCore/                     pure Swift + Foundation, unit-tested
    Messages.swift                      control messages (Codable, snake_case JSON)
    Framing.swift                       u32 length + JSON; FrameReader
    VideoPackets.swift                  UDP packetizer, probe parser, AVCC → Annex B
    KeyMap.swift                        HID usage → kVK code, CGEventFlags constants
    InputTranslator.swift               protocol input → InjectEvent (click counts, drag,
                                        scroll remainders, modifiers, release_all)
    HostSession.swift                   state machine: hello/PIN/trust, display config
                                        validation, ping, input; returns HostActions
  Sources/CGVirtualDisplayBridge/       private CoreGraphics interface declarations
  Sources/HostApp/                      macOS app (not compiled yet)
    HostApp.swift                       @main, MenuBarExtra UI, HostModel
    HostController.swift                glue: server ↔ session ↔ display/capture/encoder
    Network.swift                       NWListener TCP (Bonjour) + UDP; ControlConnection
    VirtualDisplay.swift                CGVirtualDisplay wrapper, mode selection, main display
    ScreenCapturer.swift                SCStream on the virtual display, NV12
    H264Encoder.swift                   VTCompressionSession, low-latency, Annex B output
    InputInjector.swift                 InjectEvent → CGEvent; permission helpers
  Resources/Info.plist                  LSUIElement, local network usage, Bonjour service
  scripts/bundle.sh                     builds and signs the .app
  Tests/HostCoreTests/                  XCTest, reads protocol/test-vectors/vectors.json
```

`HostSession` never does I/O: it takes a `ClientMessage` and returns `[HostAction]`
(`send`, `close`, `applyDisplay`, `forceKeyframe`, `inject`, …). `HostController` performs
them. Keep it that way: everything that can be tested without macOS lives in HostCore.

## Components

### Virtual display (`VirtualDisplay.swift`)

Private API, declared in `CGVirtualDisplayBridge.h`:

1. `CGVirtualDisplayDescriptor`: name, `maxPixelsWide/High` (7680 × 4320), physical size in
   mm (only affects the reported DPI), vendor/product/serial ids, a termination handler and the
   queue it runs on. The handler must be set *before* creating the display.
2. `CGVirtualDisplay(descriptor:)` creates the display. It exists as long as the object lives;
   releasing it removes the display. If the process dies, macOS removes it too.
3. `applySettings(CGVirtualDisplaySettings)` sets the modes list and the `hiDPI` flag.

Mode selection, for a `display_config` of `width × height` pixels at `scale`:

- Register two candidate modes when `scale = 2`: `width/2 × height/2` and `width × height`.
  It is not documented whether mode sizes are points or pixels when `hiDPI = 1`; registering
  both covers both readings.
- Then pick explicitly, among `CGDisplayCopyAllDisplayModes(id, [ShowDuplicateLowResolutionModes])`,
  the mode whose `pixelWidth/Height` equals the request and whose `width` (points) equals
  `width/scale`, and set it with `CGConfigureDisplayWithDisplayMode`.
- Read back `CGDisplayCopyDisplayMode` and report what was applied in `display_ready`.

**To verify on a Mac:** which candidate macOS actually uses, whether 120 Hz modes are accepted
(`maxRefreshHz` in `HostPolicy` is 60 until then), and how long the display takes to appear in
`SCShareableContent` after creation (the capturer retries for 3 s).

Main display (`makeMain`): move the virtual display's origin to (0, 0) and line the others up
to its right, in one display configuration transaction. The previous origins are saved and
restored when the option is turned off or the session ends. Placement of the virtual display
relative to the built-in screen (left/right) is an M2 setting; macOS's default is to the right.

### Capture (`ScreenCapturer.swift`)

- `SCContentFilter(display:excludingWindows: [])` on the virtual display.
- `SCStreamConfiguration`: `width/height` = stream pixels, `minimumFrameInterval` = 1/refresh,
  `pixelFormat` = `420YpCbCr8BiPlanarVideoRange` (NV12, the encoder's native input),
  `colorSpaceName` = sRGB, `showsCursor` = true (until M2's separate cursor), `queueDepth` = 4.
- Only frames with `SCFrameStatus.complete` are encoded. An idle display produces none, so
  bandwidth drops to zero when nothing changes.
- On resize: `updateConfiguration` with the new size, no restart.
- Permission: Screen Recording (`CGPreflightScreenCaptureAccess` /
  `CGRequestScreenCaptureAccess`). Without it, `display_config` is answered with
  `error capture_denied` and the menu shows an "Allow…" button.

### Encoder (`H264Encoder.swift`)

`VTCompressionSession`, H.264:

| Property | Value | Why |
|---|---|---|
| `EnableLowLatencyRateControl` (encoder spec) | true | frames are not held back for rate smoothing |
| `EnableHardwareAcceleratedVideoEncoder` | true | |
| `RealTime` | true | |
| `AllowFrameReordering` | false | no B-frames: decode order = display order |
| `ProfileLevel` | High, auto level | supported by every hardware decoder |
| `H264EntropyMode` | CABAC | |
| `AverageBitRate` | `bitrate_kbps` × 1000 | |
| `ExpectedFrameRate` | refresh | |
| `MaxKeyFrameInterval` / `…Duration` | max / 0 (none) | keyframes only on request |

Keyframes are forced with `kVTEncodeFrameOptionKey_ForceKeyFrame` on the next frame. After a
`keyframe_request`, if no new frame was captured within 40 ms (idle screen), the last pixel
buffer is encoded again as a keyframe with a fresh timestamp.

Output conversion: the sample buffer is AVCC (length-prefixed NAL units). For keyframes the SPS
and PPS are read from the format description (`CMVideoFormatDescriptionGetH264ParameterSetAtIndex`)
and prepended; `AnnexB.fromAVCC` (HostCore, tested) does the rest. `capture_ts_us` comes from
the capture PTS (host time clock).

**To verify:** low-latency rate control rejects some property combinations on some chips; if
`VTCompressionSessionCreate` fails, retry without it and note which Mac needed it.

### Network (`Network.swift`)

- UDP listener first, on 47801, falling back to any free port. Its port goes into the TXT
  record and `hello_ack`.
- TCP listener on 47800 (fallback: any port), `noDelay`, advertised as `_scw._tcp` with the
  computer name and TXT `proto=1`, `udp=<port>`, `id=<host uuid>`.
- Each UDP remote endpoint becomes an `NWConnection`. A probe with the active session id
  selects it as the video flow. Video datagrams are sent in a `batch {}` per frame.
- A second TCP client while a session is active gets `error busy` in reply to its first message.

**To verify:** that `NWListener` UDP connections receive probes reliably, and the throughput of
`send` per datagram at 4K60 (≈ 2 000–4 000 datagrams/s at 20–40 Mbit/s). If it is too slow,
switch the video path to a plain BSD socket (`sendmsg` / `sendmmsg`-style batching).

macOS 15 asks for **Local Network** permission the first time the app talks on the LAN;
`NSLocalNetworkUsageDescription` and `NSBonjourServices` are in Info.plist.

### Input (`InputTranslator.swift` + `InputInjector.swift`)

`InputTranslator` (HostCore) turns protocol messages into `InjectEvent`s:

- Normalized positions → global points inside the display bounds (the right/bottom edge maps
  to the last pixel row/column, not to the next display).
- Mouse moves while a button is held become drags (`leftMouseDragged`…).
- Click count computed from `NSEvent.doubleClickInterval` and a 4-point slop.
- Scroll: DOM sign → CGEvent sign (negated), fractional remainders carried over.
- Keys: HID usage → `kVK_*`; modifiers become `flagsChanged` events and their flags are
  applied to every key event (with left/right device bits). Caps Lock toggles. Arrows and the
  keypad carry `numericPad`; F-keys, arrows and the navigation block carry `secondaryFn`, as a
  real keyboard does.
- A second `key down` for a held key is an auto-repeat (`keyboardEventAutorepeat = 1`):
  macOS does not auto-repeat injected events, so the client forwards the PC's repeats.
- `release_all` and session end release every held button and key, ordinary keys first.

`InputInjector` posts them with `CGEventSource(.hidSystemState)` to `.cghidEventTap`. Requires
the **Accessibility** permission; without it macOS drops the events silently, so the menu shows
a warning.

**To verify:** Back/Forward buttons (`otherMouse*` with button number 3/4), the ISO key left
of Z (HID 0x64 → `kVK_ISO_Section`), and that F-keys reach apps rather than triggering the
Mac's media functions. Volume keys (HID 0x7F–0x81) are mapped to `kVK_Volume*`, but injected
key events with those codes probably do not change the volume: media keys need `NSEvent`
`systemDefined` events (`NX_KEYTYPE_SOUND_UP`…). Left for M2.

### Pairing

A 6-digit PIN is shown in the menu. A client presents it once; its `client_id` is then stored
in UserDefaults (`trustedClients`) and later connections need no PIN. "Known PCs" in the menu
lists them with a Forget button. After 5 wrong PINs in a row the PIN changes (`PinGate`), so it
cannot be brute-forced.

### Threading

- `HostController.queue` (serial): network callbacks, session state, encoder output, sending.
- Main thread: the virtual display object, display configuration, the UI model.
- `scw.capture` queue: ScreenCaptureKit sample handler; it hops to `queue`.
- VideoToolbox output handler: its own thread; it hops to `queue`.
- Display changes run in a `Task`; requests that arrive meanwhile are coalesced to the latest.

The package builds in Swift 5 language mode on purpose: strict concurrency checking would
flag the CoreGraphics/VideoToolbox callbacks everywhere. Revisit once the app works.

## First-run checklist on a Mac

1. `swift test` in `host-mac/` passes.
2. `swift build` compiles `HostApp`. Expect a few fixes: the app code was written without a
   compiler. Likely spots: optional/non-optional mismatches in CoreMedia calls, the
   `CGVirtualDisplay` initializer nullability, `SCStreamFrameInfo` attachment casting.
3. `scripts/bundle.sh`, open the app: the menu bar icon appears, the PIN shows, "Waiting for a
   PC". `dns-sd -B _scw._tcp` in Terminal lists the Mac.
4. Grant Screen Recording and Accessibility (menu buttons), relaunch if macOS asks.
5. On the PC, run the client: the Mac appears in the list. Connect with the PIN.
6. A new display appears in System Settings > Displays at the PC window's size. Drag a window
   onto it: it shows on the PC.
7. Resize the PC window: the display follows within half a second. Toggle HiDPI in the
   client's settings: text gets sharp at the same apparent size.
8. Click, double-click, drag a window, right-click, scroll in Safari, type in TextEdit with
   accents (é, ü) and shortcuts (Ctrl+C on the PC should copy, with "Ctrl as ⌘" on).
9. Alt+Tab away on the PC while holding Shift: nothing stays stuck on the Mac.
10. Leave the Mac idle for a minute: bandwidth near zero (Activity Monitor > Network), the
    image is still there; move a window: it updates at once.
11. Toggle "Main display": the menu bar moves to the PC window. Disconnect: the layout returns.
12. Measure latency (SPEC.md, "Measuring latency") on Wi-Fi and Ethernet; note the numbers
    in SPEC.md.
