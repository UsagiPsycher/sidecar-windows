// Binary frame messages from the backend's local WebSocket (see src-tauri/src/media.rs).

export interface FrameMessage {
  keyframe: boolean;
  frameId: number;
  captureTsUs: number;
  data: Uint8Array;
}

export const FRAME_HEADER_LEN = 13;

export function parseFrame(buf: ArrayBuffer): FrameMessage | null {
  if (buf.byteLength < FRAME_HEADER_LEN) return null;
  const v = new DataView(buf);
  return {
    keyframe: (v.getUint8(0) & 1) === 1,
    frameId: v.getUint32(1),
    captureTsUs: Number(v.getBigUint64(5)),
    data: new Uint8Array(buf, FRAME_HEADER_LEN),
  };
}

/** True when `id` directly follows `prev` (frame ids wrap at 2^32). */
export function isNext(prev: number | null, id: number): boolean {
  return prev === null || ((prev + 1) >>> 0) === id;
}
