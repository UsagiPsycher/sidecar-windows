import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { StreamDecoder } from "./decoder.ts";
import { parseFrame } from "./frames.ts";
import { containRect, normalize, pickScale, streamSize, wheelToScroll, type ScaleMode } from "./geometry.ts";

interface HostInfo {
  fullname: string;
  name: string;
  host_id: string | null;
  addresses: string[];
  port: number;
}

interface Settings {
  client_id: string;
  swap_ctrl_cmd: boolean;
  scale_mode: ScaleMode;
  refresh_hz: number;
  bitrate_kbps: number;
  hide_local_cursor: boolean;
  recent: string[];
}

type SessionEvent =
  | { kind: "display_ready"; width: number; height: number; scale: number; refresh_hz: number }
  | { kind: "rtt"; ms: number }
  | { kind: "stats"; delivered: number; lost: number; discarded: number; dropped_by_consumer: number }
  | { kind: "host_error"; code: string; message: string }
  | { kind: "closed"; reason: string };

interface ErrorInfo {
  code: string;
  message: string;
}

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;

const picker = $("picker");
const hostsList = $<HTMLUListElement>("hosts");
const hostsEmpty = $("hosts-empty");
const pickerError = $("picker-error");
const recentBox = $("recent");
const stage = $("stage");
const canvas = $<HTMLCanvasElement>("screen");
const bar = $("bar");
const barHost = $("bar-host");
const barStats = $("bar-stats");
const stageStatus = $("stage-status");
const pinDialog = $<HTMLDialogElement>("pin-dialog");
const pinInput = $<HTMLInputElement>("pin");
const pinHint = $("pin-hint");
const settingsDialog = $<HTMLDialogElement>("settings-dialog");

let settings: Settings;
let connected = false;
let scale: 1 | 2 = 1;
/** Host points per stream pixel, from the last display_ready. */
let displayScale = 1;
let rttMs = 0;
let lost = 0;
let ws: WebSocket | null = null;

// ---------------------------------------------------------------------------------------------
// Local media socket

function sendInput(msg: object) {
  if (connected && ws?.readyState === WebSocket.OPEN) ws.send(JSON.stringify(msg));
}

const decoder = new StreamDecoder(
  canvas,
  () => sendInput({ t: "keyframe" }),
  () => (stageStatus.textContent = ""),
);

async function openMediaSocket() {
  const { port, token } = await invoke<{ port: number; token: string }>("media_endpoint");
  const sock = new WebSocket(`ws://127.0.0.1:${port}/?token=${token}`);
  sock.binaryType = "arraybuffer";
  sock.onmessage = (e) => {
    if (!(e.data instanceof ArrayBuffer)) return;
    const f = parseFrame(e.data);
    if (f) decoder.push(f);
  };
  sock.onopen = () => {
    decoder.reset();
    sendInput({ t: "keyframe" });
  };
  sock.onclose = () => {
    ws = null;
    setTimeout(openMediaSocket, 500);
  };
  ws = sock;
}

// ---------------------------------------------------------------------------------------------
// Host picker

function showError(msg: string | null) {
  pickerError.hidden = !msg;
  pickerError.textContent = msg ?? "";
}

function renderHosts(hosts: HostInfo[]) {
  hostsList.replaceChildren(
    ...hosts.map((h) => {
      const li = document.createElement("li");
      const b = document.createElement("button");
      const name = document.createElement("span");
      name.textContent = h.name;
      const addr = document.createElement("span");
      addr.className = "addr";
      addr.textContent = h.addresses[0] ?? "";
      b.append(name, addr);
      b.onclick = () => start(h.fullname, h.name);
      li.append(b);
      return li;
    }),
  );
  hostsEmpty.hidden = hosts.length > 0;
}

function renderRecent() {
  recentBox.replaceChildren(
    ...settings.recent
      .filter((r) => !r.endsWith("._scw._tcp.local."))
      .map((r) => {
        const b = document.createElement("button");
        b.type = "button";
        b.textContent = r;
        b.onclick = () => start(r, r);
        return b;
      }),
  );
}

function askPin(invalid: boolean): Promise<string | null> {
  pinHint.textContent = invalid ? "Wrong PIN. Try again." : "Shown in the menu bar on the Mac.";
  pinHint.className = invalid ? "error" : "muted";
  pinInput.value = "";
  pinDialog.showModal();
  return new Promise((resolve) => {
    pinDialog.onclose = () => resolve(pinDialog.returnValue === "ok" ? pinInput.value : null);
  });
}

