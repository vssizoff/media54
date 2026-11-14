/**
 * Renderer-side controller that turns a plain <video>/<audio> element into
 * a player for the local ffmpeg streaming server (see src/main/videoPlayer.ts).
 *
 * Key properties:
 *  - The stream is fetched over HTTP and appended to a MediaSource with
 *    `timestampOffset = session.startSeek`, so `element.currentTime` is
 *    always real media time — no manual seek-offset bookkeeping.
 *  - Multiple controllers (presenter preview, projector windows) requesting
 *    the same file+variant share ONE ffmpeg session in the main process;
 *    the server fans fragments out to every live subscriber.
 *  - Flow control: the read loop stops pulling bytes once the MSE buffer
 *    runs far ahead of the playhead, which propagates TCP backpressure to
 *    the server and parks the ffmpeg encoder. Pausing a player therefore
 *    costs ~no CPU.
 *  - Nothing spawns ffmpeg until a stream is actually attached: `create()`
 *    only probes metadata.
 *  - If the underlying session died (idle timeout while paused, server
 *    restart...), the next play()/seek() transparently re-attaches.
 */

export type PlayerVariant = 'video' | 'audio';

export type EnsureResult = {
  key: string;
  url: string;
  /** media position the generation's timeline starts at */
  startSeek: number;
  duration: number;
  mime: string;
  mode: 'copy' | 'transcode';
  hasAudio: boolean;
};

/** Keep at most this many seconds of media buffered ahead of the playhead. */
const MAX_AHEAD = 30;
/** Hard cap on bytes fetched but not yet appended (socket stalls). */
const QUEUE_CAP = 8 * 1024 * 1024;
/** How much of the played-out buffer to keep before removing it. */
const KEEP_BEHIND = 20;

const sleep = (ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms));

export default class PlayerController {
  protected element: HTMLVideoElement | HTMLAudioElement | undefined = undefined;

  readonly variant: PlayerVariant;

  public duration = 0;
  public isLoading = false;
  public isReady = false;
  public isPlaying = false;
  public isSeeking = false;
  public onEnded: (() => void) | null = null;

  private src = '';
  private meta: EnsureResult | null = null;
  private created = false;
  private destroyed = false;
  private teardownRequested = false;

  private mediaSource: MediaSource | null = null;
  private sourceBuffer: SourceBuffer | null = null;
  private objectUrl = '';
  private abortController: AbortController | null = null;
  private readTask: Promise<void> | null = null;

  /** raw bytes fetched but not yet handed to the SourceBuffer */
  private queue: Uint8Array[] = [];
  private queueBytes = 0;
  private appending = false;
  private streamEnded = false;
  /** coalescing target for seekTo(): the newest requested position */
  private pendingSeek: number | null = null;
  private seekChain: Promise<void> | null = null;
  /** the generation was torn down (not a clean EOF): re-attach on next play */
  private streamDead = false;

  private cleanupInterval: ReturnType<typeof setInterval> | null = null;
  private volume = 1;

  /** serializes lifecycle ops so commands can't interleave */
  private chain: Promise<unknown> = Promise.resolve();

  constructor(variant: PlayerVariant = 'video') {
    this.variant = variant;
  }

  private serialize<T>(fn: () => Promise<T>): Promise<T> {
    const result = this.chain.then(fn, fn);
    this.chain = result.catch(() => undefined);
    return result;
  }

  // ---------------------------------------------------------------------
  // lifecycle
  // ---------------------------------------------------------------------

  /**
   * Probe the file and register a server session. Cheap: ffprobe metadata
   * only, the ffmpeg process is spawned lazily on first stream attach
   * (open()/play()).
   */
  async create(src: string): Promise<void> {
    return this.serialize(async () => {
      if (this.created && this.src === src) return;
      await this.teardownStream();
      this.destroyed = false;
      this.src = src;
      this.meta = null;
      this.duration = 0;
      this.isReady = false;
      try {
        this.meta = await window.electron.ipcRenderer.invoke('player-ensure', {
          file: src,
          variant: this.variant,
          seek: 0
        }) as EnsureResult;
      } catch (e) {
        console.error('[player] ensure failed:', e);
        return;
      }
      this.duration = this.meta.duration;
      this.created = true;
      this.isLoading = !this.meta.url ? false : true;
      if (!this.meta.url) this.isReady = true; // no such track: inert player
    });
  }

  /** Bind the media element; called from the component (VideoPlayer.vue). */
  init(element: HTMLVideoElement | HTMLAudioElement | undefined): void {
    if (this.element !== element) {
      this.element = element;
      if (element) {
        element.volume = this.volume;
        element.addEventListener('timeupdate', this.onTimeUpdate);
        element.addEventListener('ended', this.onElementEnded);
        element.addEventListener('play', this.onElementPlay);
        element.addEventListener('pause', this.onElementPause);
      }
    }
  }

