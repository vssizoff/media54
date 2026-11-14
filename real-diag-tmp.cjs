// Real-file diagnostic inside Electron: exercise main-side ensure/stream and
// renderer-side playback for the user's actual collection videos.
const path = require('node:path');
const { app, BrowserWindow } = require('electron');

app.commandLine.appendSwitch('no-sandbox');
app.commandLine.appendSwitch('mute-audio');
app.commandLine.appendSwitch('autoplay-policy', 'no-user-gesture-required');

const FILES = [
  'file:///home/sizoff/.media54/0/12.mkv',
  'file:///home/sizoff/.media54/0/4.mp4'
];

let player = null;
let failures = 0;

function log(ok, name, detail) {
  console.log(`[DIAG] ${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  [${detail}]` : ''}`);
  if (!ok) failures++;
}

function finish() {
  try { player?.killPlayers(); } catch {}
  console.log(`[DIAG] DONE ${failures === 0 ? 'ALL PASS' : failures + ' FAILURES'}`);
  setTimeout(() => app.exit(failures ? 1 : 0), 200);
}

app.whenReady().then(async () => {
  player = require('./videoPlayer.cjs');
  player.startVideoServer();

  const win = new BrowserWindow({
    show: false,
    width: 640,
    height: 360,
    webPreferences: { nodeIntegration: true, contextIsolation: false, webSecurity: false }
  });
  await win.loadURL('data:text/html,<html><body>diag</body></html>');

  for (const file of FILES) {
    const meta = await win.webContents.executeJavaScript(`
      require('electron').ipcRenderer.invoke('player-ensure', {file:${JSON.stringify(file)}, variant:'video', seek:100})`);
    console.log('[DIAG] ensure ->', JSON.stringify(meta));
    const { Fmp4Splitter } = require('./mp4.cjs');
    const splitter = new Fmp4Splitter();
    let frags = 0, gotInit = false, boundaryOk = true, bytes = 0, timedOut = false;
    const t0 = Date.now();
    try {
      const res = await fetch(meta.url);
      const rd = res.body.getReader();
      while (Date.now() - t0 < 8000) {
        const w = await Promise.race([rd.read(), new Promise(r => setTimeout(() => r({ __t: 1 }), 3000))]);
        if (w.__t) { timedOut = true; break; }
        const { done, value } = w;
        if (value) bytes += value.length;
        for (const ev of splitter.push(value)) {
          if (ev.type === 'init') gotInit = true;
          else {
            frags++;
            const t = Buffer.from(ev.data.subarray(4, 8)).toString('latin1');
            if (t !== 'moof') boundaryOk = false;
          }
        }
        if (done) break;
      }
      try { await rd.cancel(); } catch {}
    } catch (e) {
      console.log('[DIAG] stream read threw', e);
    }
    const base = path.basename(file).replace(/\W/g, '_');
    log(gotInit, `${base}: init received`);
    log(frags > 1 && !timedOut, `${base}: fragments flow`, `frags=${frags} bytes=${bytes}${timedOut ? ' TIMED-OUT' : ''}`);
    log(boundaryOk, `${base}: fragment boundaries clean`);
    log(meta.startSeek <= 100.001, `${base}: keyframe-aligned start`, String(meta.startSeek));
  }

  // renderer-side real playback through the actual PlayerController
  const fs = require('node:fs');
  fs.copyFileSync(path.join('/tmp/opencode/player-test', 'renderer-real.cjs'), path.join(__dirname, 'renderer-real.cjs'));
  fs.writeFileSync(path.join(__dirname, 'page.html'),
    '<!doctype html><html><body><script src="renderer-real.cjs"></script></body></html>');
  const results = new Promise(resolve => {
    win.webContents.on('console-message', (_e, _l, message) => {
      if (typeof message === 'string' && message.startsWith('[DIAG]')) {
        console.log(message);
        if (message.includes('[DIAG] RENDERDONE')) resolve();
      }
    });
  });
  await win.loadFile(path.join(__dirname, 'page.html'));
  await results;
  finish();
});

setTimeout(() => { console.log('[DIAG] watchdog'); finish(); }, 150_000);