async function start(target: string, label: string, pin: string | null = null) {
  showError(null);
  try {
    const info = await invoke<{ host_name: string; address: string }>("connect_host", { target, pin });
    enterStage(info.host_name || label);
  } catch (e) {
    const err = e as ErrorInfo;
    if (err.code === "pin_required" || err.code === "pin_invalid") {
      const p = await askPin(err.code === "pin_invalid");
      if (p) return start(target, label, p);
      return;
    }
    showError(err.message ?? String(e));
  }
}

// ---------------------------------------------------------------------------------------------
// Stream stage

let barTimer = 0;
function flashBar(ms = 2500) {
  bar.classList.add("shown");
  clearTimeout(barTimer);
  barTimer = window.setTimeout(() => {
    if (!bar.matches(":hover")) bar.classList.remove("shown");
  }, ms);
}

function enterStage(hostName: string) {
  connected = true;
  picker.hidden = true;
  stage.hidden = false;
  stage.classList.toggle("hide-cursor", settings.hide_local_cursor);
  barHost.textContent = hostName;
  stageStatus.textContent = "Waiting for the first image…";
  decoder.reset();
  lost = 0;
  sendDisplay(true);
  flashBar();
  void getCurrentWindow().setTitle(`${hostName} — Sidecar Windows`);
}

async function leaveStage(reason: string | null) {
  connected = false;
  decoder.reset();
  stage.hidden = true;
  picker.hidden = false;
  showError(reason);
  renderRecent();
  const w = getCurrentWindow();
  void w.setTitle("Sidecar Windows");
  if (await w.isFullscreen()) void w.setFullscreen(false);
}

let resizeTimer = 0;
let lastSent = "";
function sendDisplay(now = false) {
  clearTimeout(resizeTimer);
  const run = async () => {
    if (!connected) return;
    const dpr = window.devicePixelRatio || 1;
    scale = pickScale(settings.scale_mode, dpr);
    const { width, height } = streamSize(stage.clientWidth || window.innerWidth, stage.clientHeight || window.innerHeight, dpr);
    const key = `${width}x${height}@${scale}`;
    if (key === lastSent && !now) return;
    lastSent = key;
    try {
      await invoke("set_display", { width, height, scale });
    } catch {
      /* not connected */
    }
  };
  if (now) void run();
  else resizeTimer = window.setTimeout(run, 400);
}

