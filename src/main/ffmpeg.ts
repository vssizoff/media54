/**
 * FFmpeg helpers for the video streaming subsystem.
 * Electron-free on purpose so it can be unit-tested with plain node/bun.
 */
import { spawn } from 'node:child_process';
import * as fs from 'node:fs';
import * as Path from 'node:path';
import { fileURLToPath } from 'node:url';
import { path as bundledFfmpeg } from '@ffmpeg-installer/ffmpeg';
import { path as bundledFfprobe } from '@ffprobe-installer/ffprobe';

/**
 * Binaries packed inside app.asar cannot be spawned; electron-builder puts
 * them into app.asar.unpacked (see asarUnpack in electron-builder.yml).
 */
function unpacked(p: string): string {
  return p.includes('app.asar') ? p.replace('app.asar', 'app.asar.unpacked') : p;
}

export const FFMPEG_PATH: string = unpacked(bundledFfmpeg);
export const FFPROBE_PATH: string = unpacked(bundledFfprobe);

export type Variant = 'video' | 'audio';
export type VideoMode = 'copy' | 'transcode';

/** Video codecs Chromium/Electron can decode natively. */
const PLAYABLE_VIDEO_CODECS = new Set(['h264', 'vp8', 'vp9', 'av1']);

// ---------------------------------------------------------------------------
// ffprobe
// ---------------------------------------------------------------------------

export type MediaInfo = {
  duration: number;
  videoCodec?: string;
  h264Profile?: string;
  h264Level?: number;
  width?: number;
  height?: number;
  audioCodec?: string;
  hasAudio: boolean;
};

const infoCache = new Map<string, { mtimeMs: number; info: MediaInfo }>();

export async function mediaInfo(filePath: string): Promise<MediaInfo> {
  let stat = { mtimeMs: 0 };
  try {
    stat = await fs.promises.stat(filePath);
  } catch {
    /* fall through, probe will fail with its own error */
  }
  const cached = infoCache.get(filePath);
  if (cached && cached.mtimeMs === stat.mtimeMs) return cached.info;

  const raw = await runJson(FFPROBE_PATH, [
    '-v', 'quiet',
    '-print_format', 'json',
    '-show_format',
    '-show_streams',
    filePath
  ]);
  const info: MediaInfo = { duration: 0, hasAudio: false };
  const format = raw?.format;
  if (format?.duration) info.duration = Number(format.duration) || 0;
  for (const stream of raw?.streams ?? []) {
    if (stream.codec_type === 'video' && !info.videoCodec) {
      info.videoCodec = stream.codec_name;
      info.h264Profile = stream.profile;
      info.h264Level = stream.level;
      info.width = stream.width;
      info.height = stream.height;
    } else if (stream.codec_type === 'audio' && !info.audioCodec) {
      info.audioCodec = stream.codec_name;
      info.hasAudio = true;
    }
  }
  if (!info.duration && raw?.streams) {
    const dur = raw.streams.map((s: any) => Number(s.duration ?? 0)).filter((d: number) => d > 0);
    info.duration = dur.length ? Math.max(...dur) : 0;
  }
  infoCache.set(filePath, { mtimeMs: stat.mtimeMs, info });
  return info;
}

// ---------------------------------------------------------------------------
// Codec -> MIME decision
// ---------------------------------------------------------------------------

const H264_PROFILE_BYTES: Record<string, string> = {
  'Baseline': '4200',
  'Constrained Baseline': '4200',
  'Main': '4d00',
  'High': '6400'
};

function h264CodecString(profile: string | undefined, level: number | undefined): string | null {
  if (!profile) return null;
  const prefix = H264_PROFILE_BYTES[profile];
  if (!prefix) return null;
  // ffprobe reports level x10 (e.g. 40 = level 4.0); the avc1 codec string
  // encodes that same integer as the third byte in hex (40 -> 0x28 -> '28')
  const hex = (level ?? 30).toString(16).toUpperCase().padStart(2, '0');
  return `avc1.${prefix}${hex}`;
}

/**
 * Decide how to serve a file for the given variant and which MSE mime type
 * to hand to the renderer. `null` mime means "no such track".
 */
export function selectMode(info: MediaInfo, variant: Variant, forceTranscode: boolean):
  { mode: VideoMode; mime: string } | null {
  if (variant === 'audio') {
    if (!info.hasAudio) return null;
    return { mode: 'transcode', mime: 'audio/mp4; codecs="mp4a.40.2"' };
  }
  if (!info.videoCodec) return null;
  if (!forceTranscode && PLAYABLE_VIDEO_CODECS.has(info.videoCodec)) {
    let codec = info.videoCodec;
    if (codec === 'h264') {
      const avc = h264CodecString(info.h264Profile, info.h264Level);
      if (!avc) return { mode: 'transcode', mime: TRANSCODE_MIME };
      codec = avc;
    } else if (codec === 'vp9') {
      codec = 'vp09.00.10.08';
    } else if (codec === 'av1') {
      codec = 'av01.0.04M.08';
    } // vp8 stays 'vp8'
    return { mode: 'copy', mime: `video/mp4; codecs="${codec}"` };
  }
  return { mode: 'transcode', mime: TRANSCODE_MIME };
}

