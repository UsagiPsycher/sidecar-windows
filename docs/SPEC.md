# Sidecar Windows: specification

Use a window on a Windows PC as an extra display for a Mac, over the local network. The Mac
sees a real monitor (it appears in System Settings > Displays, windows can be dragged to it, it
can even become the main display); the PC shows that monitor in a resizable window or full
screen, and sends its mouse and keyboard back.

Apple's Sidecar does this with an iPad. Nothing equivalent ships for a Windows PC.

## Goals

- Works on a home network with no setup beyond installing two apps: no firewall rule to add,
  no IP to type when mDNS works.
- Latency that makes office work comfortable: under 50 ms glass to glass on Wi-Fi 5/6, under
  20 ms on Ethernet.
- The window *is* the display: resizing the window resizes the Mac's display, pixel for pixel.
- No kernel extension, no driver, no SIP change on the Mac.

## Non-goals (for now)

- Audio.
- Mirroring the Mac's built-in screen (a different feature: capture an existing display).
- Use across the Internet (needs NAT traversal and encryption first; see M4).
- Several PCs at once.

## Architecture

```
 Mac (host)                                               Windows PC (client)
┌──────────────────────────────────────────┐            ┌────────────────────────────────────┐
│ CGVirtualDisplay (private CoreGraphics)  │            │ Tauri 2 app                        │
│   ↓ ScreenCaptureKit (NV12, on change)   │            │  Rust backend (scw-client-core)    │
│   ↓ VideoToolbox H.264, low latency      │  UDP video │   UDP reassembly, keyframe logic   │
│   ↓ Annex B → 1200-byte datagrams  ──────┼───────────►│   ↓ local WebSocket                │
│                                          │            │  WebView2                          │
│ HostSession (HostCore, pure Swift)       │  TCP JSON  │   WebCodecs VideoDecoder (GPU)     │
│   ↑ control messages, input       ◄──────┼────────────┤   → <canvas>                       │
│ CGEvent injection (Accessibility)        │            │   mouse / keyboard → JSON          │
│ Bonjour _scw._tcp                        │◄── mDNS ───┤  mDNS browse                       │
└──────────────────────────────────────────┘            └────────────────────────────────────┘
```

Wire protocol: [PROTOCOL.md](PROTOCOL.md). Mac side: [MAC.md](MAC.md). Windows side:
[WINDOWS.md](WINDOWS.md).

### Why these choices

- **Host = server, client connects.** The Windows firewall blocks inbound connections by
  default and asks for admin rights to open them; outbound TCP plus UDP replies to our own
  probes pass without any rule. The macOS firewall is off by default.
- **UDP for video, TCP for control.** A lost video packet must not delay the frames after it
  (TCP head-of-line blocking would). Control messages and input must arrive, in order: a lost
  key-up means a stuck key.
- **H.264 first.** Hardware encode on every Mac since 2011, hardware decode on every PC GPU, and
  WebCodecs decodes it in WebView2 without extra installs. HEVC is better per bit but needs the
  HEVC extension on some Windows installs; it is planned as an option (M3).
- **No B-frames, keyframes on demand.** Each frame decodes as soon as it arrives. Keyframes
  are 10–30× larger than P-frames, so they are sent only at start, after a resize, and after a
  loss (the client asks).
- **WebView + WebCodecs on the client.** A native D3D11 + Media Foundation pipeline would save
  maybe 1–3 ms; WebCodecs gives hardware decode with far less code and the same UI stack as the
  other Tauri apps. The measured decode time on the simulator stream is about 1 ms. Revisit if
  profiling says otherwise.
- **Private `CGVirtualDisplay` API.** The only way to create a real display without a driver or
  a dummy HDMI plug. It has been stable since macOS 11 and is used by DeskPad, BetterDisplay
  and Chromium's tests. It rules out the Mac App Store.

## Milestones

### M1: it works on a LAN (current)

- [x] Protocol spec, Rust implementation, Swift implementation of the pure parts, shared test vectors.
- [x] Host simulator (`scw-sim`) to develop the client without a Mac.
- [x] Windows client: host list (mDNS), manual address, PIN dialog, stream window, resize →
      display config, full screen, mouse, wheel, keyboard with Ctrl↔⌘ swap, stats bar, settings.
- [x] End-to-end tests against the simulator: Rust (`crates/scw-client-core/tests`) and the
      real app driven through WebView2's DevTools port (`tools/ui-smoke.mjs`).
- [ ] Mac host app: virtual display, capture, encoder, network, input, menu bar UI.
      **Written, not yet compiled**: see MAC.md for the checklist.
- [ ] First real Mac ↔ PC session, latency measured.

### M2: comfortable

- Cursor sent as a separate shape + position (the client draws it locally): the pointer
  then moves at the client's frame rate, without the video latency.
- Windows key, Alt+Tab, Ctrl+Esc captured with a low-level keyboard hook while the window
  has focus (the WebView cannot see them).
- Native mDNS on Windows (`DnsServiceBrowse`) to avoid the firewall prompt that `mdns-sd`
  can trigger when it binds UDP 5353.
- Bitrate adaptation from the client's `stats` (loss and RTT).
- Packet pacing on the host for large keyframes on Wi-Fi.
- Position of the virtual display (left/right/above the Mac's screen), remembered per client.
- Installer (NSIS) and signed Mac app.

### M3: quality

- HEVC option, 4:4:4 for text (HEVC RExt where the hardware supports it).
- Forward error correction (Reed-Solomon over the packets of a frame) to survive Wi-Fi loss
  without a keyframe round trip.
- Pen / touch from Windows Ink devices (pressure → tablet events on the Mac).
- Encryption: X25519 key exchange authenticated by the PIN (SPAKE2 or a PAKE of that family),
  then ChaCha20-Poly1305 on TCP and UDP. Protocol version 2.

### M4: beyond the LAN

- Wired: USB-C/Thunderbolt networking where available (it is just another IP interface).
- Internet: relay or hole punching. Requires M3 encryption.

## Measuring latency

Glass-to-glass: film both screens with a phone at 240 fps while a stopwatch runs on the Mac;
the difference between the two readings is the latency. The `capture_ts_us` in each video
packet and the RTT from ping/pong give a breakdown: capture → encode → network → decode.

## Naming

"Sidecar" is Apple's trademark. The repository name is a working title; pick another product
name before any public release.