new ResizeObserver(() => sendDisplay()).observe(stage);
matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`).addEventListener("change", () => sendDisplay());

function videoRect() {
  const r = canvas.getBoundingClientRect();
  const rect = containRect(r.width, r.height, decoder.videoWidth || r.width, decoder.videoHeight || r.height);
  return { r, rect };
}

function pointerPos(e: MouseEvent) {
  const { r, rect } = videoRect();
  return normalize(e.clientX - r.left, e.clientY - r.top, rect);
}

// Mouse moves are coalesced to one per animation frame.
let pendingMove: { x: number; y: number } | null = null;
function flushMove() {
  if (pendingMove) sendInput({ t: "move", ...pendingMove });
  pendingMove = null;
  requestAnimationFrame(flushMove);
}
requestAnimationFrame(flushMove);

canvas.addEventListener("pointermove", (e) => {
  pendingMove = pointerPos(e);
  if (e.clientY < 6) flashBar();
});
canvas.addEventListener("pointerdown", (e) => {
  canvas.setPointerCapture(e.pointerId);
  pendingMove = null;
  sendInput({ t: "button", b: e.button, down: true, ...pointerPos(e) });
  e.preventDefault();
});
canvas.addEventListener("pointerup", (e) => {
  pendingMove = null;
  sendInput({ t: "button", b: e.button, down: false, ...pointerPos(e) });
  e.preventDefault();
});
canvas.addEventListener("contextmenu", (e) => e.preventDefault());
canvas.addEventListener("auxclick", (e) => e.preventDefault());
canvas.addEventListener(
  "wheel",
  (e) => {
    e.preventDefault();
    const { rect } = videoRect();
    // Host points per CSS pixel of the displayed image.
    const pointsPerCss = decoder.videoHeight ? decoder.videoHeight / displayScale / rect.h : 1;
    sendInput({ t: "scroll", ...wheelToScroll(e.deltaX, e.deltaY, e.deltaMode, pointsPerCss) });
  },
  { passive: false },
);

async function toggleFullscreen() {
  const w = getCurrentWindow();
  await w.setFullscreen(!(await w.isFullscreen()));
}

function isReserved(e: KeyboardEvent): boolean {
  if (e.ctrlKey && e.altKey && !e.shiftKey && e.code === "Enter") {
    if (e.type === "keydown") void toggleFullscreen();
    return true;
  }
  if (e.ctrlKey && e.altKey && e.shiftKey && e.code === "KeyQ") {
    if (e.type === "keydown") void invoke("disconnect");
    return true;
  }
  return false;
}

function onKey(e: KeyboardEvent) {
  if (!connected || stage.hidden || document.querySelector("dialog[open]")) return;
  e.preventDefault();
  if (isReserved(e)) return;
  // Repeats are forwarded as key downs: macOS does not auto-repeat injected events.
  sendInput({ t: "key", code: e.code, down: e.type === "keydown" });
}
window.addEventListener("keydown", onKey, { capture: true });
window.addEventListener("keyup", onKey, { capture: true });
window.addEventListener("blur", () => sendInput({ t: "release_all" }));

bar.addEventListener("mouseleave", () => flashBar(800));
$("btn-fullscreen").onclick = () => void toggleFullscreen();
$("btn-disconnect").onclick = () => void invoke("disconnect").then(() => leaveStage(null));

setInterval(() => {
  if (!connected) return;
  const s = decoder.stats;
  barStats.textContent = `${rttMs.toFixed(1)} ms · ${s.fps.toFixed(0)} fps · ${s.decodeMs.toFixed(1)} ms · ${lost + s.dropped} lost`;
}, 500);

// ---------------------------------------------------------------------------------------------
// Settings

const setSwap = $<HTMLInputElement>("set-swap");
const setCursor = $<HTMLInputElement>("set-cursor");
const setScale = $<HTMLSelectElement>("set-scale");
const setRefresh = $<HTMLSelectElement>("set-refresh");
const setBitrate = $<HTMLInputElement>("set-bitrate");
const setBitrateOut = $<HTMLOutputElement>("set-bitrate-out");
const showBitrate = () => (setBitrateOut.value = `${setBitrate.value} Mbit/s`);
setBitrate.addEventListener("input", showBitrate);

$("open-settings").onclick = () => {
  setSwap.checked = settings.swap_ctrl_cmd;
  setCursor.checked = settings.hide_local_cursor;
  setScale.value = settings.scale_mode;
  setRefresh.value = String(settings.refresh_hz);
  setBitrate.value = String(Math.round(settings.bitrate_kbps / 1000));
  showBitrate();
  settingsDialog.showModal();
};
settingsDialog.addEventListener("close", async () => {
  if (settingsDialog.returnValue !== "ok") return;
  settings = {
    ...settings,
    swap_ctrl_cmd: setSwap.checked,
    hide_local_cursor: setCursor.checked,
    scale_mode: setScale.value as ScaleMode,
    refresh_hz: Number(setRefresh.value),
    bitrate_kbps: Number(setBitrate.value) * 1000,
  };
  await invoke("save_settings", { settings });
  if (connected) {
    stage.classList.toggle("hide-cursor", settings.hide_local_cursor);
    sendDisplay(true);
  }
});

// ---------------------------------------------------------------------------------------------
// Startup

async function main() {
  if (!StreamDecoder.supported()) {
    showError("This WebView has no H.264 decoder (WebCodecs). Update Microsoft Edge WebView2.");
  }
  settings = await invoke<Settings>("get_settings");
  renderRecent();
  renderHosts(await invoke<HostInfo[]>("list_hosts"));
  await listen<HostInfo[]>("hosts", (e) => renderHosts(e.payload));
  await listen<SessionEvent>("session", (e) => {
    const ev = e.payload;
    switch (ev.kind) {
      case "display_ready":
        displayScale = ev.scale;
        break;
      case "rtt":
        rttMs = ev.ms;
        break;
      case "stats":
        lost = ev.lost + ev.discarded + ev.dropped_by_consumer;
        break;
      case "host_error":
        stageStatus.textContent = ev.message;
        break;
      case "closed":
        void leaveStage(ev.reason === "disconnected" ? null : ev.reason);
        break;
    }
  });
  await openMediaSocket();
  document.body.dataset.ready = "1";
}

// Attached at once: a submit before startup finishes must not fall back to a page reload.
$<HTMLFormElement>("manual").addEventListener("submit", (e) => {
  e.preventDefault();
  const v = $<HTMLInputElement>("address").value.trim();
  if (v && settings) void start(v, v);
});

void main();