export const TRANSCODE_MIME = 'video/mp4; codecs="avc1.640028"';

// ---------------------------------------------------------------------------
// Encoder detection (Linux + Windows, CPU fallback)
// ---------------------------------------------------------------------------

export type Encoder = { name: string; args: string[] };

const LIBX264: Encoder = {
  name: 'libx264',
  args: [
    '-preset', 'veryfast', '-tune', 'zerolatency', '-profile:v', 'high',
    '-crf', '23', '-maxrate', '6M', '-bufsize', '12M',
    '-g', '48', '-sc_threshold', '0'
  ]
};

const CANDIDATES: Record<string, Encoder> = {
  h264_nvenc: {
    name: 'h264_nvenc',
    args: ['-preset', 'll', '-rc', 'cbr', '-b:v', '6M', '-maxrate', '6M', '-bufsize', '12M', '-g', '48']
  },
  h264_qsv: {
    name: 'h264_qsv',
    args: ['-preset', 'veryfast', '-look_ahead', '0', '-b:v', '6M', '-maxrate', '6M', '-g', '48']
  },
  h264_amf: {
    name: 'h264_amf',
    args: ['-quality', 'balanced', '-rc', 'cbr', '-b:v', '6M', '-maxrate', '6M', '-g', '48']
  }
};

let detectedEncoder: Encoder | null = null;

async function testEncoder(enc: Encoder): Promise<boolean> {
  try {
    await runBinary(FFMPEG_PATH, [
      '-v', 'error',
      '-f', 'lavfi', '-i', 'color=c=black:s=640x360:r=25', '-t', '0.4',
      '-c:v', enc.name, ...enc.args,
      '-pix_fmt', 'yuv420p',
      '-f', 'null', '-'
    ], 20_000);
    return true;
  } catch {
    return false;
  }
}

/** Detect the best available H.264 encoder once per process. */
export async function detectEncoder(): Promise<Encoder> {
  if (detectedEncoder) return detectedEncoder;
  for (const name of ['h264_nvenc', 'h264_qsv', 'h264_amf']) {
    const enc = CANDIDATES[name];
    if (await testEncoder(enc)) {
      detectedEncoder = enc;
      console.log(`[ffmpeg] using hardware encoder ${name}`);
      return enc;
    }
  }
  detectedEncoder = LIBX264;
  console.log('[ffmpeg] using cpu encoder libx264');
  return detectedEncoder;
}

/** Test hook / manual override. */
export function setEncoder(enc: Encoder | null) {
  detectedEncoder = enc;
}

// ---------------------------------------------------------------------------
// Keyframe probe: with `-c copy` + input seek ffmpeg can only start at a
// keyframe <= requested time. Both the video session and the mirrored audio
// session must start at that exact keyframe or A/V drifts by up to a GOP.
// ffprobe with an input seek reports that landing position cheaply.
// ---------------------------------------------------------------------------

const keyframeCache = new Map<string, { seek: number; key: number }>();

export async function probeKeyframe(filePath: string, seek: number): Promise<number> {
  const cached = keyframeCache.get(filePath);
  if (cached && Math.abs(cached.seek - seek) < 0.01) return cached.key;
  const key = await new Promise<number>(resolve => {
    const child = spawn(FFPROBE_PATH, [
      '-v', 'quiet',
      '-ss', seek.toFixed(3),
      '-i', filePath,
      '-select_streams', 'v:0',
      '-show_entries', 'packet=pts_time,flags',
      '-of', 'csv=p=0',
      '-read_intervals', '%+#1'
    ], { windowsHide: true, stdio: ['ignore', 'pipe', 'ignore'] });
    let out = '';
    const timer = setTimeout(() => {
      child.kill('SIGKILL');
      resolve(seek);
    }, 8_000);
    child.stdout.on('data', d => (out += d.toString()));
    child.on('error', () => {
      clearTimeout(timer);
      resolve(seek);
    });
    child.on('exit', () => {
      clearTimeout(timer);
      const first = out.split('\n').map(l => l.trim()).filter(Boolean)[0];
      const pts = first ? Number(first.split(',')[0]) : NaN;
      resolve(Number.isFinite(pts) && pts <= seek + 0.05 && pts >= 0 ? pts : seek);
    });
  });
  keyframeCache.set(filePath, { seek, key });
  return key;
}

// ---------------------------------------------------------------------------
// Session ffmpeg arguments
// ---------------------------------------------------------------------------

