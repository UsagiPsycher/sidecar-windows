# Windows client

A Tauri 2 app (`client-windows/`). Networking is Rust (`crates/scw-client-core`), video decoding
and input capture happen in the WebView (WebView2, Chromium).

**Status:** working against the host simulator: connection with PIN, 60 fps decode at about
1 ms per frame, input round trip, resize, loss recovery. Not yet tried against a real Mac.

## Build

Needs Rust (MSVC toolchain) and Node.js on Windows.

```bat
build.bat                      :: builds target\release\scw-client.exe and scw-sim.exe
```

Or step by step: `cd client-windows && npm ci && npx tauri build --no-bundle`.

## Trying it without a Mac

```bat
target\release\scw-sim.exe --pin 123456
target\release\scw-client.exe
```

The simulator advertises itself over mDNS and streams a test pattern: a grid (scaling errors
show), a sweeping bar (smoothness), a crosshair at the client's mouse position, the last key's
HID code in binary at the top left, and the button state as a coloured square. `--loss 0.02`
drops 2 % of the datagrams to exercise recovery. `scw-sim --help` lists the options.

`node --experimental-websocket tools/ui-smoke.mjs` runs the whole thing automatically: it
starts both, connects through the UI, checks video and input, and saves a screenshot. A window
opens for a few seconds.

## Layout

```
crates/scw-proto/          wire protocol (shared with the simulator)
crates/scw-client-core/    session: TCP control, UDP reassembly, probes, keyframe requests,
                           ping/stats, mDNS browse, input mapping. No UI, fully tested.
crates/scw-sim/            host simulator (library + CLI)
client-windows/src-tauri/  Tauri backend: commands, events, local WebSocket, settings
client-windows/src/        UI: host list, PIN and settings dialogs, stream stage
  decoder.ts               WebCodecs decoding onto a canvas
  h264.ts                  SPS parsing for the codec string
  geometry.ts              letterboxing, pointer mapping, stream size, wheel units
  frames.ts                binary frame messages from the backend
```

## Data path

1. `scw-client-core` receives UDP datagrams, rebuilds frames (`Reassembler`), holds everything
   back after a loss until a keyframe arrives, and asks for one at most every 200 ms.
2. The Tauri backend forwards each frame over a WebSocket on 127.0.0.1 (random port, random
   token in the URL) as a binary message: 13-byte header (flags, frame id, capture time) + the
   Annex B access unit. The WebSocket keeps the 60 fps stream off the Tauri IPC.
3. `StreamDecoder` configures a `VideoDecoder` from the SPS of the first keyframe
   (`avc1.PPCCLL`), with `optimizeForLatency` and `prefer-hardware`, and draws each output frame
   on a 2D canvas as soon as it comes out. There is no jitter buffer.
4. If a frame id is skipped, the decoder errors or its queue grows beyond 6 frames, it drops
   frames until the next keyframe and asks for one (`{"t":"keyframe"}` on the WebSocket).

The UDP socket's receive buffer is set to 8 MB: Windows' default (64 KB) overflows on a
keyframe burst, which showed up as constant losses on loopback before the change.

## Display size

The stage fills the window. Its size in physical pixels (`CSS size × devicePixelRatio`) is the
stream size, rounded down to even numbers and clamped to 640×480 – 7680×4320, so one stream
pixel is one screen pixel. A `ResizeObserver` sends `set_display` 400 ms after the last resize.

HiDPI: "Auto" asks for scale 2 when Windows scales the screen by 150 % or more. On a 4K
monitor at 150 % a full-screen window gives a 3840×2160 stream that the Mac uses as
"looks like 1920×1080", like a Retina display.

## Input

| PC | Sent as | Notes |
|---|---|---|
| Mouse move | `mouse_move` normalized | coalesced to one per animation frame |
| Buttons 0–4 | `mouse_button` left/middle/right/back/forward | pointer capture while held |
| Wheel | `scroll` | pixel deltas converted to host points; line/page as lines |
| Keys | `key` HID usage | from `KeyboardEvent.code`, so layout-independent |
| Window loses focus | `release_all` | no stuck keys after Alt+Tab |

Settings: "Ctrl as ⌘" (default on) swaps Control and the Windows key, so Ctrl+C copies on the
Mac. "Hide pointer" hides the Windows cursor over the stream (the Mac draws its own in the
image).

Reserved shortcuts, never forwarded: **Ctrl+Alt+Enter** toggles full screen,
**Ctrl+Alt+Shift+Q** disconnects. The WebView cannot see the Windows key, Alt+Tab, Ctrl+Esc or
Ctrl+Alt+Del: Windows handles them first. A low-level keyboard hook (M2) will capture the
first three while the window has focus.

## Settings file

`%APPDATA%\dev.usagipsycher.sidecarwindows\settings.json`: client id (sent in `hello`, the Mac
trusts it after the first PIN), Ctrl/⌘ swap, HiDPI mode, frame rate, bitrate, hide pointer,
recent addresses. `SCW_CONFIG_DIR` overrides the folder (used by the smoke test).

## Firewall

The client only makes outbound connections; video comes back on the UDP socket that sent the
probes, which Windows Defender Firewall allows as replies. No rule is needed for streaming.

Known issue: `mdns-sd` binds UDP 5353 to browse, which may trigger the "Allow access?" firewall
prompt on first launch. Declining only breaks discovery (manual addresses still work). M2
replaces it with the system resolver (`DnsServiceBrowse`, Windows 10 1809+), which needs no
socket of its own. `SCW_NO_MDNS=1` disables browsing.