  /** Attach the stream at `seek` (open slide) and optionally start playing. */
  async open(seek: number, autoplay: boolean): Promise<void> {
    return this.serialize(async () => {
      if (!this.created || !this.meta?.url) return;
      this.pendingSeek = null; // superseded by the fresh attach
      await this.openStream(seek);
      if (autoplay) await this.element?.play().catch(() => undefined);
    });
  }

  /** Stop feeding this element but keep the session cheaply restartable. */
  async detach(): Promise<void> {
    return this.serialize(async () => {
      await this.teardownStream();
      this.isReady = false;
    });
  }

  async cleanup(): Promise<void> {
    return this.serialize(async () => {
      this.destroyed = true;
      await this.teardownStream();
      this.created = false;
      this.src = '';
      this.meta = null;
      this.duration = 0;
      if (this.cleanupInterval) {
        clearInterval(this.cleanupInterval);
        this.cleanupInterval = null;
      }
    });
  }

  async changeSource(newSrc: string): Promise<void> {
    return this.serialize(async () => {
      await this.cleanupInner();
      await this.createRaw(newSrc);
      if (this.meta?.url && this.element) await this.openStream(0);
    });
  }

  private async cleanupInner(): Promise<void> {
    this.destroyed = true;
    await this.teardownStream();
    this.created = false;
    if (this.cleanupInterval) {
      clearInterval(this.cleanupInterval);
      this.cleanupInterval = null;
    }
  }

  private async createRaw(src: string): Promise<void> {
    this.destroyed = false;
    this.src = src;
    this.meta = null;
    try {
      this.meta = await window.electron.ipcRenderer.invoke('player-ensure', {
        file: src,
        variant: this.variant,
        seek: 0
      }) as EnsureResult;
      this.duration = this.meta.duration;
      this.created = true;
    } catch (e) {
      console.error('[player] ensure failed:', e);
    }
  }

  // ---------------------------------------------------------------------
  // transport internals
  // ---------------------------------------------------------------------

  private onTimeUpdate = (): void => {
    if (this.isPlaying) this.checkReady();
  };

  private onElementEnded = (): void => {
    this.isPlaying = false;
    this.onEnded?.();
  };

  private onElementPlay = (): void => {
    this.isPlaying = true;
  };

  private onElementPause = (): void => {
    this.isPlaying = false;
  };

