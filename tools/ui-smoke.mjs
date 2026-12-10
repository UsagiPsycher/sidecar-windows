// End-to-end smoke test of the real Windows client against the host simulator, on loopback.
//
// Starts scw-sim and scw-client.exe, drives the WebView through the Chrome DevTools Protocol
// (WebView2 remote debugging on 127.0.0.1), connects with a PIN, checks that video is decoded
// and that mouse and keyboard input reach the simulator, then saves a screenshot.
//
// Windows only. Build first (build.bat), then from the repo root:
//   node --experimental-websocket tools/ui-smoke.mjs [screenshot.png]
//
// A window opens for a few seconds. Settings go to a temporary folder, not the user's.

import { spawn } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const bin = (name) => join(root, "target", "release", name);
const CDP_PORT = 9333;
const CONTROL_PORT = 47900;
const PIN = "123456";
const shot = process.argv[2] ?? join(tmpdir(), "scw-ui-smoke.png");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const results = [];
function check(name, ok, detail = "") {
  results.push({ name, ok, detail });
  console.log(`${ok ? "ok  " : "FAIL"} ${name}${detail ? ` (${detail})` : ""}`);
}

const simLog = [];
const sim = spawn(bin("scw-sim.exe"), ["--bind", "127.0.0.1", "--port", String(CONTROL_PORT), "--video-port", String(CONTROL_PORT + 1), "--pin", PIN, "--no-mdns", "--name", "smoke-host"]);
sim.stdout.on("data", (d) => simLog.push(...d.toString().split(/\r?\n/).filter(Boolean)));

const client = spawn(bin("scw-client.exe"), [], {
  env: {
    ...process.env,
    SCW_NO_MDNS: "1",
    SCW_CONFIG_DIR: mkdtempSync(join(tmpdir(), "scw-smoke-")),
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${CDP_PORT}`,
  },
});

let ws;
let nextId = 1;
const pending = new Map();
function cdp(method, params = {}) {
  const id = nextId++;
  ws.send(JSON.stringify({ id, method, params }));
  return new Promise((res, rej) => pending.set(id, { res, rej }));
}
async function evaluate(expr) {
  const r = await cdp("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true });
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.text + " " + (r.exceptionDetails.exception?.description ?? ""));
  return r.result.value;
}
async function waitFor(expr, ms = 8000) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (await evaluate(expr).catch(() => false)) return true;
    await sleep(100);
  }
  return false;
}

try {
  let target;
  for (let i = 0; i < 100 && !target; i++) {
    await sleep(200);
    try {
      const list = await (await fetch(`http://127.0.0.1:${CDP_PORT}/json`)).json();
      target = list.find((t) => t.type === "page");
    } catch {}
  }
  if (!target) throw new Error("WebView2 debugging endpoint not reachable");
  ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((r) => (ws.onopen = r));
  ws.onmessage = (e) => {
    const m = JSON.parse(e.data);
    const p = pending.get(m.id);
    if (p) {
      pending.delete(m.id);
      m.error ? p.rej(new Error(m.error.message)) : p.res(m.result);
    }
  };
  await cdp("Runtime.enable");
  check("UI loaded", await waitFor(`!!document.getElementById("address")`));

  await evaluate(`(() => {
    document.getElementById("address").value = "127.0.0.1:${CONTROL_PORT}";
    document.getElementById("manual").requestSubmit();
  })()`);
  check("PIN asked", await waitFor(`document.getElementById("pin-dialog").open`));
  await evaluate(`(() => {
    document.getElementById("pin").value = "${PIN}";
    document.querySelector("#pin-form button.primary").click();
  })()`);
  check("stream view shown", await waitFor(`!document.getElementById("stage").hidden`));
  check("video decoded", await waitFor(`document.getElementById("screen").width > 0 && document.getElementById("stage-status").textContent === ""`, 10000));
  const size = await evaluate(`[document.getElementById("screen").width, document.getElementById("screen").height, devicePixelRatio, innerWidth, innerHeight]`);
  check("stream matches window", Math.abs(size[0] - Math.round(size[3] * size[2])) <= 2, `${size[0]}x${size[1]} for ${size[3]}x${size[4]} @${size[2]}`);

  const box = await evaluate(`(() => { const r = document.getElementById("screen").getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; })()`);
  await cdp("Input.dispatchMouseEvent", { type: "mouseMoved", x: box[0], y: box[1] });
  await cdp("Input.dispatchMouseEvent", { type: "mousePressed", x: box[0], y: box[1], button: "left", clickCount: 1 });
  await cdp("Input.dispatchMouseEvent", { type: "mouseReleased", x: box[0], y: box[1], button: "left", clickCount: 1 });
  await cdp("Input.dispatchKeyEvent", { type: "keyDown", code: "KeyA", key: "a", windowsVirtualKeyCode: 65 });
  await cdp("Input.dispatchKeyEvent", { type: "keyUp", code: "KeyA", key: "a", windowsVirtualKeyCode: 65 });
  await sleep(800);
  check("click reached host", simLog.some((l) => l.includes('"mouse_button"') && l.includes('"left"')));
  check("key reached host", simLog.some((l) => l.includes('"type":"key"') && l.includes('"code":4')));

  await sleep(2500);
  const stats = await evaluate(`document.getElementById("bar-stats").textContent`);
  const fps = Number(/(\d+) fps/.exec(stats)?.[1] ?? 0);
  check("frame rate", fps >= 20, stats);
  const lostFrames = Number(/(\d+) lost/.exec(stats)?.[1] ?? -1);
  check("no loss on loopback", lostFrames === 0, `${lostFrames} lost`);

  const png = await cdp("Page.captureScreenshot", { format: "png" });
  writeFileSync(shot, Buffer.from(png.data, "base64"));
  console.log(`screenshot: ${shot}`);

  await evaluate(`document.getElementById("btn-disconnect").click()`);
  check("back to host list", await waitFor(`!document.getElementById("picker").hidden`));
} catch (e) {
  check("run", false, e.message);
} finally {
  ws?.close();
  client.kill();
  sim.kill();
}

const failed = results.filter((r) => !r.ok).length;
console.log(failed ? `${failed} check(s) failed` : "all checks passed");
process.exit(failed ? 1 : 0);
