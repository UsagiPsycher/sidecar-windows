// Helpers for H.264 Annex B access units, as sent by the host.

/** Offsets of the first byte of each NAL unit (just after its start code). */
export function nalOffsets(data: Uint8Array): number[] {
  const out: number[] = [];
  for (let i = 0; i + 2 < data.length; i++) {
    if (data[i] === 0 && data[i + 1] === 0) {
      if (data[i + 2] === 1) {
        out.push(i + 3);
        i += 2;
      } else if (data[i + 2] === 0 && i + 3 < data.length && data[i + 3] === 1) {
        out.push(i + 4);
        i += 3;
      }
    }
  }
  return out;
}

const hex2 = (n: number) => n.toString(16).padStart(2, "0").toUpperCase();

/**
 * WebCodecs codec string (`avc1.PPCCLL`) from the SPS of a keyframe, or null if the access
 * unit has no SPS. Profile, constraint flags and level are the three bytes after the NAL header.
 */
export function codecFromAnnexB(data: Uint8Array): string | null {
  for (const off of nalOffsets(data)) {
    if ((data[off] & 0x1f) === 7 && off + 3 < data.length) {
      return `avc1.${hex2(data[off + 1])}${hex2(data[off + 2])}${hex2(data[off + 3])}`;
    }
  }
  return null;
}
