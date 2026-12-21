//! Управление воспроизведением через отдельный процесс mpv и JSON IPC.
//!
//! В MVP mpv запускается с `--input-ipc-server`
//! (Unix-сокет или Windows named pipe), аппаратным декодированием
//! (`--hwdec=auto-safe`), `--volume-max=200` и soft-limiter `alimiter`.
//! Поток `poll_loop` раз в 100 мс читает `time-pos`, `duration`, `pause` и
//! эмитит событие `player:state`; громкость трека/мастера и фейды применяются
//! установкой свойства `volume`. Нативные Qt-поверхности получают видео
//! через отдельные беззвучные выходы `--wid`, синхронизируемые с этим плеером.

use crate::model::{PlayerState, StageEventPayload};
use crate::AppState;
use serde_json::{json, Value};
#[cfg(windows)]
use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

#[cfg(unix)]
use std::os::unix::net::UnixStream;

enum IpcConn {
    #[cfg(unix)]
    Unix(UnixStream),
    #[cfg(windows)]
    Pipe(std::fs::File),
}

impl IpcConn {
    fn try_clone(&self) -> io::Result<Self> {
        match self {
            #[cfg(unix)]
            IpcConn::Unix(s) => Ok(IpcConn::Unix(s.try_clone()?)),
            #[cfg(windows)]
            IpcConn::Pipe(f) => Ok(IpcConn::Pipe(f.try_clone()?)),
        }
    }
    fn connect(path: &str) -> io::Result<Self> {
        match path {
            #[cfg(unix)]
            p => Ok(IpcConn::Unix(UnixStream::connect(p)?)),
            #[cfg(windows)]
            p => {
                // p is a named pipe path like \\.\pipe\media54-mpv-...
                let f = OpenOptions::new().read(true).write(true).open(p)?;
                Ok(IpcConn::Pipe(f))
            }
        }
    }
}

impl Read for IpcConn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            IpcConn::Unix(s) => s.read(buf),
            #[cfg(windows)]
            IpcConn::Pipe(f) => f.read(buf),
        }
    }
}

impl Write for IpcConn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            IpcConn::Unix(s) => s.write(buf),
            #[cfg(windows)]
            IpcConn::Pipe(f) => f.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            IpcConn::Unix(s) => s.flush(),
            #[cfg(windows)]
            IpcConn::Pipe(f) => f.flush(),
        }
    }
}

struct MpvIpc {
    reader: BufReader<IpcConn>,
    writer: IpcConn,
    next_id: u64,
}

