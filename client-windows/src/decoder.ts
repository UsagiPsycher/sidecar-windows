// WebCodecs H.264 decoding straight onto a canvas.
//
// Frames are drawn as soon as the decoder outputs them: no jitter buffer, lowest latency.
// Whenever the reference chain may be broken (gap in frame ids, decoder error, queue too deep)
// the decoder drops everything until the next keyframe and asks the host for one.

import { codecFromAnnexB } from "./h264.ts";
import { isNext, type FrameMessage } from "./frames.ts";

/** Above this many pending chunks the decoder is falling behind: resync on a keyframe. */
const MAX_QUEUE = 6;

export interface DecodeStats {
  decoded: number;
  dropped: number;
  /** Mean time from submit to output over the last second, ms. */
  decodeMs: number;
  fps: number;
}

export class StreamDecoder {
  private decoder: VideoDecoder | null = null;
  private codec: string | null = null;
  private lastId: number | null = null;
  private waitingKey = true;
  private submitted = new Map<number, number>();
  private ctx: CanvasRenderingContext2D;
  private window = { frames: 0, decodeMs: 0, start: performance.now() };
  stats: DecodeStats = { decoded: 0, dropped: 0, decodeMs: 0, fps: 0 };
  /** Size of the last frame drawn. */
  videoWidth = 0;
  videoHeight = 0;

  constructor(
    private canvas: HTMLCanvasElement,
    private requestKeyframe: () => void,
    private onResize: (w: number, h: number) => void,
  ) {
    const ctx = canvas.getContext("2d", { alpha: false, desynchronized: true });
    if (!ctx) throw new Error("2D canvas unavailable");
    this.ctx = ctx;
  }

  static supported(): boolean {
    return typeof VideoDecoder !== "undefined";
  }

  private resync() {
    this.waitingKey = true;
    this.stats.dropped++;
    this.requestKeyframe();
  }

  private configure(codec: string) {
    this.decoder?.close();
    this.submitted.clear();
    this.decoder = new VideoDecoder({
      output: (frame) => this.draw(frame),
      error: () => {
        // The decoder is closed after an error: build a new one on the next keyframe.
        this.decoder = null;
        this.codec = null;
        this.resync();
      },
    });
    // No `description`: the stream is Annex B with SPS/PPS in band.
    this.decoder.configure({ codec, optimizeForLatency: true, hardwareAcceleration: "prefer-hardware" });
    this.codec = codec;
  }

  push(f: FrameMessage) {
    if (!isNext(this.lastId, f.frameId) && !f.keyframe) {
      this.lastId = f.frameId;
      this.resync();
      return;
    }
    this.lastId = f.frameId;
    if (this.waitingKey && !f.keyframe) return;

    if (f.keyframe) {
      const codec = codecFromAnnexB(f.data);
      if (codec && (codec !== this.codec || !this.decoder || this.decoder.state !== "configured")) {
        this.configure(codec);
      }
    }
    const dec = this.decoder;
    if (!dec || dec.state !== "configured") {
      this.resync();
      return;
    }
    if (dec.decodeQueueSize > MAX_QUEUE && !f.keyframe) {
      this.resync();
      return;
    }
    this.waitingKey = false;
    // `timestamp` only identifies the chunk; frame ids are unique within the session.
    const ts = f.frameId;
    this.submitted.set(ts, performance.now());
    dec.decode(new EncodedVideoChunk({ type: f.keyframe ? "key" : "delta", timestamp: ts, data: f.data }));
  }

  private draw(frame: VideoFrame) {
    const w = frame.displayWidth;
    const h = frame.displayHeight;
    if (this.canvas.width !== w || this.canvas.height !== h) {
      this.canvas.width = w;
      this.canvas.height = h;
      this.videoWidth = w;
      this.videoHeight = h;
      this.onResize(w, h);
    }
    this.ctx.drawImage(frame, 0, 0);
    const t0 = this.submitted.get(frame.timestamp);
    this.submitted.delete(frame.timestamp);
    frame.close();

    this.stats.decoded++;
    const now = performance.now();
    this.window.frames++;
    if (t0 !== undefined) this.window.decodeMs += now - t0;
    const span = now - this.window.start;
    if (span >= 1000) {
      this.stats.fps = (this.window.frames * 1000) / span;
      this.stats.decodeMs = this.window.frames ? this.window.decodeMs / this.window.frames : 0;
      this.window = { frames: 0, decodeMs: 0, start: now };
    }
  }

  reset() {
    this.decoder?.close();
    this.decoder = null;
    this.codec = null;
    this.lastId = null;
    this.waitingKey = true;
    this.submitted.clear();
  }
}
