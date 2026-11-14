/**
 * Minimal incremental parser for fragmented MP4 produced by ffmpeg with
 * `-movflags frag_keyframe+empty_moov+default_base_moof`.
 *
 * The byte stream looks like: [ftyp] [moov] ([moof] [mdat]){...}
 *
 * The parser separates the stream into one init segment (everything before
 * the first `moof`) and complete fragments (each `moof` + its following
 * `mdat`). Fragments are only emitted once fully received, so subscribers
 * joining a live session mid-stream always start at a fragment boundary.
 *
 * It also extracts track timescales (from `moov`) and fragment timestamps
 * (from `traf/tfdt`) so a session can report its playback position in seconds.
 */

export type SplitEvent =
  | { type: 'init'; data: Buffer }
  | { type: 'fragment'; data: Buffer; pts: number }

interface Box {
  type: string;
  /** offset in `buf` where the box starts */
  start: number;
  /** total length of the box header + payload */
  size: number;
}

function readUint32(buf: Buffer, off: number): number {
  return off + 4 <= buf.length ? buf.readUInt32BE(off) : 0;
}

/** Iterate direct child boxes inside a container box payload. */
function* children(buf: Buffer, parent: Box): Generator<Box> {
  let off = parent.start + (parent.size === 0 ? parent.size : 8);
  // Boxes with size 0 extend to EOF; they are never containers we care about,
  // but guard anyway.
  const end = parent.size === 0 ? buf.length : parent.start + parent.size;
  while (off + 8 <= end) {
    let size = readUint32(buf, off);
    const type = buf.toString('latin1', off + 4, off + 8);
    let header = 8;
    if (size === 1) {
      if (off + 16 > end) return;
      const big = buf.readBigUInt64BE(off + 8);
      size = Number(big);
      header = 16;
    } else if (size === 0) {
      size = end - off;
    }
    if (size < header) return; // corrupt, stop iterating
    yield { type, start: off, size };
    off += size;
  }
}

/**
 * Split a fragmented-MP4 byte stream into an init segment and complete
 * fragments, tracking media timestamps in seconds.
 */
export class Fmp4Splitter {
  private pending: Buffer = Buffer.alloc(0);
  private initBoxes: Buffer[] = [];
  private initDone = false;
  private fragBoxes: Buffer[] = [];
  private fragPts: number | null = null;
  /** track id -> timescale */
  private timescales = new Map<number, number>();
  /** track ids that carry video */
  private videoTracks = new Set<number>();
  /** track ids that carry audio */
  private audioTracks = new Set<number>();

  /** Parse track timescales and handler types out of the init `moov`. */
  private parseMoov(buf: Buffer, moov: Box) {
    for (const trak of children(buf, moov)) {
      if (trak.type !== 'trak') continue;
      let trackId: number | undefined;
      let timescale: number | undefined;
      let handler: string | undefined;
      for (const inner of children(buf, trak)) {
        if (inner.type === 'tkhd') {
          const version = buf[inner.start + 8];
          trackId = readUint32(buf, inner.start + 8 + (version === 1 ? 20 : 12));
        } else if (inner.type === 'mdia') {
          for (const m of children(buf, inner)) {
            if (m.type === 'mdhd') {
              const version = buf[m.start + 8];
              timescale = readUint32(buf, m.start + 8 + (version === 1 ? 20 : 12));
            } else if (m.type === 'hdlr') {
              handler = buf.toString('latin1', m.start + 16, m.start + 20);
            }
          }
        }
      }
      if (trackId !== undefined && timescale !== undefined) {
        this.timescales.set(trackId, timescale);
        if (handler === 'vide') this.videoTracks.add(trackId);
        else if (handler === 'soun') this.audioTracks.add(trackId);
      }
    }
  }

  /** Parse base_media_decode_time of the preferred track from a `moof`. */
  private parseMoofPts(buf: Buffer, moof: Box): number | null {
    let fallback: number | null = null;
    for (const traf of children(buf, moof)) {
      if (traf.type !== 'traf') continue;
      let trackId: number | undefined;
      let base: number | undefined;
      for (const box of children(buf, traf)) {
        if (box.type === 'tfhd') {
          trackId = readUint32(buf, box.start + 12);
        } else if (box.type === 'tfdt') {
          const version = buf[box.start + 8];
          base =
            version === 1
              ? Number(buf.readBigUInt64BE(box.start + 12))
              : readUint32(buf, box.start + 12);
        }
      }
      if (trackId === undefined || base === undefined) continue;
      if (!this.timescales.has(trackId)) continue;
      const seconds = base / (this.timescales.get(trackId) as number);
      if (this.videoTracks.has(trackId)) return seconds;
      if (this.audioTracks.has(trackId)) fallback ??= seconds;
    }
    return fallback;
  }

  push(chunk: Buffer): SplitEvent[] {
    this.pending = this.pending.length ? Buffer.concat([this.pending, chunk]) : chunk;
    const events: SplitEvent[] = [];
    for (;;) {
      if (this.pending.length < 8) break;
      let size = this.pending.readUInt32BE(0);
      const type = this.pending.toString('latin1', 4, 8);
      let header = 8;
      if (size === 1) {
        if (this.pending.length < 16) break;
        size = Number(this.pending.readBigUInt64BE(8));
        header = 16;
      } else if (size === 0) {
        size = this.pending.length;
      }
      if (size < header || this.pending.length < size) break; // wait for more bytes
      const box: Box = { type, start: 0, size };
      const data = this.pending.subarray(0, size);
      this.pending = this.pending.subarray(size);

      if (!this.initDone) {
        if (type === 'moov') this.parseMoov(data, box);
        if (type === 'moof') {
          // end of init segment, start of first fragment
          this.initDone = true;
          events.push({ type: 'init', data: Buffer.concat(this.initBoxes) });
          this.initBoxes = [];
          this.fragBoxes = [data];
          this.fragPts = this.parseMoofPts(data, box);
        } else {
          this.initBoxes.push(data);
        }
        continue;
      }

      if (type === 'moof') {
        if (this.fragBoxes.length) {
          events.push({ type: 'fragment', data: Buffer.concat(this.fragBoxes), pts: this.fragPts ?? 0 });
        }
        this.fragBoxes = [data];
        this.fragPts = this.parseMoofPts(data, box);
      } else if (type === 'mdat' || type === 'free' || type === 'skip' || type === 'sidx') {
        this.fragBoxes.push(data);
      } else {
        // unknown trailing box at top level: attach to current fragment
        this.fragBoxes.push(data);
      }
    }
    return events;
  }

  /** Emit any buffered final fragment (at end of stream). */
  flush(): SplitEvent[] {
    const events: SplitEvent[] = [];
    // treat leftover pending bytes as belonging to the last fragment
    if (this.pending.length && this.fragBoxes.length) {
      this.fragBoxes.push(this.pending);
      this.pending = Buffer.alloc(0);
    }
    if (this.fragBoxes.length) {
      events.push({ type: 'fragment', data: Buffer.concat(this.fragBoxes), pts: this.fragPts ?? 0 });
      this.fragBoxes = [];
    }
    return events;
  }

  get initialized(): boolean {
    return this.initDone;
  }
}
