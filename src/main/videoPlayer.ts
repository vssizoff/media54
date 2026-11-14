/**
 * Local streaming server replacing plain <video> file playback for large /
 * exotic media files. Design:
 *
 *  - One ffmpeg generation per (file, variant, start position). Several HTTP
 *    subscribers attach to the same generation (main-window slide preview,
 *    projector window slides), so one transcode feeds all windows instead of
 *    one process per player like the earlier attempt did.
 *  - Remux-first: if ffprobe says the codec is natively decodable by
 *    Chromium (h264/vp8/vp9/av1), the pipeline is `-c copy` — near-zero CPU
 *    and instant start. Only genuinely unsupported codecs (HEVC, ProRes,
 *    MPEG-2, VC-1, ...) are transcoded to H.264 with the detected encoder
 *    (NVENC/QSV/AMF, CPU libx264 fallback).
 *  - Fragments are split on box boundaries (see mp4.ts); joiners always get
 *    the cached init segment plus complete fragments, never mid-fragment
 *    bytes, so each consumer sees a valid fMP4 stream.
 *  - End-to-end backpressure: per-subscriber queues; ffmpeg stdout is paused
 *    while any queue is high and resumed once all drain. A paused or
 *    starved player therefore freezes the encoder instead of eating RAM.
 *  - Seek semantics: copy-mode inputs can only start at a keyframe, so the
 *    keyframe position is probed and both the video and mirrored audio
 *    generation start from the same instant (otherwise A/V drifts by a GOP).
 */
import { ipcMain } from 'electron';
import * as http from 'node:http';
import { spawn } from 'node:child_process';
import { EventEmitter } from 'node:events';
import type { ChildProcessWithoutNullStreams } from 'node:child_process';
import type { AddressInfo } from 'node:net';
import { pathToFileURL } from 'node:url';
import {
  FFMPEG_PATH,
  mediaInfo,
  selectMode,
  sessionArgs,
  detectEncoder,
  probeKeyframe,
  requestPreview,
  toFilePath,
  type MediaInfo,
  type Variant
} from './ffmpeg';
import { Fmp4Splitter } from './mp4';

let server: http.Server | null = null;
let serverPort = 0;
/** Resolves once the listen() callback set serverPort; guards ensure(). */
let serverReady: Promise<void> | null = null;

// A subscriber queue larger than this pauses the ffmpeg stdout...
const HIGH_WATER = 16 * 1024 * 1024;
// ...and resumes it once every queue drains below this.
const LOW_WATER = 4 * 1024 * 1024;
// A generation is reused when the requested seek is this close to its
// current playback position (windows joining the same slide).
const SEEK_TOLERANCE = 1.0;
// Destroy a subscriber whose socket stopped draining for this long.
const STALL_TIMEOUT = 30_000;
// Tear a session down when it has no subscribers for this long.
const EMPTY_TIMEOUT = 8_000;

type SessionStatus = 'ready' | 'running' | 'ended' | 'error';

export interface EnsureParams {
  file: string;
  variant: Variant;
  seek: number;
  /** renderer-side codec check failed; force transcode mode */
  forceTranscode?: boolean;
}

export interface EnsureResult {
  key: string;
  url: string;
  /** actual media position the generation encodes from */
  startSeek: number;
  duration: number;
  mime: string;
  mode: 'copy' | 'transcode';
  hasAudio: boolean;
}

class Subscriber {
  queue: Buffer[] = [];
  bytes = 0;
  lastDrain = Date.now();
  ended = false;

  constructor(readonly res: http.ServerResponse) {
    res.on('drain', () => {
      this.lastDrain = Date.now();
      this.pump();
    });
    res.on('error', () => {});
  }

  push(chunk: Buffer) {
    this.queue.push(chunk);
    this.bytes += chunk.length;
    this.pump();
  }

  markEnd() {
    this.ended = true;
    this.pump();
  }