impl MpvIpc {
    fn connect_with_retry(path: &str, child: &mut Child) -> Result<Self, String> {
        let mut last_err = String::new();
        for _ in 0..60 {
            if let Ok(Some(status)) = child.try_wait() {
                return Err(format!("mpv exited before IPC ready: {status}"));
            }
            match IpcConn::connect(path) {
                Ok(conn) => {
                    #[cfg(unix)]
                    {
                        let IpcConn::Unix(ref s) = conn;
                        let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                    }
                    let writer = conn.try_clone().map_err(|e| e.to_string())?;
                    return Ok(Self {
                        reader: BufReader::new(conn),
                        writer,
                        next_id: 1,
                    });
                }
                Err(e) => {
                    last_err = e.to_string();
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        Err(format!("mpv IPC connect failed: {last_err}"))
    }

    fn request_raw(&mut self, command: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = json!({ "command": command, "request_id": id });
        let line = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
        self.writer
            .write_all(line.as_bytes())
            .and_then(|_| self.writer.write_all(b"\n"))
            .and_then(|_| self.writer.flush())
            .map_err(|e| e.to_string())?;
        let mut buf = String::new();
        for _ in 0..200 {
            buf.clear();
            let n = self.reader.read_line(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("mpv IPC closed".into());
            }
            let Ok(v) = serde_json::from_str::<Value>(&buf) else {
                continue;
            };
            if v.get("request_id").and_then(|x| x.as_u64()) == Some(id) {
                let err = v.get("error").and_then(|x| x.as_str()).unwrap_or("success");
                if err != "success" {
                    return Err(format!("mpv error: {err}"));
                }
                return Ok(v);
            }
        }
        Err("mpv IPC response timeout".into())
    }

    /// Sends a fire-and-forget command. mpv intentionally does not answer
    /// every command (notably `quit`), so shutdown must not wait for a reply.
    fn send_without_wait(&mut self, command: Value) -> Result<(), String> {
        let payload = json!({ "command": command });
        let line = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
        self.writer
            .write_all(line.as_bytes())
            .and_then(|_| self.writer.write_all(b"\n"))
            .and_then(|_| self.writer.flush())
            .map_err(|e| e.to_string())
    }

    fn get_property(&mut self, name: &str) -> Result<Option<Value>, String> {
        match self.request_raw(json!(["get_property", name])) {
            Ok(v) => Ok(v.get("data").cloned().filter(|x| !x.is_null())),
            Err(_) => Ok(None),
        }
    }

    fn set_property(&mut self, name: &str, value: Value) -> Result<(), String> {
        self.request_raw(json!(["set_property", name, value]))
            .map(|_| ())
    }
}

/// Состояние одного запущенного процесса mpv и его IPC-соединения.
pub struct PlayerRuntime {
    pub generation: u64,
    pub collection_id: String,
    pub item_id: String,
    pub path: String,
    /// Длительность трека; уточняется из mpv в poll_loop.
    pub duration: Mutex<f64>,
    pub is_video: bool,
    #[cfg_attr(windows, allow(dead_code))]
    ipc_path: String,
    ipc: Mutex<MpvIpc>,
    child: Mutex<Child>,
    pub stop: AtomicBool,
    pub fade_gen: AtomicU64,
    pub effective: Mutex<f64>,
    pub paused: Mutex<bool>,
    pub position: Mutex<f64>,
}

impl PlayerRuntime {
    pub fn set_property(&self, name: &str, value: Value) -> Result<(), String> {
        self.ipc.lock().unwrap().set_property(name, value)
    }
    pub fn get_property(&self, name: &str) -> Option<Value> {
        self.ipc.lock().unwrap().get_property(name).ok().flatten()
    }
    pub fn seek(&self, sec: f64) -> Result<(), String> {
        self.ipc
            .lock()
            .unwrap()
            .request_raw(json!(["seek", sec, "absolute+exact"]))
            .map(|_| ())
    }
    pub fn set_paused(&self, paused: bool) -> Result<(), String> {
        self.set_property("pause", json!(paused))
    }
    pub fn apply_effective_volume(&self, effective: f64) -> Result<(), String> {
        *self.effective.lock().unwrap() = effective;
        self.set_property("volume", json!((effective * 100.0).clamp(0.0, 200.0)))
    }
    pub fn apply_limiter(&self, enabled: bool) -> Result<(), String> {
        let af = if enabled {
            "lavfi=[alimiter=limit=0.95:level=false]"
        } else {
            ""
        };
        self.set_property("af", json!(af))
    }
    pub fn quit(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.fade_gen.fetch_add(1, Ordering::SeqCst);
        let _ = self.ipc.lock().unwrap().send_without_wait(json!(["quit"]));
        if let Ok(mut child) = self.child.lock() {
            if let Ok(None) = child.try_wait() {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.ipc_path);
    }
}

impl Drop for PlayerRuntime {
    fn drop(&mut self) {
        if !self.stop.load(Ordering::SeqCst) {
            self.stop.store(true, Ordering::SeqCst);
            let _ = self.ipc.lock().unwrap().send_without_wait(json!(["quit"]));
            if let Ok(mut child) = self.child.lock() {
                if !matches!(child.try_wait(), Ok(Some(_))) {
                    let _ = child.kill();
                }
                let _ = child.wait();
            }
        }
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.ipc_path);
    }
}

/// Ключ плеера трека в глобальных map-ах: одновременно в коллекции может
/// работать несколько независимых mpv-процессов (по одному на трек).
pub fn player_key(collection_id: &str, item_id: &str) -> String {
    format!("{collection_id}\u{1f}{item_id}")
}

/// Останавливает mpv конкретного трека (если есть) и сбрасывает его `player_state`.
pub fn stop_player(state: &AppState, collection_id: &str, item_id: &str) {
    let key = player_key(collection_id, item_id);
    let rt = state.players.lock().unwrap().remove(&key);
    if let Some(rt) = rt {
        rt.quit();
    }
    state.player_states.lock().unwrap().insert(
        key,
        PlayerState {
            active: false,
            collection_id: Some(collection_id.to_string()),
            item_id: Some(item_id.to_string()),
            paused: true,
            ..PlayerState::default()
        },
    );
    if let Some(stage) = state.stages.lock().unwrap().get_mut(collection_id) {
        if stage.item_id.as_deref() == Some(item_id) {
            stage.playing = false;
        }
    }
}

/// Останавливает все mpv-плееры коллекции (используется при удалении треков
/// и коллекции). Другие коллекции не затрагиваются.
pub fn stop_collection_players(state: &AppState, collection_id: &str) {
    let prefix = format!("{collection_id}\u{1f}");
    let keys: Vec<String> = state
        .players
        .lock()
        .unwrap()
        .keys()
        .filter(|key| key.starts_with(&prefix))
        .cloned()
        .collect();
    for key in keys {
        if let Some(rt) = state.players.lock().unwrap().remove(&key) {
            rt.quit();
        }
    }
    let mut states = state.player_states.lock().unwrap();
    let stale: Vec<String> = states
        .keys()
        .filter(|key| key.starts_with(&prefix))
        .cloned()
        .collect();
    for key in stale {
        states.remove(&key);
    }
}

pub fn stop_all_players(state: &AppState) {
    let runtimes: Vec<Arc<PlayerRuntime>> = state
        .players
        .lock()
        .unwrap()
        .drain()
        .map(|(_, runtime)| runtime)
        .collect();
    for runtime in runtimes {
        runtime.quit();
    }
    state.player_states.lock().unwrap().clear();
    for stage in state.stages.lock().unwrap().values_mut() {
        stage.playing = false;
    }
}

/// Публикует текущее `PlayerState` трека во все окна событием `player:state`.
pub fn emit_player_state(app: &AppHandle, state: &AppState, collection_id: &str, item_id: &str) {
    let ps = crate::player_state_for(state, collection_id, item_id);
    let _ = app.emit("player:state", &ps);
}

/// Публикует текущее состояние сцены коллекции событием `stage:state`.
pub fn emit_stage_state(app: &AppHandle, state: &AppState, collection_id: &str) {
    let stage = crate::stage_for(state, collection_id);
    let payload = StageEventPayload {
        is_presentation: stage.kind.as_deref() == Some("presentation"),
        stage,
    };
    let _ = app.emit("stage:state", &payload);
}

/// Запускает новый процесс mpv с IPC, применяет сохранённую громкость и
/// запускает поток опроса позиции. Предварительно останавливает старый плеер.
#[allow(clippy::too_many_arguments)]
pub fn spawn_player(
    app: &AppHandle,
    state: &AppState,
    collection_id: String,
    item_id: String,
    is_video: bool,
    limiter: bool,
    path: String,
    start: f64,
    autoplay: bool,
    effective_volume: f64,
    duration: f64,
) -> Result<Arc<PlayerRuntime>, String> {
    stop_player(state, &collection_id, &item_id);
    let generation = state.generation.fetch_add(1, Ordering::SeqCst) + 1;
    let token = uuid::Uuid::new_v4();
    #[cfg(unix)]
    let ipc_path = format!("/tmp/media54-mpv-{}.sock", token);
    #[cfg(windows)]
    let ipc_path = format!(r"\\.\pipe\media54-mpv-{}", token);
    let mut cmd = crate::hidden_command(crate::runtime_binary("mpv"));
    cmd.arg("--no-config")
        .arg("--no-terminal")
        .arg("--idle=no")
        .arg("--keep-open=no")
        .arg("--hwdec=auto-safe")
        .arg("--vo=null")
        .arg("--force-window=no")
        .arg("--audio-display=no")
        .arg("--volume-max=200")
        .arg(format!(
            "--volume={}",
            (effective_volume * 100.0).clamp(0.0, 200.0)
        ))
        .arg("--msg-level=all=warn")
        .arg("--no-osc")
        .arg("--no-input-default-bindings")
        .arg("--osd-level=0")
        .arg(format!("--input-ipc-server={ipc_path}"))
        .arg(format!("--start={:.3}", start.max(0.0)));
    if limiter {
        cmd.arg("--af=lavfi=[alimiter=limit=0.95:level=false]");
    }
    if !autoplay {
        cmd.arg("--pause=yes");
    }
    if !is_video {
        cmd.arg("--no-video");
    }
    cmd.arg("--")
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let mut child = cmd.spawn().map_err(|e| format!("mpv spawn failed: {e}"))?;
    let ipc = match MpvIpc::connect_with_retry(&ipc_path, &mut child) {
        Ok(ipc) => ipc,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            #[cfg(unix)]
            let _ = std::fs::remove_file(&ipc_path);
            return Err(e);
        }
    };

    let runtime = Arc::new(PlayerRuntime {
        generation,
        collection_id: collection_id.clone(),
        item_id: item_id.clone(),
        path: path.clone(),
        duration: Mutex::new(duration),
        is_video,
        ipc_path,
        ipc: Mutex::new(ipc),
        child: Mutex::new(child),
        stop: AtomicBool::new(false),
        fade_gen: AtomicU64::new(0),
        effective: Mutex::new(effective_volume),
        paused: Mutex::new(!autoplay),
        position: Mutex::new(start.max(0.0)),
    });
    let key = player_key(&collection_id, &item_id);
    state
        .players
        .lock()
        .unwrap()
        .insert(key.clone(), runtime.clone());
    state.player_states.lock().unwrap().insert(
        key,
        PlayerState {
            active: true,
            collection_id: Some(collection_id.clone()),
            item_id: Some(item_id.clone()),
            position: start.max(0.0),
            duration,
            paused: !autoplay,
            playing: autoplay,
            effective_volume,
        },
    );
    let app2 = app.clone();
    let rt2 = runtime.clone();
    std::thread::spawn(move || poll_loop(app2, rt2));
    emit_player_state(app, state, &collection_id, &item_id);
    Ok(runtime)
}

/// Один беззвучный декодер для конкретного Qt-окна. Уничтожается раньше окна.
pub struct ProjectorVideo {
    generation: u64,
    child: Child,
    ipc: MpvIpc,
    paused: bool,
    #[cfg_attr(windows, allow(dead_code))]
    socket: String,
}

impl ProjectorVideo {
    pub fn start(window: u64, master: &PlayerRuntime, position: f64) -> Result<Self, String> {
        let token = uuid::Uuid::new_v4();
        #[cfg(unix)]
        let socket = format!("/tmp/media54-output-{token}.sock");
        #[cfg(windows)]
        let socket = format!(r"\\.\pipe\media54-output-{token}");
        let mut command = crate::hidden_command(crate::runtime_binary("mpv"));
        #[cfg(target_os = "linux")]
        command.arg("--gpu-context=x11egl");
        let mut child = command
            .args([
                "--no-config",
                "--no-terminal",
                "--vo=gpu",
                "--hwdec=auto-safe",
                "--no-audio",
                "--audio-display=no",
                "--force-window=no",
                "--no-osc",
                "--input-default-bindings=no",
                "--input-vo-keyboard=no",
                "--pause=yes",
                "--keep-open=yes",
                "--keep-open-pause=yes",
            ])
            .arg(format!("--wid={window}"))
            .arg(format!("--input-ipc-server={socket}"))
            .arg(format!("--start={position:.3}"))
            .arg("--")
            .arg(&master.path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("Не удалось запустить видео проектора: {e}"))?;
        let ipc = match MpvIpc::connect_with_retry(&socket, &mut child) {
            Ok(ipc) => ipc,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                #[cfg(unix)]
                let _ = std::fs::remove_file(&socket);
                return Err(e);
            }
        };
        Ok(Self {
            generation: master.generation,
            child,
            ipc,
            paused: true,
            socket,
        })
    }

    pub fn matches(&self, master: &PlayerRuntime) -> bool {
        self.generation == master.generation
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Freezes output on the currently displayed frame (used at natural EOF
    /// so projectors stay on the last frame instead of turning black).
    pub fn hold(&mut self) {
        let _ = self.ipc.set_property("pause", json!(true));
        self.paused = true;
    }

    pub fn sync(&mut self, position: f64, paused: bool, force_seek: bool) -> Result<(), String> {
        if self
            .child
            .try_wait()
            .map_err(|error| error.to_string())?
            .is_some()
        {
            return Err("mpv завершил вывод видео".into());
        }
        let current = self.ipc.get_property("time-pos")?.and_then(|v| v.as_f64());
        if current.is_some_and(|current| {
            force_seek || (current - position).abs() > if paused { 0.06 } else { 0.25 }
        }) {
            self.ipc
                .request_raw(json!(["seek", position, "absolute+exact"]))?;
        }
        if self.paused != paused {
            self.ipc.set_property("pause", json!(paused))?;
            self.paused = paused;
        }
        Ok(())
    }
}

impl Drop for ProjectorVideo {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.socket);
    }
}

fn poll_loop(app: AppHandle, rt: Arc<PlayerRuntime>) {
    let collection_id = rt.collection_id.clone();
    let key = player_key(&collection_id, &rt.item_id);
    loop {
        if rt.stop.load(Ordering::SeqCst) {
            return;
        }
        let exited = {
            let mut child = rt.child.lock().unwrap();
            child.try_wait().ok().flatten().is_some()
        };
        if exited {
            break;
        }
        let pos = rt
            .get_property("time-pos")
            .and_then(|v| v.as_f64())
            .unwrap_or(*rt.position.lock().unwrap());
        let paused = rt
            .get_property("pause")
            .and_then(|v| v.as_bool())
            .unwrap_or(*rt.paused.lock().unwrap());
        let duration = rt
            .get_property("duration")
            .and_then(|v| v.as_f64())
            .unwrap_or(*rt.duration.lock().unwrap());
        if duration > 0.0 {
            *rt.duration.lock().unwrap() = duration;
        }
        *rt.position.lock().unwrap() = pos;
        *rt.paused.lock().unwrap() = paused;
        let effective = *rt.effective.lock().unwrap();
        let state = app.state::<AppState>();
        {
            let players = state.players.lock().unwrap();
            let same = players
                .get(&key)
                .map(|p| p.generation == rt.generation)
                .unwrap_or(false);
            if !same {
                return;
            }
        }
        let ps = PlayerState {
            active: true,
            collection_id: Some(collection_id.clone()),
            item_id: Some(rt.item_id.clone()),
            position: pos,
            duration,
            paused,
            playing: !paused,
            effective_volume: effective,
        };
        state
            .player_states
            .lock()
            .unwrap()
            .insert(key.clone(), ps.clone());
        let _ = app.emit("player:state", &ps);
        if let Some(playlist_id) = collection_id.strip_prefix(crate::playlist::OWNER_PREFIX) {
            crate::playlist::on_tick(
                &app,
                state.inner(),
                playlist_id,
                &rt.item_id,
                pos,
                duration,
                paused,
            );
        }
        if rt.is_video {
            crate::sync_projector_video(state.inner(), &collection_id, &rt, pos, paused, false);
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    if rt.stop.load(Ordering::SeqCst) {
        return;
    }
    // natural end-of-file: drop audio master but keep projector mpv alive so
    // the last video frame stays on screen instead of turning black.
    let state = app.state::<AppState>();
    {
        let mut players = state.players.lock().unwrap();
        let same = players
            .get(&key)
            .map(|p| p.generation == rt.generation)
            .unwrap_or(false);
        if !same {
            return;
        }
        players.remove(&key);
    }
    if let Some(playlist_id) = collection_id.strip_prefix(crate::playlist::OWNER_PREFIX) {
        if crate::playlist::on_track_end(&app, state.inner(), playlist_id, &rt.item_id) {
            return;
        }
    }
    let last_pos = *rt.position.lock().unwrap();
    let effective = *rt.effective.lock().unwrap();
    let track_duration = *rt.duration.lock().unwrap();
    let ps = PlayerState {
        active: false,
        collection_id: Some(collection_id.clone()),
        item_id: Some(rt.item_id.clone()),
        position: track_duration.max(last_pos),
        duration: track_duration,
        paused: true,
        playing: false,
        effective_volume: effective,
    };
    state.player_states.lock().unwrap().insert(key, ps.clone());
    let _ = app.emit("player:state", &ps);
    crate::hold_projector_videos(state.inner(), &collection_id, rt.generation);
    {
        let mut stages = state.stages.lock().unwrap();
        if let Some(stage) = stages.get_mut(&collection_id) {
            if stage.item_id.as_deref() == Some(rt.item_id.as_str()) {
                stage.playing = false;
            }
        }
    }
    emit_stage_state(&app, &state, &collection_id);
}