export function sessionArgs(
  filePath: string,
  variant: Variant,
  mode: VideoMode,
  seek: number,
  encoder: Encoder
): string[] {
  const args: string[] = [
    '-v', 'error',
    '-hide_banner',
    '-ss', Math.max(0, seek).toFixed(3),
    '-i', filePath
  ];
  if (variant === 'video') {
    args.push('-an');
    if (mode === 'copy') {
      args.push('-c:v', 'copy');
    } else {
      args.push('-c:v', encoder.name, ...encoder.args);
      // keep very large sources affordable on cpu-only hosts
      args.push('-vf', "scale=w='min(iw,1920)':h=-2", '-pix_fmt', 'yuv420p');
    }
  } else {
    // audio-only sessions have no video keyframes to cut fragments on:
    // without frag_duration the muxer never closes the first moof, keeps
    // a placeholder size of 0 (which MSE decoders reject) and stalls the
    // pipe — the presenter audio clock would receive no bytes at all
    args.push('-vn', '-c:a', 'aac', '-b:a', '160k', '-ac', '2', '-frag_duration', '1000000');
  }
  args.push(
    '-f', 'mp4',
    '-movflags', 'frag_keyframe+empty_moov+default_base_moof',
    'pipe:1'
  );
  return args;
}

// ---------------------------------------------------------------------------
// Preview proxy (compressed mini-video for scrubbing)
// ---------------------------------------------------------------------------

export function previewPath(filePath: string): string {
  const parsed = Path.parse(filePath);
  return Path.join(parsed.dir, `${parsed.name}.preview.mp4`);
}

const previewJobs = new Map<string, Promise<string>>();
let previewQueueTail: Promise<void> = Promise.resolve();

/**
 * Ensure a small faststart 320px H.264 proxy exists for scrubbing previews.
 * Returns the proxy path; concurrent requests are deduplicated; jobs run
 * serially in a low-priority queue.
 */
export function requestPreview(filePath: string): Promise<string> {
  const proxy = previewPath(filePath);
  const existing = previewJobs.get(filePath);
  if (existing) return existing;
  const job = (async () => {
    if (fs.existsSync(proxy) && fs.statSync(proxy).size > 0) return proxy;
    const encode = async () => {
      await runBinary(FFMPEG_PATH, [
        '-v', 'error', '-hide_banner', '-y',
        '-i', filePath,
        '-vf', 'scale=320:-2', '-r', '5',
        '-c:v', 'libx264', '-preset', 'veryfast', '-crf', '34',
        '-g', '25', '-pix_fmt', 'yuv420p',
        '-an',
        '-movflags', '+faststart',
        proxy
      ], 0);
    };
    // serialize heavy encodes: chain onto the queue tail
    const slot = previewQueueTail.then(encode, encode);
    previewQueueTail = slot.then(() => undefined, () => undefined);
    await slot;
    return proxy;
  })();
  previewJobs.set(filePath, job);
  job.catch(() => previewJobs.delete(filePath));
  return job;
}

// ---------------------------------------------------------------------------
// Process utilities
// ---------------------------------------------------------------------------

function runBinary(cmd: string, args: string[], timeoutMs: number): Promise<void> {
  return new Promise((resolve, reject) => {
    const child = spawn(cmd, args, { windowsHide: true, stdio: ['ignore', 'ignore', 'pipe'] });
    let timer: NodeJS.Timeout | null = null;
    let stderr = '';
    child.stderr?.on('data', d => (stderr += d.toString()));
    if (timeoutMs > 0) {
      timer = setTimeout(() => {
        child.kill('SIGKILL');
        reject(new Error(`timeout: ${cmd} ${args.join(' ')}`));
      }, timeoutMs);
    }
    child.on('error', err => {
      if (timer) clearTimeout(timer);
      reject(err);
    });
    child.on('exit', code => {
      if (timer) clearTimeout(timer);
      if (code === 0) resolve();
      else reject(new Error(`${cmd} exited with ${code}: ${stderr.slice(0, 400)}`));
    });
  });
}

function runJson(cmd: string, args: string[]): Promise<any> {
  return new Promise((resolve, reject) => {
    const child = spawn(cmd, args, { windowsHide: true, stdio: ['ignore', 'pipe', 'ignore'] });
    let out = '';
    let timer: NodeJS.Timeout | null = setTimeout(() => {
      child.kill('SIGKILL');
      reject(new Error('ffprobe timeout'));
    }, 15_000);
    child.stdout.on('data', d => (out += d.toString()));
    child.on('error', err => {
      if (timer) clearTimeout(timer);
      reject(err);
    });
    child.on('exit', code => {
      if (timer) clearTimeout(timer);
      try {
        if (code === 0) resolve(JSON.parse(out || '{}'));
        else reject(new Error(`ffprobe exited with ${code}`));
      } catch (e) {
        reject(e as Error);
      }
    });
  });
}

export function toFilePath(urlOrPath: string): string {
  if (urlOrPath.startsWith('file://')) {
    try {
      return fileURLToPath(urlOrPath);
    } catch {
      return urlOrPath;
    }
  }
  return urlOrPath;
}
