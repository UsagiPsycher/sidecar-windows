// Pure layout math, kept apart from the DOM so it can be unit-tested.

export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** Where a video of `vw × vh` lands inside a `cw × ch` box with `object-fit: contain`. */
export function containRect(cw: number, ch: number, vw: number, vh: number): Rect {
  if (vw <= 0 || vh <= 0 || cw <= 0 || ch <= 0) return { x: 0, y: 0, w: cw, h: ch };
  const s = Math.min(cw / vw, ch / vh);
  const w = vw * s;
  const h = vh * s;
  return { x: (cw - w) / 2, y: (ch - h) / 2, w, h };
}

/** Pointer position in CSS pixels → normalized position in the stream, clamped to [0, 1]. */
export function normalize(px: number, py: number, r: Rect): { x: number; y: number } {
  const clamp = (v: number) => Math.min(1, Math.max(0, v));
  return { x: clamp((px - r.x) / r.w), y: clamp((py - r.y) / r.h) };
}

export type ScaleMode = "auto" | "1" | "2";

/** HiDPI factor to ask the host for. Auto picks 2 when Windows scales the display by 150 % or more. */
export function pickScale(mode: ScaleMode, dpr: number): 1 | 2 {
  if (mode === "1") return 1;
  if (mode === "2") return 2;
  return dpr >= 1.5 ? 2 : 1;
}

/** Stream size in physical pixels for a stage of `cssW × cssH` CSS pixels. */
export function streamSize(cssW: number, cssH: number, dpr: number): { width: number; height: number } {
  return { width: Math.round(cssW * dpr), height: Math.round(cssH * dpr) };
}

/**
 * Converts a DOM wheel delta to what the protocol wants: host points for pixel deltas, lines
 * otherwise. `pointsPerCss` is host points per CSS pixel of the displayed video.
 */
export function wheelToScroll(
  dx: number,
  dy: number,
  deltaMode: number,
  pointsPerCss: number,
): { dx: number; dy: number; unit: "pixel" | "line" } {
  if (deltaMode === 0) return { dx: dx * pointsPerCss, dy: dy * pointsPerCss, unit: "pixel" };
  const k = deltaMode === 2 ? 20 : 1; // a "page" is about 20 lines
  return { dx: dx * k, dy: dy * k, unit: "line" };
}