  private pump() {
    while (this.queue.length) {
      if (this.res.writableEnded || !this.res.headersSent) return;
      const chunk = this.queue.shift()!;
      this.bytes -= chunk.length;
      this.lastDrain = Date.now();
      // write() returning false only means the socket's internal buffer is
      // above its high-water mark — the chunk itself IS accepted. Resend it
      // on 'drain' would duplicate data (see the 2018 attempt's corruption).
      if (!this.res.write(chunk)) return;
    }
    if (this.ended && !this.res.writableEnded) this.res.end();
  }
}

class Session extends EventEmitter {
  proc: ChildProcessWithoutNullStreams | null = null;
  subscribers = new Set<Subscriber>();
  initSegment: Buffer | null = null;
  status: SessionStatus = 'ready';
  /** absolute media position of the last fragment handed out */
  position: number;
  private splitter = new Fmp4Splitter();
  private paused = false;
  private emptyTimer: NodeJS.Timeout | null = null;
  private stallTimer: NodeJS.Timeout | null = null;

  constructor(
    readonly key: string,
    readonly filePath: string,
    readonly variant: Variant,
    readonly mode: 'copy' | 'transcode',
    readonly startSeek: number,
    /** the seek this generation was requested at (same command source) */
    readonly requestedSeek: number,
    readonly info: MediaInfo
  ) {
    super();
    this.position = startSeek;
  }

  get url(): string {
    return `http://127.0.0.1:${serverPort}/stream/${encodeURIComponent(this.key)}`;
  }

  attach(res: http.ServerResponse): Subscriber {
    const sub = new Subscriber(res);
    this.subscribers.add(sub);
    this.clearEmptyTimer();
    if (this.initSegment) sub.push(this.initSegment);
    if (!this.proc && this.status !== 'ended' && this.status !== 'error') {
      void this.start();
    }
    if (this.status === 'ended' || this.status === 'error') sub.markEnd();
    return sub;
  }

  detach(sub: Subscriber) {
    if (!this.subscribers.delete(sub)) return;
    this.updateFlow();
    if (this.subscribers.size === 0 && this.status === 'running') this.armEmptyTimer();
  }

  /** true between the start() decision and the spawn, across awaits */
  private starting = false;

  private async start() {
    if (this.status === 'ended' || this.status === 'error') return;
    // guard the await below: a second attach must not spawn a second
    // generation feeding the same subscribers
    if (this.starting || this.proc) return;
    this.starting = true;
    this.status = 'running';
    const encoder = await detectEncoder();
    this.starting = false;
    // status may have changed while awaiting (disposed / failed); TS has
    // narrowed it to 'running', so widen explicitly.
    if ((this.status as SessionStatus) === 'error' || this.proc) return;
    const args = sessionArgs(this.filePath, this.variant, this.mode, this.startSeek, encoder);
    const proc = spawn(FFMPEG_PATH, args, { windowsHide: true });
    this.proc = proc;
    this.armStallTimer();

    proc.stdout.on('data', (chunk: Buffer) => {
      for (const ev of this.splitter.push(chunk)) {
        if (ev.type === 'init') {
          this.initSegment = ev.data;
          for (const sub of this.subscribers) sub.push(ev.data);
        } else {
          this.position = this.startSeek + ev.pts;
          for (const sub of this.subscribers) sub.push(ev.data);
        }
      }
      this.updateFlow();
    });

    let stderr = '';
    proc.stderr.on('data', (d: Buffer) => {
      stderr += d.toString();
      if (stderr.length > 8000) stderr = stderr.slice(-4000);
    });

    proc.on('error', err => {
      console.error(`[${this.key}] ffmpeg spawn error:`, err.message);
      this.fail();
    });

    proc.on('exit', code => {
      if (this.status === 'error') return;
      this.proc = null;
      this.clearTimers();
      if (code !== 0 && !this.initSegment) {
        console.error(`[${this.key}] ffmpeg exited ${code}: ${stderr.trim()}`);
        this.status = 'error';
        for (const sub of this.subscribers) sub.markEnd();
        return;
      }
      this.status = 'ended';
      for (const ev of this.splitter.flush()) {
        if (ev.type === 'fragment') {
          this.position = this.startSeek + ev.pts;
          for (const sub of this.subscribers) sub.push(ev.data);
        }
      }
      for (const sub of this.subscribers) sub.markEnd();
    });
  }