  /**
   * Re-point the pipeline at the shared session generation covering `seek`
   * and start the fetch/append loop. Must be called inside a serialized op.
   */
  private async openStream(seek: number): Promise<void> {
    await this.teardownStream();
    if (!this.element || !this.src || this.destroyed) return;
    try {
      let meta = await this.ensureAt(seek);
      if (!meta?.url) {
        this.isLoading = false;
        return;
      }
      if (!MediaSource.isTypeSupported(meta.mime)) {
        // the codec string this platform's Chromium can't decode:
        // re-ensure with a forced-transcode generation
        meta = await this.ensureAt(seek, true);
        if (!meta?.url || !MediaSource.isTypeSupported(meta.mime)) {
          console.error('[player] no supported MIME for', this.meta?.mime);
          this.isLoading = false;
          return;
        }
      }
      this.meta = meta;
      this.duration = meta.duration;
      this.streamDead = false;

      const ms = new MediaSource();
      this.mediaSource = ms;
      this.objectUrl = URL.createObjectURL(ms);
      this.element.src = this.objectUrl;

      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('sourceopen timeout')), 10_000);
        ms.addEventListener('sourceopen', () => {
          clearTimeout(timer);
          resolve();
        }, { once: true });
      });
      if (this.destroyed) return;

      const sb = ms.addSourceBuffer(meta.mime);
      this.sourceBuffer = sb;
      sb.mode = 'segments';
      try {
        // fragments carry pts relative to generation start; mapping them
        // onto absolute media time makes element.currentTime trustworthy
        sb.timestampOffset = meta.startSeek;
      } catch (e) {
        console.warn('[player] timestampOffset failed:', e);
      }

      sb.addEventListener('updateend', this.onUpdateEnd);
      sb.addEventListener('error', this.onSbError);

      if (!this.cleanupInterval) {
        this.cleanupInterval = setInterval(() => this.trimBuffer(), 5000);
      }

      this.isLoading = true;
      this.isReady = false;
      this.readTask = this.readLoop(meta.url);
      // jump to exact requested position once data covers it
      this.waitForPosition(seek);
    } catch (e) {
      console.error('[player] openStream failed:', e);
      this.isLoading = false;
    }
  }

  private async ensureAt(seek: number, forceTranscode = false): Promise<EnsureResult | null> {
    try {
      return await window.electron.ipcRenderer.invoke('player-ensure', {
        file: this.src,
        variant: this.variant,
        seek,
        forceTranscode
      }) as EnsureResult;
    } catch (e) {
      console.error('[player] ensure failed:', e);
      return null;
    }
  }

  private waitForPosition(seek: number): void {
    const el = this.element;
    if (!el) return;
    let tries = 0;
    const tick = () => {
      if (this.destroyed || this.element !== el) return;
      const buf = this.sourceBuffer?.buffered;
      if (buf && buf.length > 0) {
        // remuxed generations can start a frame later than startSeek
        // (edit lists / composition offsets), so clamp the jump target
        // into the buffered range — seeking into the leading hole would
        // leave the element stalled forever with readyState=1
        const target = Math.max(seek, buf.start(0));
        if (buf.end(buf.length - 1) > target && buf.end(buf.length - 1) >= seek + 0.05) {
          try {
            el.currentTime = target;
          } catch {
            /* not seekable yet */
          }
          return;
        }
      }
      if (tries++ < 300) setTimeout(tick, 100);
    };
    tick();
  }

  private checkReady(): void {
    if (this.isReady) return;
    const buf = this.sourceBuffer?.buffered;
    if (!buf || buf.length === 0) return;
    const total = buf.end(buf.length - 1) - buf.start(0);
    if (total > 0.5) {
      this.isReady = true;
      this.isLoading = false;
    }
  }

  private onUpdateEnd = (): void => {
    this.appending = false;
    this.checkReady();
    if (this.queue.length) {
      this.pumpQueue();
    } else if (this.streamEnded) {
      this.finalize();
    }
  };

  private onSbError = (): void => {
    console.error('[player] SourceBuffer error');
    this.appending = false;
    this.streamDead = true;
  };

  private async readLoop(url: string): Promise<void> {
    this.abortController = new AbortController();
    const controller = this.abortController;
    let cleanEof = false;
    try {
      const res = await fetch(url, { signal: controller.signal });
      if (!res.ok || !res.body) throw new Error(`stream HTTP ${res.status}`);
      const reader = res.body.getReader();
      for (;;) {
        if (this.destroyed) return;
        await this.waitForRoom(controller);
        const { done, value } = await reader.read();
        if (done) {
          cleanEof = true;
          break;
        }
        if (value) {
          this.queue.push(value);
          this.queueBytes += value.length;
          // kick off appends: the first chunk has no preceding updateend
          // to trigger it, and long-running sessions never reach EOF —
          // without this pump the queue would just fill and stall here
          this.pumpQueue();
        }
      }
    } catch (e) {
      if ((e as Error).name !== 'AbortError') {
        console.warn('[player] stream ended unexpectedly:', e);
      }
    }
    if (controller.signal.aborted || this.destroyed) {
      // deliberate teardown: no finalization, no dead flag
      return;
    }
    if (this.abortController !== controller) return; // superseded by a newer stream
    this.streamEnded = cleanEof;
    if (!cleanEof) this.streamDead = true;
    this.pumpQueue();
    if (this.queue.length === 0) this.finalize();
  }

  /**
   * Hold off fetching while the MSE buffer is far ahead of the playhead or
   * while appends are backlogged — this is what keeps memory/CPU bounded:
   * paused player -> buffer fills to MAX_AHEAD -> reads stop -> TCP stalls
   * -> the server pauses the ffmpeg stdout -> the encoder idles.
   */
  private async waitForRoom(controller: AbortController): Promise<void> {
    while (!this.destroyed && !controller.signal.aborted) {
      if (this.queueBytes < QUEUE_CAP && !this.appending) {
        const ahead = this.bufferedAhead();
        if (ahead === null || ahead <= MAX_AHEAD) return;
      }
      await sleep(60);
    }
  }

  private bufferedAhead(): number | null {
    const buf = this.sourceBuffer?.buffered;
    const el = this.element;
    if (!buf || buf.length === 0 || !el) return null;
    return buf.end(buf.length - 1) - el.currentTime;
  }

  private pumpQueue(): void {
    const sb = this.sourceBuffer;
    if (!sb || this.appending || sb.updating) return;
    if (this.teardownRequested || this.streamDead) return; // dropped generation: next play() re-attaches
    const chunk = this.queue.shift();
    if (!chunk) return;
    this.queueBytes -= chunk.length;
    try {
      this.appending = true;
      // chunk is always backed by a plain ArrayBuffer (fetch ReadableStream
      // values), TS just types it as ArrayBufferLike
      sb.appendBuffer(chunk as BufferSource);
    } catch (e) {
      this.appending = false;
      console.error('[player] appendBuffer failed:', (e as Error)?.name ?? e, (e as Error)?.message ?? '');
      this.streamDead = true;
    }
  }

  private finalize(): void {
    const ms = this.mediaSource;
    if (!ms || ms.readyState !== 'open') return;
    try {
      const el = this.element;
      if (el?.buffered.length) {
        ms.duration = Math.max(this.duration || 0, el.buffered.end(el.buffered.length - 1));
      }
      ms.endOfStream();
    } catch {
      /* already closing/closed */
    }
    this.isLoading = false;
    this.isReady = true;
  }

  private trimBuffer(): void {
    const sb = this.sourceBuffer;
    const el = this.element;
    if (!sb || !el || sb.updating || this.appending) return;
    try {
      if (sb.buffered.length > 0 && el.currentTime - sb.buffered.start(0) > KEEP_BEHIND) {
        sb.remove(sb.buffered.start(0), el.currentTime - KEEP_BEHIND);
      }
    } catch {
      /* ignore */
    }
  }

  private async teardownStream(): Promise<void> {
    this.teardownRequested = true;
    if (this.abortController) {
      this.abortController.abort();
      this.abortController = null;
    }
    if (this.readTask) {
      try {
        await Promise.race([this.readTask, sleep(300)]);
      } catch {
        /* ignore */
      }
      this.readTask = null;
    }
    this.queue = [];
    this.queueBytes = 0;
    this.appending = false;
    this.streamEnded = false;
    this.isReady = false;
    this.teardownRequested = false;
    const ms = this.mediaSource;
    this.mediaSource = null;
    this.sourceBuffer = null;
    if (this.objectUrl) {
      URL.revokeObjectURL(this.objectUrl);
      this.objectUrl = '';
    }
    if (ms && ms.readyState === 'open') {
      try {
        ms.endOfStream();
      } catch {
        /* ignore */
      }
    }
    if (this.element?.src) {
      try {
        this.element.removeAttribute('src');
        this.element.load();
      } catch {
        /* ignore */
      }
    }
  }

  // ---------------------------------------------------------------------
  // playback API used by components
  // ---------------------------------------------------------------------

  get currentTime(): number {
    return this.element?.currentTime ?? 0;
  }

  async play(): Promise<void> {
    if (!this.element || !this.meta?.url) return;
    if (this.element.ended) {
      await this.seekTo(0);
      return;
    }
    if (!this.readTask || this.streamDead) {
      // session was reaped while paused/stalled — re-attach at playhead
      await this.serialize(() => this.openStream(this.element?.currentTime ?? 0));
    }
    await this.element.play().catch(() => undefined);
    this.isPlaying = true;
  }

  pause(): void {
    this.element?.pause();
    this.isPlaying = false;
  }

  toggle(): void {
    if (this.element?.paused) void this.play();
    else this.pause();
  }

  /** Seek to a media time; transparently restarts the stream at that point. */
  async seekTo(seek: number): Promise<void> {
    // coalesce rapid seeks (a slider drag fires one per mousemove): only the
    // newest target matters, intermediate ones must not pile up full stream
    // restarts in the op queue — that stalls the returned playhead clock
    this.pendingSeek = seek;
    if (this.seekChain) return this.seekChain;
    this.seekChain = this.runSeeks().finally(() => {
      this.seekChain = null;
    });
    return this.seekChain;
  }

  private async runSeeks(): Promise<void> {
    try {
      while (!this.destroyed && this.pendingSeek !== null) {
        const seek = this.pendingSeek;
        this.pendingSeek = null;
        if (!this.element || !this.meta?.url || !this.created) return;
        const wasPlaying = !this.element.paused;
        this.isSeeking = true;
        if (this.readTask && !this.streamDead && this.seekableInBuffer(seek)) {
          // target already streamed: a native seek is instant and free
          try {
            this.element.currentTime = seek;
          } catch {
            /* not seekable yet */
          }
        } else {
          await this.serialize(() => this.openStream(seek));
          if (wasPlaying && !this.destroyed && this.element) {
            await this.element.play().catch(() => undefined);
          }
        }
      }
    } finally {
      this.isSeeking = false;
    }
  }

  /** true when the position sits inside one buffered range with headroom */
  private seekableInBuffer(t: number): boolean {
    const buf = this.sourceBuffer?.buffered;
    if (!buf) return false;
    for (let i = 0; i < buf.length; i++) {
      // +0.02 skips the generation's leading hole (see waitForPosition),
      // +0.5 keeps a cushion before the buffer edge to avoid instant stalls
      if (t >= buf.start(i) + 0.02 && t + 0.5 <= buf.end(i)) return true;
    }
    return false;
  }

  setVolume(v: number): void {
    this.volume = v;
    if (this.element) this.element.volume = v;
  }

  getVolume(): number {
    return this.volume;
  }

  setMuted(m: boolean): void {
    if (this.element) this.element.muted = m;
  }

  /** true while a healthy generation is feeding this element */
  get streaming(): boolean {
    return this.readTask !== null && !this.streamDead;
  }
}
