import { test } from "node:test";
import assert from "node:assert/strict";
import { codecFromAnnexB, nalOffsets } from "../src/h264.ts";
import { containRect, normalize, pickScale, streamSize, wheelToScroll } from "../src/geometry.ts";
import { isNext, parseFrame } from "../src/frames.ts";

test("finds NAL units with 3- and 4-byte start codes", () => {
  const d = new Uint8Array([0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x68, 2]);
  assert.deepEqual(nalOffsets(d), [4, 9]);
});

test("codec string from SPS", () => {
  // SPS: High profile (100 = 0x64), constraints 0x00, level 5.1 (0x33)
  const d = new Uint8Array([0, 0, 0, 1, 0x67, 0x64, 0x00, 0x33, 0xac, 0, 0, 0, 1, 0x68, 0xee]);
  assert.equal(codecFromAnnexB(d), "avc1.640033");
  assert.equal(codecFromAnnexB(new Uint8Array([0, 0, 1, 0x41, 9])), null);
});

test("contain rect letterboxes", () => {
  assert.deepEqual(containRect(200, 100, 100, 100), { x: 50, y: 0, w: 100, h: 100 });
  assert.deepEqual(containRect(100, 200, 100, 50), { x: 0, y: 75, w: 100, h: 50 });
});

test("normalize clamps", () => {
  const r = { x: 50, y: 0, w: 100, h: 100 };
  assert.deepEqual(normalize(100, 50, r), { x: 0.5, y: 0.5 });
  assert.deepEqual(normalize(0, 150, r), { x: 0, y: 1 });
});

test("scale and stream size", () => {
  assert.equal(pickScale("auto", 1), 1);
  assert.equal(pickScale("auto", 1.25), 1);
  assert.equal(pickScale("auto", 1.5), 2);
  assert.equal(pickScale("1", 2), 1);
  assert.deepEqual(streamSize(1280, 720, 1.5), { width: 1920, height: 1080 });
});

test("wheel units", () => {
  assert.deepEqual(wheelToScroll(0, 100, 0, 0.5), { dx: 0, dy: 50, unit: "pixel" });
  assert.deepEqual(wheelToScroll(0, 3, 1, 0.5), { dx: 0, dy: 3, unit: "line" });
  assert.deepEqual(wheelToScroll(0, 1, 2, 0.5), { dx: 0, dy: 20, unit: "line" });
});

test("frame message header", () => {
  const b = new Uint8Array([1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 7, 0xaa, 0xbb]);
  const f = parseFrame(b.buffer)!;
  assert.equal(f.keyframe, true);
  assert.equal(f.frameId, 256);
  assert.equal(f.captureTsUs, 7);
  assert.deepEqual([...f.data], [0xaa, 0xbb]);
  assert.equal(parseFrame(new ArrayBuffer(3)), null);
});

test("frame id continuity wraps", () => {
  assert.ok(isNext(null, 5));
  assert.ok(isNext(4, 5));
  assert.ok(isNext(0xffffffff, 0));
  assert.ok(!isNext(4, 6));
});