  private fail() {
    this.status = 'error';
    this.clearTimers();
    if (this.proc) {
      const proc = this.proc;
      this.proc = null;
      proc.removeAllListeners('exit');
      proc.on('exit', () => {});
      proc.stdout.destroy();
      proc.kill('SIGKILL');
    }
    for (const sub of this.subscribers) sub.markEnd();
  }

  /** Hard teardown: kill process, drop sockets without flushing. */
  stop(reason: string) {
    void reason;
    this.clearTimers();
    if (this.proc) {
      const proc = this.proc;
      this.proc = null;
      proc.removeAllListeners('exit');
      proc.on('exit', () => {});
      proc.stdout.destroy();
      proc.stderr.destroy();
      try {
        proc.stdin.end();
      } catch {}
      proc.kill('SIGKILL');
    }
    this.status = 'error';
    for (const sub of this.subscribers) {
      try {
        sub.res.destroy();
      } catch {}
    }
    this.subscribers.clear();
  }

  private updateFlow() {
    if (!this.proc) return;
    let anyHigh = false;
    let anyAboveLow = false;
    for (const sub of this.subscribers) {
      if (sub.bytes > HIGH_WATER) anyHigh = true;
      if (sub.bytes > LOW_WATER) anyAboveLow = true;
    }
    const shouldPause = this.subscribers.size === 0 || anyHigh || anyAboveLow;
    if (shouldPause && !this.paused) {
      this.paused = true;
      this.proc.stdout.pause();
    } else if (!shouldPause && this.paused) {
      this.paused = false;
      this.proc.stdout.resume();
    }
  }

  private armEmptyTimer() {
    if (this.emptyTimer) return;
    this.emptyTimer = setTimeout(() => {
      sessions.delete(this.key);
      this.stop('empty');
    }, EMPTY_TIMEOUT);
  }

  private clearEmptyTimer() {
    if (this.emptyTimer) {
      clearTimeout(this.emptyTimer);
      this.emptyTimer = null;
    }
  }

  private armStallTimer() {
    if (this.stallTimer) return;
    this.stallTimer = setInterval(() => {
      const now = Date.now();
      for (const sub of [...this.subscribers]) {
        if (sub.bytes > HIGH_WATER && now - sub.lastDrain > STALL_TIMEOUT) {
          this.subscribers.delete(sub);
          try {
            sub.res.destroy();
          } catch {}
        }
      }
      if (this.subscribers.size === 0) {
        sessions.delete(this.key);
        this.stop('stalled');
      }
    }, 5_000);
  }

  private clearTimers() {
    this.clearEmptyTimer();
    if (this.stallTimer) {
      clearInterval(this.stallTimer);
      this.stallTimer = null;
    }
  }
}

const sessions = new Map<string, Session>();

function sessionKey(filePath: string, variant: Variant, forceTranscode: boolean): string {
  return `${filePath}\u0000${variant}\u0000${forceTranscode ? 1 : 0}`;
}

/**
 * Media position an ffmpeg `-ss` of `seek` will actually decode from for
 * this file's video track: exact for transcoded video (ffmpeg decodes and
 * discards up to the target), keyframe-aligned for copy mode. The audio
 * generation must mirror this: if the video track would be stream-copied,
 * both generations start from the same probed keyframe, otherwise A/V
 * desyncs by up to one GOP.
 */
async function effectiveSeek(filePath: string, info: MediaInfo, seek: number, videoCopied: boolean): Promise<number> {
  if (!videoCopied || !info.videoCodec) return seek;
  return await probeKeyframe(filePath, seek);
}

async function ensureSession(params: EnsureParams): Promise<EnsureResult> {
  const filePath = toFilePath(params.file);
  const variant: Variant = params.variant === 'audio' ? 'audio' : 'video';
  const forceTranscode = !!params.forceTranscode && variant === 'video';
  const key = sessionKey(filePath, variant, forceTranscode);
  const info = await mediaInfo(filePath);

  const decision = selectMode(info, variant, forceTranscode);
  if (!decision) {
    // requested track doesn't exist (e.g. 'audio' on a silent video)
    return { key, url: '', startSeek: 0, duration: info.duration, mime: '', mode: 'copy', hasAudio: false };
  }

  const existing = sessions.get(key);
  if (existing && (existing.status === 'running' || existing.status === 'ready') &&
      (Math.abs(params.seek - existing.requestedSeek) <= 0.5 ||
       Math.abs(params.seek - existing.position) <= SEEK_TOLERANCE)) {
    return {
      key,
      url: existing.url,
      startSeek: existing.startSeek,
      duration: info.duration,
      mime: decision.mime,
      mode: decision.mode,
      hasAudio: info.hasAudio
    };
  }
  existing?.stop('replaced');

  const seek = Math.max(0, Math.min(params.seek, Math.max(0, info.duration)));
  // whether the video track of this file will be stream-copied in playback:
  // if so, both video and mirrored audio generations must start at a
  // probed keyframe position to stay in sync
  const videoMode = variant === 'video'
    ? decision.mode
    : selectMode(info, 'video', false)?.mode;
  const startSeek = await effectiveSeek(filePath, info, seek, videoMode === 'copy');
  const session = new Session(key, filePath, variant, decision.mode, startSeek, seek, info);
  sessions.set(key, session);
  return {
    key: session.key,
    url: session.url,
    startSeek: session.startSeek,
    duration: info.duration,
    mime: decision.mime,
    mode: decision.mode,
    hasAudio: info.hasAudio
  };
}

function handleStream(req: http.IncomingMessage, res: http.ServerResponse) {
  const url = new URL(req.url || '/', 'http://127.0.0.1');
  const key = decodeURIComponent(url.pathname.slice('/stream/'.length));
  const session = sessions.get(key);
  if (!session) {
    res.writeHead(404);
    res.end();
    return;
  }
  res.writeHead(200, {
    'Content-Type': 'video/mp4',
    'Cache-Control': 'no-cache',
    'Access-Control-Allow-Origin': '*'
  });
  const sub = session.attach(res);
  req.on('close', () => session.detach(sub));
}

export function startVideoServer() {
  if (server) return;
  server = http.createServer((req, res) => {
    if (req.url?.startsWith('/stream/')) {
      handleStream(req, res);
    } else {
      res.writeHead(404);
      res.end('Not found');
    }
  });

  serverReady = new Promise<void>((resolve) => {
    server!.listen(0, '127.0.0.1', () => {
      serverPort = (server?.address() as AddressInfo).port;
      console.log(`Video streaming server running on http://127.0.0.1:${serverPort}`);
      resolve();
    });
  });

  // warm up encoder detection so the first play doesn't pay for it
  void detectEncoder();
}

ipcMain.handle('player-ensure', async (_, params: EnsureParams): Promise<EnsureResult> => {
  await serverReady;
  return await ensureSession(params);
});

ipcMain.handle('player-info', async (_, file: string) => {
  try {
    return await mediaInfo(toFilePath(file));
  } catch {
    return { duration: 0, hasAudio: false } satisfies MediaInfo;
  }
});

ipcMain.handle('player-preview', async (_, file: string): Promise<string | null> => {
  try {
    const proxy = await requestPreview(toFilePath(file));
    return pathToFileURL(proxy).href;
  } catch (e) {
    console.error('[preview] generation failed:', e);
    return null;
  }
});

export function killPlayers() {
  for (const session of sessions.values()) session.stop('quit');
  sessions.clear();
  server?.close();
}
