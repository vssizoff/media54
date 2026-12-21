//! Media54 — точка входа Tauri-приложения и IPC-команды.
//!
//! Здесь живёт глобальное состояние `AppState` (коллекции в памяти,
//! сцена/плеер каждой коллекции, запущенные mpv-плееры и Qt-проекторы) и все
//! `#[tauri::command]`-обработчики, которые вызывает Vue-фронтенд. Тяжёлая
//! логика вынесена в модули: `model` (схемы данных), `store` (JSON-хранилище
//! и миграция), `media` (ffmpeg/ffprobe/pdftoppm: превью, waveform,
//! PDF-страницы), `mpv` (процесс mpv + JSON IPC, громкость/фейды),
//! `archive` (zip).
//!
//! Окна: `main` (Launcher + вкладки), `workspace-<id>` (откреплённая
//! коллекция), `preview` (always-on-top превью) и нативные окна Qt
//! (независимые полноэкранные выходы; каждый проектор привязан к своей
//! коллекции и показывает только её сцену).

mod archive;
mod media;
mod model;
mod mpv;
mod playlist;
mod store;

use model::{
    Collection, CollectionSummary, LoadResult, MonitorInfo, PlayerState, Playlist, PlaylistState,
    StageState,
};
use mpv::PlayerRuntime;
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};

/// Глобальное состояние backend-а, разделяемое всеми окнами приложения.
pub struct AppState {
    pub data_dir: PathBuf,
    pub collections: Mutex<HashMap<String, Collection>>,
    /// Сцена и плеер независимы для каждой коллекции.
    pub stages: Mutex<HashMap<String, StageState>>,
    pub players: Mutex<HashMap<String, Arc<PlayerRuntime>>>,
    pub player_states: Mutex<HashMap<String, PlayerState>>,
    /// Плейлисты — отдельная от коллекций сущность.
    pub playlists: Mutex<HashMap<String, Playlist>>,
    pub playlist_states: Mutex<HashMap<String, PlaylistState>>,
    pub generation: AtomicU64,
    /// Коллекция, чья сцена менялась последней (для окна Preview).
    pub active_collection: Mutex<Option<String>>,
    projectors: Mutex<Vec<ProjectorWindow>>,
}

struct ProjectorWindow {
    collection_id: String,
    index: usize,
    handle: u64,
    child: Child,
    input: ChildStdin,
    video: Option<mpv::ProjectorVideo>,
}

/// Текущее состояние сцены коллекции (или пустая сцена с её id).
pub fn stage_for(state: &AppState, collection_id: &str) -> StageState {
    state
        .stages
        .lock()
        .unwrap()
        .get(collection_id)
        .cloned()
        .unwrap_or_else(|| StageState {
            collection_id: Some(collection_id.to_string()),
            ..StageState::default()
        })
}

/// Текущее состояние плеера конкретного трека (или неактивное состояние).
pub fn player_state_for(state: &AppState, collection_id: &str, item_id: &str) -> PlayerState {
    state
        .player_states
        .lock()
        .unwrap()
        .get(&mpv::player_key(collection_id, item_id))
        .cloned()
        .unwrap_or_else(|| PlayerState {
            active: false,
            collection_id: Some(collection_id.to_string()),
            item_id: Some(item_id.to_string()),
            paused: true,
            ..PlayerState::default()
        })
}

/// Активные плееры коллекции (для списка включённых треков в UI).
pub fn collection_player_states(state: &AppState, collection_id: &str) -> Vec<PlayerState> {
    state
        .player_states
        .lock()
        .unwrap()
        .values()
        .filter(|ps| {
            ps.active && ps.collection_id.as_deref() == Some(collection_id) && ps.item_id.is_some()
        })
        .cloned()
        .collect()
}

/// Возвращает runtime mpv конкретного трека.
pub(crate) fn get_runtime(
    state: &AppState,
    collection_id: &str,
    item_id: &str,
) -> Option<Arc<PlayerRuntime>> {
    state
        .players
        .lock()
        .unwrap()
        .get(&mpv::player_key(collection_id, item_id))
        .cloned()
}

/// Возвращает все runtime mpv коллекции (для громкости/limiter).
fn collection_runtimes(state: &AppState, collection_id: &str) -> Vec<Arc<PlayerRuntime>> {
    let prefix = format!("{collection_id}\u{1f}");
    state
        .players
        .lock()
        .unwrap()
        .iter()
        .filter(|(key, _)| key.starts_with(&prefix))
        .map(|(_, runtime)| runtime.clone())
        .collect()
}

/// Runtime трека, который сейчас показан на сцене (если это аудио/видео).
fn stage_runtime(state: &AppState, collection_id: &str) -> Option<Arc<PlayerRuntime>> {
    let stage = stage_for(state, collection_id);
    if !stage.active {
        return None;
    }
    let item_id = stage.item_id?;
    get_runtime(state, collection_id, &item_id)
}

/// Является ли трек текущим видео-треком сцены (проектора)?
fn is_stage_video(state: &AppState, collection_id: &str, item_id: &str) -> bool {
    let stage = stage_for(state, collection_id);
    stage.active
        && stage.kind.as_deref() == Some("video")
        && stage.item_id.as_deref() == Some(item_id)
}

fn set_active_collection(state: &AppState, collection_id: &str) {
    *state.active_collection.lock().unwrap() = Some(collection_id.to_string());
}

/// Имя исполняемого файла Qt-helper'а зависит от платформы.
#[cfg(windows)]
const PROJECTOR_HELPER_NAME: &str = "media54-projector-helper.exe";
#[cfg(not(windows))]
const PROJECTOR_HELPER_NAME: &str = "media54-projector-helper";

fn projector_helper_path(app: &AppHandle) -> PathBuf {
    if let Some(path) = std::env::var_os("MEDIA54_PROJECTOR_HELPER").map(PathBuf::from) {
        return path;
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(PROJECTOR_HELPER_NAME));
            candidates.push(dir.join("projector").join(PROJECTOR_HELPER_NAME));
            candidates.push(
                dir.join("resources")
                    .join("projector")
                    .join(PROJECTOR_HELPER_NAME),
            );
        }
    }
    // Linux deb/AppImage: ресурсы лежат в /usr/lib/<name>/ (или $APPDIR/usr/lib/<name>/).
    if let Ok(resource_dir) = app.path().resource_dir() {
        candidates.push(resource_dir.join("projector").join(PROJECTOR_HELPER_NAME));
        candidates.push(resource_dir.join(PROJECTOR_HELPER_NAME));
    }
    for candidate in candidates {
        if candidate.is_file() {
            return candidate;
        }
    }
    option_env!("MEDIA54_PROJECTOR_HELPER")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from(PROJECTOR_HELPER_NAME))
}

/// Ищет внешнюю утилиту (mpv/ffmpeg/ffprobe/pdftoppm/pdfinfo):
/// `MEDIA54_BIN_DIR` → `<каталог exe>/bin` (ресурс установщика/portable) →
/// `<каталог exe>/resources/bin` → путь из dev-сборки → системный `PATH`.
pub fn runtime_binary(tool: &str) -> PathBuf {
    let file_name = if cfg!(windows) {
        format!("{tool}.exe")
    } else {
        tool.to_string()
    };
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::var_os("MEDIA54_BIN_DIR") {
        dirs.push(PathBuf::from(dir));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            dirs.push(dir.join("bin"));
            dirs.push(dir.join("resources").join("bin"));
        }
    }
    if let Some(dir) = option_env!("MEDIA54_RUNTIME_BIN") {
        dirs.push(PathBuf::from(dir));
    }
    for dir in dirs {
        let candidate = dir.join(&file_name);
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from(file_name)
}

/// Создаёт `Command` для внешней утилиты. На Windows скрывает консольное
/// окно дочернего процесса (`CREATE_NO_WINDOW`), чтобы при запуске из
/// GUI-приложения не открывались и не мелькали окна консоли
/// ffmpeg/ffprobe/pdfinfo/pdftoppm/mpv/helper'а.
pub fn hidden_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

fn open_projector_native(
    app: &AppHandle,
    collection_id: String,
    index: usize,
    name: &str,
    geometry: (i32, i32, u32, u32),
) -> Result<ProjectorWindow, String> {
    if !cfg!(any(target_os = "linux", target_os = "windows")) {
        return Err("Qt-проектор поддерживается в Windows и Linux (X11/XWayland)".into());
    }
    let (x, y, width, height) = geometry;
    let helper_path = projector_helper_path(app);
    let mut command = hidden_command(&helper_path);
    #[cfg(target_os = "linux")]
    {
        command.env("QT_QPA_PLATFORM", "xcb");
        if let Some(helper_dir) = helper_path.parent() {
            let plugins = helper_dir.join("plugins");
            if plugins.is_dir() {
                command.env("QT_PLUGIN_PATH", &plugins);
                command.env("QT_QPA_PLATFORM_PLUGIN_PATH", plugins.join("platforms"));
            }
            let qt_libs = helper_dir.join("lib");
            if qt_libs.is_dir() {
                let mut paths = vec![qt_libs];
                if let Some(existing) = std::env::var_os("LD_LIBRARY_PATH") {
                    paths.extend(std::env::split_paths(&existing));
                }
                if let Ok(joined) = std::env::join_paths(paths) {
                    command.env("LD_LIBRARY_PATH", joined);
                }
            }
        }
    }
    let mut child = command
        .args([
            index.to_string(),
            x.to_string(),
            y.to_string(),
            width.to_string(),
            height.to_string(),
            name.to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| {
            format!(
                "Не удалось запустить Qt projector helper ({}): {e}",
                helper_path.display()
            )
        })?;
    let stdout = child.stdout.take().unwrap();
    let (ready, result) = std::sync::mpsc::channel();
    let reader_app = app.clone();
    let thread_collection_id = collection_id.clone();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let handle = reader
            .read_line(&mut line)
            .ok()
            .and_then(|_| line.trim().parse::<u64>().ok())
            .filter(|&id| id != 0);
        let _ = ready.send(handle);
        if handle.is_none() {
            return;
        }
        let handle = handle.unwrap();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) {
                        if let Some(key) = message.get("key").and_then(|value| value.as_str()) {
                            handle_projector_key(&reader_app, &thread_collection_id, index, key);
                        }
                    }
                }
            }
        }
        // Окно закрылось (Escape или завершение helper) — убираем его запись.
        if let Some(state) = reader_app.try_state::<AppState>() {
            let mut projectors = state.projectors.lock().unwrap();
            if let Some(position) = projectors.iter().position(|projector| {
                projector.collection_id == thread_collection_id
                    && projector.index == index
                    && projector.handle == handle
            }) {
                projectors.remove(position);
            }
        }
    });
    let Ok(Some(handle)) = result.recv_timeout(std::time::Duration::from_secs(3)) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(
            "Qt не создал окно проектора. Проверьте установку Qt и платформенный плагин \
             (xcb на Linux, windows на Windows)."
                .into(),
        );
    };
    let input = child.stdin.take().unwrap();
    Ok(ProjectorWindow {
        collection_id,
        index,
        handle,
        child,
        input,
        video: None,
    })
}

fn handle_projector_key(app: &AppHandle, collection_id: &str, index: usize, key: &str) {
    let state = app.state::<AppState>();
    let stage = stage_for(&state, collection_id);
    if !stage.active || stage.blocked || stage.kind.as_deref() != Some("presentation") {
        return;
    }
    let pages = stage.pages.max(1);
    let page = stage.page.max(1);
    let target = match key {
        "next" => (page + 1).min(pages),
        "prev" => page.saturating_sub(1).max(1),
        "first" => 1,
        "last" => pages,
        _ => return,
    };
    if target != page {
        if let Err(error) = stage_set_page_impl(app, &state, collection_id, target) {
            eprintln!(
                "[projector {} @ {}] не удалось сменить страницу: {error}",
                index + 1,
                collection_id
            );
        }
    }
}

impl Drop for ProjectorWindow {
    fn drop(&mut self) {
        self.video.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Передаёт путь к изображению сцены только проекторам данной коллекции.
fn update_projector_images(state: &AppState, collection_id: &str) {
    let stage = stage_for(state, collection_id);
    let path = if !stage.active || stage.blocked {
        None
    } else {
        match stage.kind.as_deref() {
            Some("image") => stage.path.as_deref(),
            Some("presentation") => stage.page_path.as_deref(),
            _ => None,
        }
    };
    let message = json!({ "image": path.unwrap_or_default() });
    let mut projectors = state.projectors.lock().unwrap();
    projectors.retain_mut(|projector| {
        if projector.collection_id != collection_id {
            return true;
        }
        writeln!(projector.input, "{message}").is_ok()
    });
}

/// Останавливает видео-процессы проекторов указанной коллекции (опционально
/// только конкретного поколения master-плеера).
fn stop_projector_video(state: &AppState, collection_id: &str, generation: Option<u64>) {
    let mut projectors = state.projectors.lock().unwrap();
    for projector in projectors
        .iter_mut()
        .filter(|projector| projector.collection_id == collection_id)
    {
        if projector.video.as_ref().is_some_and(|video| {
            generation.is_none_or(|generation| video.generation() == generation)
        }) {
            projector.video.take();
        }
    }
}

/// Проекторы следуют за master-плеером своей коллекции. Закрытие любого
/// выхода не затрагивает ни master, ни проекторы других коллекций.
pub(crate) fn sync_projector_video(
    state: &AppState,
    collection_id: &str,
    master: &PlayerRuntime,
    position: f64,
    paused: bool,
    force_seek: bool,
) {
    let mut projectors = state.projectors.lock().unwrap();
    projectors.retain_mut(|projector| matches!(projector.child.try_wait(), Ok(None)));
    for projector in projectors
        .iter_mut()
        .filter(|projector| projector.collection_id == collection_id)
    {
        if let Some(video) = projector
            .video
            .as_mut()
            .filter(|video| video.matches(master))
        {
            if let Err(error) = video.sync(position, paused, force_seek) {
                eprintln!("[projector {}] {error}", projector.index + 1);
                projector.video.take();
            }
        }
    }
}

/// При естественном конце файла удерживает последний кадр на проекторах.
pub(crate) fn hold_projector_videos(state: &AppState, collection_id: &str, generation: u64) {
    let mut projectors = state.projectors.lock().unwrap();
    for projector in projectors
        .iter_mut()
        .filter(|projector| projector.collection_id == collection_id)
    {
        if let Some(video) = projector
            .video
            .as_mut()
            .filter(|video| video.generation() == generation)
        {
            video.hold();
        }
    }
}

/// Запускает беззвучный видео-декодер для каждого Qt-проектора коллекции,
/// у которого его ещё нет.
fn start_projector_video(state: &AppState, collection_id: &str, master: &PlayerRuntime) {
    let stage = stage_for(state, collection_id);
    if !stage.active || stage.blocked {
        return;
    }
    let mut projectors = state.projectors.lock().unwrap();
    projectors.retain_mut(|projector| matches!(projector.child.try_wait(), Ok(None)));
    for projector in projectors
        .iter_mut()
        .filter(|projector| projector.collection_id == collection_id && projector.video.is_none())
    {
        let position = *master.position.lock().unwrap();
        match mpv::ProjectorVideo::start(projector.handle, master, position) {
            Ok(mut video) => {
                let latest_position = *master.position.lock().unwrap();
                let paused = *master.paused.lock().unwrap();
                if let Err(error) = video.sync(latest_position, paused, true) {
                    eprintln!("[projector {}] {error}", projector.index + 1);
                } else {
                    projector.video = Some(video);
                }
            }
            Err(error) => eprintln!("[projector {}] {error}", projector.index + 1),
        }
    }
}

impl AppState {
    fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            collections: Mutex::new(HashMap::new()),
            stages: Mutex::new(HashMap::new()),
            players: Mutex::new(HashMap::new()),
            player_states: Mutex::new(HashMap::new()),
            playlists: Mutex::new(HashMap::new()),
            playlist_states: Mutex::new(HashMap::new()),
            generation: AtomicU64::new(1),
            active_collection: Mutex::new(None),
            projectors: Mutex::new(Vec::new()),
        }
    }
}

fn monitors_list(app: &AppHandle) -> Vec<MonitorInfo> {
    let monitors = app.available_monitors().unwrap_or_default();
    monitors
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let pos = m.position();
            let size = m.size();
            let name = m.name().cloned().unwrap_or_default();
            let label = if name.is_empty() {
                format!("Дисплей {}", i + 1)
            } else {
                format!("{} ({})", name, i + 1)
            };
            MonitorInfo {
                index: i,
                name,
                label,
                width: size.width,
                height: size.height,
                x: pos.x,
                y: pos.y,
            }
        })
        .collect()
}

fn allow_collection_assets(app: &AppHandle, dir: &Path, collection: &Collection) {
    for item in &collection.items {
        if let Some(src) = &item.source {
            let p = store::resolve_item_path(dir, src);
            if p.exists() {
                store::allow_file(app, &p);
            }
        }
        if let Some(thumb) = &item.thumb {
            let p = if Path::new(thumb).is_absolute() {
                PathBuf::from(thumb)
            } else {
                dir.join(thumb)
            };
            if p.exists() {
                store::allow_file(app, &p);
            }
        }
        let pages_dir = dir.join("pages").join(&item.id);
        if pages_dir.exists() {
            let _ = app.asset_protocol_scope().allow_directory(&pages_dir, true);
        }
    }
}

/// Итоговая громкость = громкость трека × мастер-громкость, клампится в 0..2.
fn current_effective(state: &AppState, collection_id: &str, item_id: &str) -> f64 {
    let map = state.collections.lock().unwrap();
    let Some(col) = map.get(collection_id) else {
        return 1.0;
    };
    let track = col
        .item(item_id)
        .map(|i| i.volume)
        .unwrap_or(1.0)
        .clamp(0.0, 2.0);
    (track * col.master_volume.clamp(0.0, 2.0)).clamp(0.0, 2.0)
}

fn update_state_volume(
    app: &AppHandle,
    state: &AppState,
    collection_id: &str,
    item_id: &str,
    effective: f64,
) {
    let key = mpv::player_key(collection_id, item_id);
    if let Some(ps) = state.player_states.lock().unwrap().get_mut(&key) {
        ps.effective_volume = effective;
    }
    mpv::emit_player_state(app, state, collection_id, item_id);
}

/// Ставит mpv на паузу/снимает с паузы и синхронизирует `player_state` и
/// `stage.playing`, публикуя события `player:state` и `stage:state`.
fn set_paused_state(
    app: &AppHandle,
    state: &AppState,
    runtime: &Arc<PlayerRuntime>,
    paused: bool,
    restore_volume: bool,
) {
    let _ = runtime.set_paused(paused);
    *runtime.paused.lock().unwrap() = paused;
    if !paused && restore_volume {
        let effective = *runtime.effective.lock().unwrap();
        let _ = runtime.apply_effective_volume(effective);
    }
    let collection_id = runtime.collection_id.clone();
    let item_id = runtime.item_id.clone();
    let key = mpv::player_key(&collection_id, &item_id);
    {
        let mut map = state.player_states.lock().unwrap();
        let ps = map.entry(key).or_insert_with(|| PlayerState {
            collection_id: Some(collection_id.clone()),
            item_id: Some(item_id.clone()),
            ..PlayerState::default()
        });
        ps.active = true;
        ps.collection_id = Some(collection_id.clone());
        ps.item_id = Some(item_id.clone());
        ps.paused = paused;
        ps.playing = !paused;
    }
    {
        let mut stages = state.stages.lock().unwrap();
        if let Some(stage) = stages.get_mut(&collection_id) {
            if stage.active && stage.item_id.as_deref() == Some(runtime.item_id.as_str()) {
                stage.playing = !paused;
            }
        }
    }
    mpv::emit_player_state(app, state, &collection_id, &item_id);
    mpv::emit_stage_state(app, state, &collection_id);
}

// ---------------------------------------------------------------------------
// Collections
// ---------------------------------------------------------------------------

#[tauri::command]
fn collections_list(
    app: AppHandle,
    state: State<AppState>,
) -> Result<Vec<CollectionSummary>, String> {
    Ok(store::list_summaries(&app, &state))
}

#[tauri::command]
fn collection_create(
    app: AppHandle,
    state: State<AppState>,
    title: Option<String>,
) -> Result<LoadResult, String> {
    let title = title.unwrap_or_else(|| "Новая коллекция".into());
    let col = Collection::new(title);
    store::write_collection(&state.data_dir, &col)?;
    state
        .collections
        .lock()
        .unwrap()
        .insert(col.id.clone(), col.clone());
    let _ = app.emit("collections:changed", json!({}));
    store::load_with_missing(&state, &col.id)
}

#[tauri::command]
fn collection_load(
    app: AppHandle,
    state: State<AppState>,
    id: String,
) -> Result<LoadResult, String> {
    let res = store::load_with_missing(&state, &id)?;
    allow_collection_assets(&app, Path::new(&res.dir), &res.collection);
    Ok(res)
}

#[tauri::command]
fn collection_save(
    app: AppHandle,
    state: State<AppState>,
    mut collection: Collection,
    source_window: Option<String>,
) -> Result<(), String> {
    collection.version = model::CURRENT_VERSION;
    collection.updated_at = model::now_ms();
    collection.master_volume = collection.master_volume.clamp(0.0, 2.0);
    for item in &mut collection.items {
        item.volume = item.volume.clamp(0.0, 2.0);
    }
    let previous = {
        let map = state.collections.lock().unwrap();
        if let Some(old) = map.get(&collection.id) {
            Some(old.clone())
        } else {
            let dir = store::collection_dir(&state.data_dir, &collection.id);
            store::read_collection_dir(&dir).ok()
        }
    };
    store::write_collection(&state.data_dir, &collection)?;
    if let Some(old) = previous {
        store::cleanup_removed_items(&state.data_dir, &old, &collection);
        for item in &old.items {
            if collection.item(&item.id).is_none() {
                mpv::stop_player(&state, &collection.id, &item.id);
                mpv::emit_player_state(&app, &state, &collection.id, &item.id);
            }
        }
    }
    state
        .collections
        .lock()
        .unwrap()
        .insert(collection.id.clone(), collection.clone());
    let _ = app.emit(
        "collection:changed",
        json!({ "collectionId": collection.id, "sourceWindow": source_window }),
    );
    // Обновляем счётчики/обложки в Launcher-окнах.
    let _ = app.emit("collections:changed", json!({}));
    Ok(())
}

#[tauri::command]
fn collection_rename(
    app: AppHandle,
    state: State<AppState>,
    id: String,
    title: String,
    source_window: Option<String>,
) -> Result<(), String> {
    let changed = {
        let mut map = state.collections.lock().unwrap();
        if !map.contains_key(&id) {
            let dir = store::collection_dir(&state.data_dir, &id);
            let loaded = store::read_collection_dir(&dir)?;
            map.insert(loaded.id.clone(), loaded);
        }
        let col = map
            .get_mut(&id)
            .ok_or_else(|| "collection not found".to_string())?;
        if col.title == title {
            return Ok(());
        }
        col.title = title;
        col.updated_at = model::now_ms();
        col.clone()
    };
    store::write_collection(&state.data_dir, &changed)?;
    let _ = app.emit(
        "collection:changed",
        json!({ "collectionId": id, "sourceWindow": source_window }),
    );
    let _ = app.emit("collections:changed", json!({}));
    Ok(())
}

#[tauri::command]
fn collection_delete(app: AppHandle, state: State<AppState>, id: String) -> Result<(), String> {
    let _ = stage_stop_impl(&app, &state, &id);
    {
        let mut projectors = state.projectors.lock().unwrap();
        projectors.retain(|projector| projector.collection_id != id);
    }
    mpv::stop_collection_players(&state, &id);
    state.collections.lock().unwrap().remove(&id);
    state.stages.lock().unwrap().remove(&id);
    {
        let mut active = state.active_collection.lock().unwrap();
        if active.as_deref() == Some(id.as_str()) {
            *active = None;
        }
    }
    let dir = store::collection_dir(&state.data_dir, &id);
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
    }
    let _ = app.emit("collections:changed", json!({}));
    Ok(())
}

#[tauri::command]
async fn import_files(
    app: AppHandle,
    collection_id: String,
    paths: Vec<String>,
    mode: String,
    source_window: Option<String>,
) -> Result<(), String> {
    let app2 = app.clone();
    let cid = collection_id.clone();
    let res = tauri::async_runtime::spawn_blocking(move || {
        let state = app2.state::<AppState>();
        media::import_files_impl(&app2, &state, &cid, &paths, &mode)
    })
    .await
    .map_err(|e| e.to_string())?;
    let _ = app.emit(
        "collection:changed",
        json!({ "collectionId": collection_id, "sourceWindow": source_window }),
    );
    let _ = app.emit("collections:changed", json!({}));
    res
}

#[tauri::command]
async fn ensure_waveform(
    app: AppHandle,
    collection_id: String,
    item_id: String,
) -> Result<Vec<f32>, String> {
    let app2 = app.clone();
    let res = tauri::async_runtime::spawn_blocking(move || {
        let state = app2.state::<AppState>();
        let collection = store::ensure_loaded(&state, &collection_id)?;
        let item = collection
            .item(&item_id)
            .cloned()
            .ok_or_else(|| "item not found".to_string())?;
        let dir = store::collection_dir(&state.data_dir, &collection_id);
        let peaks = media::ensure_waveform(&app2, &dir, &item)?;
        if item.waveform.is_none() && !peaks.is_empty() {
            let mut map = state.collections.lock().unwrap();
            if let Some(col) = map.get_mut(&collection_id) {
                if let Some(it) = col.item_mut(&item_id) {
                    it.waveform = Some(format!("waveforms/{}.json", item_id));
                }
                let col_clone = col.clone();
                drop(map);
                let _ = store::write_collection(&state.data_dir, &col_clone);
            }
        }
        Ok::<Vec<f32>, String>(peaks)
    })
    .await
    .map_err(|e| e.to_string())?;
    res
}

/// Возвращает путь к JPEG-кадру видео для hover-превью seek или живого
/// превью сцены в правой панели. Кадр извлекается через внешний ffmpeg
/// (без `<video>`/GStreamer/libmpv — чтобы не ломать AppImage).
#[tauri::command]
async fn video_preview_frame(
    app: AppHandle,
    collection_id: String,
    item_id: String,
    sec: f64,
    width: Option<u32>,
    live: Option<bool>,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let collection = store::ensure_loaded(&state, &collection_id)?;
        let item = collection
            .item(&item_id)
            .ok_or_else(|| "item not found".to_string())?;
        if item.kind != "video" {
            return Err("Предпросмотр кадра доступен только для видео".into());
        }
        let dir = store::collection_dir(&state.data_dir, &collection_id);
        let src = item
            .source
            .as_ref()
            .ok_or_else(|| "item has no source".to_string())?;
        let media = store::resolve_item_path(&dir, src);
        if !media.is_file() {
            return Err(format!("Файл не найден: {}", media.display()));
        }
        let path = media::video_preview_frame(
            &app,
            &dir,
            &item.id,
            &media,
            sec,
            width.unwrap_or(320),
            live.unwrap_or(false),
        )?;
        Ok::<String, String>(path.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Служебный владелец mpv-плеера для звука диалога предпросмотра видео.
/// Отдельный от настоящего плеера трека, чтобы позиция предпросмотра была
/// независимой и не синхронизировалась с воспроизведением на проекторе.
const VIDEO_PREVIEW_OWNER: &str = "__video_preview__";

/// Запускает (или перезапускает) отдельный аудиопоток предпросмотра видео.
/// Видеоряд в диалоге показывает ffmpeg-кадры, поэтому mpv запускается без
/// видео (`is_video = false`); звук по умолчанию выключен на стороне UI.
#[tauri::command]
async fn video_preview_audio_start(
    app: AppHandle,
    collection_id: String,
    item_id: String,
    sec: f64,
    playing: bool,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let collection = store::ensure_loaded(&state, &collection_id)?;
        let item = collection
            .item(&item_id)
            .cloned()
            .ok_or_else(|| "Трек не найден".to_string())?;
        if item.kind != "video" {
            return Err("Предпросмотр доступен только для видео".into());
        }
        let dir = store::collection_dir(&state.data_dir, &collection_id);
        let src = item
            .source
            .as_ref()
            .ok_or_else(|| "У трека нет файла".to_string())?;
        let media_path = store::resolve_item_path(&dir, src);
        if !media_path.is_file() {
            return Err(format!("Файл не найден: {}", media_path.display()));
        }
        store::allow_file(&app, &media_path);
        mpv::stop_collection_players(&state, VIDEO_PREVIEW_OWNER);
        let duration = item.media.as_ref().map(|m| m.duration).unwrap_or(0.0);
        mpv::spawn_player(
            &app,
            &state,
            VIDEO_PREVIEW_OWNER.to_string(),
            item_id,
            false,
            false,
            media_path.to_string_lossy().to_string(),
            sec.max(0.0),
            playing,
            1.0,
            duration,
        )?;
        Ok::<(), String>(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn video_preview_audio_set_paused(
    state: State<AppState>,
    item_id: String,
    paused: bool,
) -> Result<(), String> {
    if let Some(rt) = get_runtime(&state, VIDEO_PREVIEW_OWNER, &item_id) {
        rt.set_paused(paused)?;
        *rt.paused.lock().unwrap() = paused;
    }
    Ok(())
}

#[tauri::command]
fn video_preview_audio_seek(
    state: State<AppState>,
    item_id: String,
    sec: f64,
) -> Result<(), String> {
    if let Some(rt) = get_runtime(&state, VIDEO_PREVIEW_OWNER, &item_id) {
        let sec = sec.max(0.0);
        rt.seek(sec)?;
        *rt.position.lock().unwrap() = sec;
    }
    Ok(())
}

#[tauri::command]
fn video_preview_audio_stop(
    app: AppHandle,
    state: State<AppState>,
    item_id: String,
) -> Result<(), String> {
    mpv::stop_player(&state, VIDEO_PREVIEW_OWNER, &item_id);
    mpv::emit_player_state(&app, &state, VIDEO_PREVIEW_OWNER, &item_id);
    Ok(())
}

#[tauri::command]
async fn ensure_pdf_page(
    app: AppHandle,
    collection_id: String,
    item_id: String,
    page: u32,
    width: u32,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let collection = store::ensure_loaded(&state, &collection_id)?;
        let item = collection
            .item(&item_id)
            .ok_or_else(|| "item not found".to_string())?;
        let dir = store::collection_dir(&state.data_dir, &collection_id);
        let p = media::ensure_pdf_page(&app, &dir, item, page, width.clamp(160, 3840))?;
        Ok::<String, String>(p.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn export_item_media(
    app: AppHandle,
    collection_id: String,
    item_id: String,
    dest: String,
    processed: bool,
) -> Result<String, String> {
    let app2 = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app2.state::<AppState>();
        media::export_item_media_impl(&app2, &state, &collection_id, &item_id, &dest, processed)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn collection_export_archive(
    app: AppHandle,
    collection_id: String,
    dest: String,
    include_referenced: bool,
    item_ids: Option<Vec<String>>,
) -> Result<String, String> {
    let app2 = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app2.state::<AppState>();
        archive::export_archive_impl(
            &app2,
            &state,
            &collection_id,
            &dest,
            include_referenced,
            item_ids,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn playlist_import_archive(app: AppHandle, zip_path: String) -> Result<Playlist, String> {
    let app2 = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app2.state::<AppState>();
        archive::import_playlist_archive_impl(&app2, &state, &zip_path)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn playlist_export_archive(
    app: AppHandle,
    playlist_id: String,
    dest: String,
    track_ids: Option<Vec<String>>,
) -> Result<String, String> {
    let app2 = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app2.state::<AppState>();
        archive::export_playlist_archive_impl(&app2, &state, &playlist_id, &dest, track_ids)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Добавляет содержимое архива (`.m54.zip` / `.m54a.zip`) в существующую
/// коллекцию. Возвращает число добавленных треков.
#[tauri::command]
async fn collection_import_archive_into(
    app: AppHandle,
    collection_id: String,
    zip_path: String,
) -> Result<usize, String> {
    let app2 = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app2.state::<AppState>();
        archive::import_archive_into_collection_impl(&app2, &state, &collection_id, &zip_path)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Добавляет содержимое архива (`.m54a.zip` / `.m54.zip`) в существующий
/// плейлист. Возвращает обновлённый плейлист.
#[tauri::command]
async fn playlist_import_archive_into(
    app: AppHandle,
    playlist_id: String,
    zip_path: String,
    insert_index: Option<usize>,
) -> Result<Playlist, String> {
    let app2 = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app2.state::<AppState>();
        archive::import_archive_into_playlist_impl(
            &app2,
            &state,
            &playlist_id,
            &zip_path,
            insert_index,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn collection_import_archive(app: AppHandle, zip_path: String) -> Result<LoadResult, String> {
    let app2 = app.clone();
    let col = tauri::async_runtime::spawn_blocking(move || {
        let state = app2.state::<AppState>();
        archive::import_archive_impl(&app2, &state, &zip_path)
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("collections:changed", json!({}));
    let res = store::load_with_missing(&app.state::<AppState>(), &col.id)?;
    allow_collection_assets(&app, Path::new(&res.dir), &res.collection);
    Ok(res)
}

// ---------------------------------------------------------------------------
// Stage / playback
// ---------------------------------------------------------------------------

#[tauri::command]
fn list_monitors(app: AppHandle) -> Vec<MonitorInfo> {
    monitors_list(&app)
}

#[tauri::command]
fn stage_get(state: State<AppState>, collection_id: Option<String>) -> StageState {
    if let Some(collection_id) = collection_id {
        return stage_for(&state, &collection_id);
    }
    let active = state.active_collection.lock().unwrap().clone();
    if let Some(collection_id) = active {
        let stage = stage_for(&state, &collection_id);
        if stage.active {
            return stage;
        }
    }
    state
        .stages
        .lock()
        .unwrap()
        .values()
        .find(|stage| stage.active)
        .cloned()
        .unwrap_or_default()
}

#[tauri::command]
fn player_get_state(
    state: State<AppState>,
    collection_id: Option<String>,
    item_id: Option<String>,
) -> PlayerState {
    let collection_id = collection_id.or_else(|| state.active_collection.lock().unwrap().clone());
    let Some(collection_id) = collection_id else {
        return PlayerState::default();
    };
    if let Some(item_id) = item_id {
        return player_state_for(&state, &collection_id, &item_id);
    }
    if let Some(runtime) = stage_runtime(&state, &collection_id) {
        return player_state_for(&state, &collection_id, &runtime.item_id);
    }
    PlayerState::default()
}

/// Возвращает состояния всех включённых (активных) плееров коллекции.
#[tauri::command]
fn players_get_states(state: State<AppState>, collection_id: String) -> Vec<PlayerState> {
    collection_player_states(&state, &collection_id)
}

#[tauri::command]
async fn stage_show_item(
    app: AppHandle,
    collection_id: String,
    item_id: String,
    autoplay: Option<bool>,
    start: Option<f64>,
    page: Option<u32>,
    reveal: Option<bool>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        stage_show_item_impl(
            &app,
            &state,
            collection_id,
            item_id,
            autoplay,
            start,
            page,
            reveal,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[allow(clippy::too_many_arguments)]
fn stage_show_item_impl(
    app: &AppHandle,
    state: &AppState,
    collection_id: String,
    item_id: String,
    autoplay: Option<bool>,
    start: Option<f64>,
    page: Option<u32>,
    reveal: Option<bool>,
) -> Result<(), String> {
    let reveal = reveal.unwrap_or(true);
    let preserved_blocked = if reveal {
        false
    } else {
        state
            .stages
            .lock()
            .unwrap()
            .get(&collection_id)
            .is_some_and(|stage| stage.active && stage.blocked)
    };
    let collection = store::ensure_loaded(&state, &collection_id)?;
    let item = collection
        .item(&item_id)
        .cloned()
        .ok_or_else(|| "Трек не найден".to_string())?;
    if item.kind == "label" || item.kind == "other" {
        return Err("Этот тип трека нельзя показать".into());
    }
    let dir = store::collection_dir(&state.data_dir, &collection_id);
    let src = item
        .source
        .as_ref()
        .ok_or_else(|| "У трека нет файла".to_string())?;
    let media_path = store::resolve_item_path(&dir, src);
    if !media_path.exists() {
        return Err(format!("Файл не найден: {}", media_path.display()));
    }
    store::allow_file(&app, &media_path);

    // Смена сцены не останавливает остальные параллельно играющие треки:
    // проектор занимает только один видео-трек, прежний продолжает играть
    // звуком (его mpv остаётся запущенным, но без вывода на проектор).
    stop_projector_video(&state, &collection_id, None);
    set_active_collection(&state, &collection_id);

    let thumb_path = item.thumb.as_ref().and_then(|t| {
        let p = if Path::new(t).is_absolute() {
            PathBuf::from(t)
        } else {
            dir.join(t)
        };
        if p.exists() {
            store::allow_file(&app, &p);
            Some(p.to_string_lossy().to_string())
        } else {
            None
        }
    });

    let pages = if item.kind == "presentation" {
        item.pages
            .unwrap_or_else(|| media::pdf_page_count(&media_path))
            .max(1)
    } else {
        0
    };
    let requested_page = page.unwrap_or(1).clamp(1, pages.max(1));
    let start = start.unwrap_or(0.0).max(0.0);
    let autoplay = autoplay.unwrap_or(true);

    let mut new_stage = StageState {
        active: true,
        collection_id: Some(collection_id.clone()),
        item_id: Some(item_id.clone()),
        kind: Some(item.kind.clone()),
        title: item.title.clone(),
        path: Some(media_path.to_string_lossy().to_string()),
        thumb_path,
        page: requested_page,
        pages,
        page_path: None,
        playing: false,
        duration: item.media.as_ref().map(|m| m.duration).unwrap_or(0.0),
        blocked: preserved_blocked,
    };

    match item.kind.as_str() {
        "video" | "audio" => {
            let effective = current_effective(&state, &collection_id, &item_id);
            let limiter = collection.limiter;
            new_stage.playing = autoplay;
            state
                .stages
                .lock()
                .unwrap()
                .insert(collection_id.clone(), new_stage.clone());
            update_projector_images(&state, &collection_id);
            let runtime = match mpv::spawn_player(
                &app,
                &state,
                collection_id.clone(),
                item_id.clone(),
                item.kind == "video",
                limiter,
                new_stage.path.clone().unwrap(),
                start,
                autoplay,
                effective,
                new_stage.duration,
            ) {
                Ok(runtime) => runtime,
                Err(error) => {
                    state.stages.lock().unwrap().insert(
                        collection_id.clone(),
                        StageState {
                            collection_id: Some(collection_id.clone()),
                            ..StageState::default()
                        },
                    );
                    update_projector_images(&state, &collection_id);
                    mpv::emit_player_state(&app, &state, &collection_id, &item_id);
                    mpv::emit_stage_state(&app, &state, &collection_id);
                    return Err(error);
                }
            };
            if runtime.is_video {
                start_projector_video(&state, &collection_id, &runtime);
            }
            mpv::emit_stage_state(&app, &state, &collection_id);
        }
        "image" => {
            state
                .stages
                .lock()
                .unwrap()
                .insert(collection_id.clone(), new_stage);
            update_projector_images(&state, &collection_id);
            mpv::emit_stage_state(&app, &state, &collection_id);
        }
        "presentation" => {
            let page_path = match media::ensure_pdf_page(&app, &dir, &item, requested_page, 1920) {
                Ok(path) => path,
                Err(error) => {
                    state.stages.lock().unwrap().insert(
                        collection_id.clone(),
                        StageState {
                            collection_id: Some(collection_id.clone()),
                            ..StageState::default()
                        },
                    );
                    update_projector_images(&state, &collection_id);
                    mpv::emit_stage_state(&app, &state, &collection_id);
                    return Err(error);
                }
            };
            new_stage.page_path = Some(page_path.to_string_lossy().to_string());
            state
                .stages
                .lock()
                .unwrap()
                .insert(collection_id.clone(), new_stage);
            update_projector_images(&state, &collection_id);
            mpv::emit_stage_state(&app, &state, &collection_id);
        }
        other => return Err(format!("Неподдерживаемый тип: {other}")),
    }
    Ok(())
}

/// Запускает отдельный трек (аудио или видео). Аудио не трогает визуальную
/// сцену (если на проекторе видео/картинка/PDF), видео становится сценой и
/// занимает проектор; уже играющие треки продолжают работать параллельно.
#[tauri::command]
async fn player_play_item(
    app: AppHandle,
    collection_id: String,
    item_id: String,
    start: Option<f64>,
    reveal: Option<bool>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        player_play_item_impl(&app, &state, collection_id, item_id, start, reveal)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn player_play_item_impl(
    app: &AppHandle,
    state: &AppState,
    collection_id: String,
    item_id: String,
    start: Option<f64>,
    reveal: Option<bool>,
) -> Result<(), String> {
    let collection = store::ensure_loaded(state, &collection_id)?;
    let item = collection
        .item(&item_id)
        .cloned()
        .ok_or_else(|| "Трек не найден".to_string())?;
    if item.kind == "video" {
        return stage_show_item_impl(
            app,
            state,
            collection_id,
            item_id,
            Some(true),
            start,
            None,
            reveal,
        );
    }
    if item.kind != "audio" {
        return Err("Этот тип трека нельзя воспроизвести".into());
    }
    let dir = store::collection_dir(&state.data_dir, &collection_id);
    let src = item
        .source
        .as_ref()
        .ok_or_else(|| "У трека нет файла".to_string())?;
    let media_path = store::resolve_item_path(&dir, src);
    if !media_path.exists() {
        return Err(format!("Файл не найден: {}", media_path.display()));
    }
    store::allow_file(app, &media_path);
    let start = start.unwrap_or(0.0).max(0.0);
    let effective = current_effective(state, &collection_id, &item_id);
    let duration = item.media.as_ref().map(|m| m.duration).unwrap_or(0.0);
    mpv::spawn_player(
        app,
        state,
        collection_id.clone(),
        item_id.clone(),
        false,
        collection.limiter,
        media_path.to_string_lossy().to_string(),
        start,
        true,
        effective,
        duration,
    )?;
    set_active_collection(state, &collection_id);
    // Если визуальной сцены нет (или на сцене уже аудио), отражаем этот
    // аудиотрек на сцене как раньше; видео/картинку/PDF не перебиваем.
    let current_stage = stage_for(state, &collection_id);
    if !current_stage.active || current_stage.kind.as_deref() == Some("audio") {
        let thumb_path = item.thumb.as_ref().and_then(|t| {
            let p = if Path::new(t).is_absolute() {
                PathBuf::from(t)
            } else {
                dir.join(t)
            };
            if p.exists() {
                store::allow_file(app, &p);
                Some(p.to_string_lossy().to_string())
            } else {
                None
            }
        });
        let new_stage = StageState {
            active: true,
            collection_id: Some(collection_id.clone()),
            item_id: Some(item_id.clone()),
            kind: Some(item.kind.clone()),
            title: item.title.clone(),
            path: Some(media_path.to_string_lossy().to_string()),
            thumb_path,
            page: 0,
            pages: 0,
            page_path: None,
            playing: true,
            duration,
            blocked: false,
        };
        state
            .stages
            .lock()
            .unwrap()
            .insert(collection_id.clone(), new_stage);
        update_projector_images(state, &collection_id);
        mpv::emit_stage_state(app, state, &collection_id);
    }
    Ok(())
}

#[tauri::command]
fn player_pause_item(
    app: AppHandle,
    state: State<AppState>,
    collection_id: String,
    item_id: String,
) -> Result<(), String> {
    let Some(runtime) = get_runtime(&state, &collection_id, &item_id) else {
        return Ok(());
    };
    set_paused_state(&app, &state, &runtime, true, false);
    Ok(())
}

#[tauri::command]
fn player_resume_item(
    app: AppHandle,
    state: State<AppState>,
    collection_id: String,
    item_id: String,
    reveal: Option<bool>,
) -> Result<(), String> {
    let Some(runtime) = get_runtime(&state, &collection_id, &item_id) else {
        return Ok(());
    };
    if reveal.unwrap_or(false) && is_stage_video(&state, &collection_id, &item_id) {
        stage_set_blocked_impl(&app, &state, &collection_id, false)?;
    }
    set_paused_state(&app, &state, &runtime, false, true);
    Ok(())
}

#[tauri::command]
fn player_seek_item(
    app: AppHandle,
    state: State<AppState>,
    collection_id: String,
    item_id: String,
    sec: f64,
) -> Result<(), String> {
    let Some(runtime) = get_runtime(&state, &collection_id, &item_id) else {
        return Ok(());
    };
    let sec = sec.max(0.0);
    runtime.seek(sec)?;
    *runtime.position.lock().unwrap() = sec;
    let key = mpv::player_key(&collection_id, &item_id);
    if let Some(ps) = state.player_states.lock().unwrap().get_mut(&key) {
        ps.position = sec;
    }
    mpv::emit_player_state(&app, &state, &collection_id, &item_id);
    if runtime.is_video && is_stage_video(&state, &collection_id, &item_id) {
        let paused = *runtime.paused.lock().unwrap();
        sync_projector_video(&state, &collection_id, &runtime, sec, paused, true);
    }
    Ok(())
}

#[tauri::command]
fn player_stop_item(
    app: AppHandle,
    state: State<AppState>,
    collection_id: String,
    item_id: String,
) -> Result<(), String> {
    let stage = stage_for(&state, &collection_id);
    if stage.active && stage.item_id.as_deref() == Some(item_id.as_str()) {
        stage_stop_impl(&app, &state, &collection_id)?;
        return Ok(());
    }
    mpv::stop_player(&state, &collection_id, &item_id);
    mpv::emit_player_state(&app, &state, &collection_id, &item_id);
    Ok(())
}

fn stage_set_page_impl(
    app: &AppHandle,
    state: &AppState,
    collection_id: &str,
    page: u32,
) -> Result<(), String> {
    let stage = stage_for(state, collection_id);
    if !stage.active || stage.kind.as_deref() != Some("presentation") {
        return Err("Презентация не активна".into());
    }
    let item_id = stage.item_id.unwrap_or_default();
    let pages = stage.pages.max(1);
    let page = page.clamp(1, pages.max(1));
    let collection = store::ensure_loaded(state, collection_id)?;
    let item = collection
        .item(&item_id)
        .ok_or_else(|| "item not found".to_string())?;
    let dir = store::collection_dir(&state.data_dir, collection_id);
    let page_path = media::ensure_pdf_page(app, &dir, item, page, 1920)?;
    {
        let mut stages = state.stages.lock().unwrap();
        if let Some(stage) = stages.get_mut(collection_id) {
            if stage.active && stage.item_id.as_deref() == Some(item_id.as_str()) {
                stage.page = page;
                stage.page_path = Some(page_path.to_string_lossy().to_string());
            }
        }
    }
    update_projector_images(state, collection_id);
    mpv::emit_stage_state(app, state, collection_id);
    Ok(())
}

#[tauri::command]
async fn stage_set_page(app: AppHandle, collection_id: String, page: u32) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        set_active_collection(&state, &collection_id);
        stage_set_page_impl(&app, &state, &collection_id, page)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn stage_pause(
    app: AppHandle,
    state: State<AppState>,
    collection_id: String,
) -> Result<(), String> {
    let Some(runtime) = stage_runtime(&state, &collection_id) else {
        return Ok(());
    };
    set_paused_state(&app, &state, &runtime, true, false);
    Ok(())
}

#[tauri::command]
fn stage_resume(
    app: AppHandle,
    state: State<AppState>,
    collection_id: String,
) -> Result<(), String> {
    let Some(runtime) = stage_runtime(&state, &collection_id) else {
        return Ok(());
    };
    set_paused_state(&app, &state, &runtime, false, true);
    Ok(())
}

/// «Продолжить» поверх заглушённой сцены — это также «Показать»:
/// снять заглушение и продолжить воспроизведение.
#[tauri::command]
fn stage_resume_reveal(
    app: AppHandle,
    state: State<AppState>,
    collection_id: String,
) -> Result<(), String> {
    stage_set_blocked_impl(&app, &state, &collection_id, false)?;
    stage_resume(app, state, collection_id)
}

#[tauri::command]
fn stage_seek(
    app: AppHandle,
    state: State<AppState>,
    collection_id: String,
    sec: f64,
) -> Result<(), String> {
    let Some(runtime) = stage_runtime(&state, &collection_id) else {
        return Ok(());
    };
    let item_id = runtime.item_id.clone();
    let sec = sec.max(0.0);
    runtime.seek(sec)?;
    *runtime.position.lock().unwrap() = sec;
    let key = mpv::player_key(&collection_id, &item_id);
    if let Some(ps) = state.player_states.lock().unwrap().get_mut(&key) {
        ps.position = sec;
    }
    mpv::emit_player_state(&app, &state, &collection_id, &item_id);
    if runtime.is_video && is_stage_video(&state, &collection_id, &item_id) {
        let paused = *runtime.paused.lock().unwrap();
        sync_projector_video(&state, &collection_id, &runtime, sec, paused, true);
    }
    Ok(())
}

/// «Заглушить» сбрасывает активный трек сцены: останавливает его плеер,
/// выключает вывод на проекторах и очищает сцену. Отдельного состояния
/// «заглушено» больше нет, поэтому остановленный трек не остаётся активным
/// и не отображается в списке включённых треков.
#[tauri::command]
fn stage_set_blocked(
    app: AppHandle,
    state: State<AppState>,
    collection_id: String,
    blocked: bool,
) -> Result<(), String> {
    stage_set_blocked_impl(&app, &state, &collection_id, blocked)
}

fn stage_set_blocked_impl(
    app: &AppHandle,
    state: &AppState,
    collection_id: &str,
    blocked: bool,
) -> Result<(), String> {
    if blocked {
        return stage_stop_impl(app, state, collection_id);
    }
    // Снятие устаревшего флага заглушения (совместимость со старыми
    // вызовами reveal/resume): возвращаем сцену на проекторы, если она есть.
    let changed = {
        let mut stages = state.stages.lock().unwrap();
        match stages.get_mut(collection_id) {
            Some(stage) if stage.active && stage.blocked => {
                stage.blocked = false;
                true
            }
            _ => false,
        }
    };
    if !changed {
        return Ok(());
    }
    let master = stage_runtime(state, collection_id);
    set_active_collection(state, collection_id);
    update_projector_images(state, collection_id);
    if let Some(master) = master.filter(|runtime| runtime.is_video) {
        start_projector_video(state, collection_id, &master);
        let position = *master.position.lock().unwrap();
        let paused = *master.paused.lock().unwrap();
        sync_projector_video(state, collection_id, &master, position, paused, true);
    }
    mpv::emit_stage_state(app, state, collection_id);
    Ok(())
}

/// Совмещённое действие «Пауза + заглушить» теперь также сбрасывает активный
/// трек: пауза и заглушение — это остановка и очистка сцены.
#[tauri::command]
fn stage_pause_and_block(
    app: AppHandle,
    state: State<AppState>,
    collection_id: String,
) -> Result<(), String> {
    stage_stop_impl(&app, &state, &collection_id)
}

/// Снятие сцены (стоп) прекращает видео-вывод на проекторах и останавливает
/// только плеер трека сцены; остальные параллельные треки продолжают играть.
fn stage_stop_impl(app: &AppHandle, state: &AppState, collection_id: &str) -> Result<(), String> {
    let stage = stage_for(state, collection_id);
    let stage_item = stage
        .item_id
        .filter(|_| matches!(stage.kind.as_deref(), Some("audio") | Some("video")));
    stop_projector_video(state, collection_id, None);
    if let Some(item_id) = stage_item {
        mpv::stop_player(state, collection_id, &item_id);
        mpv::emit_player_state(app, state, collection_id, &item_id);
    }
    state.stages.lock().unwrap().insert(
        collection_id.to_string(),
        StageState {
            collection_id: Some(collection_id.to_string()),
            ..StageState::default()
        },
    );
    update_projector_images(state, collection_id);
    mpv::emit_stage_state(app, state, collection_id);
    Ok(())
}

#[tauri::command]
fn stage_close(
    app: AppHandle,
    state: State<AppState>,
    collection_id: String,
) -> Result<(), String> {
    stage_stop_impl(&app, &state, &collection_id)
}

// ---------------------------------------------------------------------------
// Audio / volume / fades
// ---------------------------------------------------------------------------

#[tauri::command]
fn player_set_track_volume(
    app: AppHandle,
    state: State<AppState>,
    collection_id: String,
    item_id: String,
    volume: f64,
) -> Result<f64, String> {
    let volume = volume.clamp(0.0, 2.0);
    {
        let mut map = state.collections.lock().unwrap();
        let col = map
            .get_mut(&collection_id)
            .ok_or_else(|| "collection not loaded".to_string())?;
        if let Some(it) = col.item_mut(&item_id) {
            it.volume = volume;
            col.updated_at = model::now_ms();
        }
    }
    let effective = current_effective(&state, &collection_id, &item_id);
    if let Some(rt) = get_runtime(&state, &collection_id, &item_id) {
        let _ = rt.apply_effective_volume(effective);
        update_state_volume(&app, &state, &collection_id, &item_id, effective);
    }
    Ok(effective)
}

#[tauri::command]
fn player_set_limiter(
    state: State<AppState>,
    collection_id: String,
    enabled: bool,
) -> Result<(), String> {
    {
        let mut map = state.collections.lock().unwrap();
        if !map.contains_key(&collection_id) {
            let dir = store::collection_dir(&state.data_dir, &collection_id);
            let loaded = store::read_collection_dir(&dir)?;
            map.insert(loaded.id.clone(), loaded);
        }
        let col = map
            .get_mut(&collection_id)
            .ok_or_else(|| "collection not loaded".to_string())?;
        col.limiter = enabled;
        col.updated_at = model::now_ms();
    }
    for rt in collection_runtimes(&state, &collection_id) {
        rt.apply_limiter(enabled)?;
    }
    Ok(())
}

#[tauri::command]
fn player_set_master_volume(
    app: AppHandle,
    state: State<AppState>,
    collection_id: String,
    volume: f64,
) -> Result<f64, String> {
    let volume = volume.clamp(0.0, 2.0);
    {
        let mut map = state.collections.lock().unwrap();
        let col = map
            .get_mut(&collection_id)
            .ok_or_else(|| "collection not loaded".to_string())?;
        col.master_volume = volume;
        col.updated_at = model::now_ms();
    }
    let runtimes = collection_runtimes(&state, &collection_id);
    let mut result = 0.0;
    for rt in runtimes {
        let effective = current_effective(&state, &collection_id, &rt.item_id);
        let _ = rt.apply_effective_volume(effective);
        update_state_volume(&app, &state, &collection_id, &rt.item_id, effective);
        result = effective;
    }
    Ok(result)
}

#[tauri::command]
fn player_fade(
    app: AppHandle,
    state: State<AppState>,
    collection_id: String,
    direction: String,
    pause_after: bool,
    block_after: Option<bool>,
    item_id: Option<String>,
) -> Result<(), String> {
    let runtime = match item_id.as_deref() {
        Some(item_id) => get_runtime(&state, &collection_id, item_id),
        None => stage_runtime(&state, &collection_id),
    };
    let Some(runtime) = runtime else {
        if block_after.unwrap_or(false) && direction == "out" {
            if item_id.is_none()
                || stage_for(&state, &collection_id).item_id.as_deref() == item_id.as_deref()
            {
                stage_set_blocked_impl(&app, &state, &collection_id, true)?;
            }
        }
        return Ok(());
    };
    let target_item = runtime.item_id.clone();
    let is_stage_item = {
        let st = stage_for(&state, &collection_id);
        st.active && st.item_id.as_deref() == Some(target_item.as_str())
    };
    let block_after = block_after.unwrap_or(false) && direction == "out" && is_stage_item;
    let mut target = *runtime.effective.lock().unwrap();
    let mut fade_id = runtime.fade_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let app2 = app.clone();
    let rt2 = runtime.clone();
    let direction2 = direction.clone();
    if direction == "in" {
        // Fade in трека сцены возвращает сцену на проекторы, если она была заглушена.
        if is_stage_item {
            stage_set_blocked_impl(&app, &state, &collection_id, false)?;
        }
        target = *rt2.effective.lock().unwrap();
        let _ = rt2.set_property("volume", json!(0.0));
        let was_paused = *rt2.paused.lock().unwrap();
        if was_paused {
            set_paused_state(&app, &state, &rt2, false, false);
        }
        fade_id = rt2.fade_gen.fetch_add(1, Ordering::SeqCst) + 1;
    }
    let cid = collection_id.clone();
    let iid = target_item.clone();
    let key = mpv::player_key(&cid, &iid);
    let block_after2 = block_after;
    std::thread::spawn(move || {
        let steps = 24usize;
        let delay = std::time::Duration::from_millis(28);
        let from = if direction2 == "in" { 0.0 } else { target };
        let to = if direction2 == "in" { target } else { 0.0 };
        for i in 1..=steps {
            if rt2.stop.load(Ordering::SeqCst) || rt2.fade_gen.load(Ordering::SeqCst) != fade_id {
                return;
            }
            let t = i as f64 / steps as f64;
            let eased = if direction2 == "in" {
                t * t
            } else {
                1.0 - (1.0 - t) * (1.0 - t)
            };
            let v = from + (to - from) * eased;
            let _ = rt2.set_property("volume", json!((v * 100.0).clamp(0.0, 200.0)));
            std::thread::sleep(delay);
        }
        if rt2.stop.load(Ordering::SeqCst) || rt2.fade_gen.load(Ordering::SeqCst) != fade_id {
            return;
        }
        if direction2 == "out" && pause_after {
            let st = app2.state::<AppState>();
            let same = st
                .players
                .lock()
                .unwrap()
                .get(&key)
                .map(|p| p.generation == rt2.generation)
                .unwrap_or(false);
            if same {
                set_paused_state(&app2, &st, &rt2, true, false);
                // Подтверждаем state паузы даже при гонке: в локальном
                // состоянии всегда остаётся restore-volume для следующего play.
                *rt2.paused.lock().unwrap() = true;
                if let Some(ps) = st.player_states.lock().unwrap().get_mut(&key) {
                    ps.paused = true;
                    ps.playing = false;
                }
                if let Some(stage) = st.stages.lock().unwrap().get_mut(&cid) {
                    if stage.item_id.as_deref() == Some(rt2.item_id.as_str()) {
                        stage.playing = false;
                    }
                }
                let _ = rt2.set_property("volume", json!((target * 100.0).clamp(0.0, 200.0)));
                // restore effective volume for the next resume
                *rt2.effective.lock().unwrap() = target;
                mpv::emit_player_state(&app2, &st, &cid, &iid);
                mpv::emit_stage_state(&app2, &st, &cid);
            }
        } else {
            let _ = rt2.set_property(
                "volume",
                json!((if direction2 == "in" { target } else { 0.0 }) * 100.0),
            );
        }
        if block_after2 {
            let st = app2.state::<AppState>();
            let _ = stage_set_blocked_impl(&app2, &st, &cid, true);
        }
    });
    Ok(())
}

#[tauri::command]
fn player_fade_pause_block(
    app: AppHandle,
    state: State<AppState>,
    collection_id: String,
    item_id: Option<String>,
) -> Result<(), String> {
    // Новая кнопка: плавное затухание, затем пауза + заглушение сцены.
    let runtime = match item_id.as_deref() {
        Some(item_id) => get_runtime(&state, &collection_id, item_id),
        None => stage_runtime(&state, &collection_id),
    };
    match runtime {
        Some(_) => player_fade(
            app,
            state,
            collection_id,
            "out".to_string(),
            true,
            Some(true),
            item_id,
        ),
        None => {
            // Если плеера нет, но сцена активна — просто заглушаем её.
            stage_set_blocked_impl(&app, &state, &collection_id, true)
        }
    }
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------

#[tauri::command]
fn open_workspace_window(app: AppHandle, collection_id: String) -> Result<(), String> {
    let label = format!("workspace-{}", collection_id);
    if let Some(win) = app.get_webview_window(&label) {
        let _ = win.show();
        let _ = win.set_focus();
        return Ok(());
    }
    let title = store::ensure_loaded(&app.state::<AppState>(), &collection_id)
        .map(|c| c.title)
        .unwrap_or_else(|_| "Media54".into());
    WebviewWindowBuilder::new(&app, &label, WebviewUrl::App("index.html".into()))
        .title(title)
        .inner_size(1100.0, 720.0)
        .min_inner_size(800.0, 500.0)
        .build()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn preview_set_always_on_top(app: AppHandle, enabled: bool) -> Result<bool, String> {
    let win = app
        .get_webview_window("preview")
        .ok_or_else(|| "Окно Preview не открыто".to_string())?;
    win.set_always_on_top(enabled).map_err(|e| e.to_string())?;
    Ok(enabled)
}

#[tauri::command]
fn preview_toggle(app: AppHandle) -> Result<bool, String> {
    if let Some(win) = app.get_webview_window("preview") {
        let visible = win.is_visible().unwrap_or(false);
        if visible {
            let _ = win.hide();
            return Ok(false);
        } else {
            let _ = win.show();
            let _ = win.set_focus();
            return Ok(true);
        }
    }
    WebviewWindowBuilder::new(&app, "preview", WebviewUrl::App("index.html".into()))
        .title("Media54 Preview")
        .inner_size(380.0, 250.0)
        .min_inner_size(240.0, 160.0)
        .always_on_top(true)
        .resizable(true)
        .build()
        .map_err(|e| e.to_string())?;
    Ok(true)
}

/// Открывает один экран проектора для указанной коллекции на выбранном
/// дисплее. Проекторы разных коллекций независимы; повторный вызов для той же
/// пары (коллекция, дисплей) фокусирует уже открытое окно.
#[tauri::command]
async fn open_projector_window(
    app: AppHandle,
    collection_id: String,
    index: usize,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        open_projector_window_impl(&app, &state, collection_id, index)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn open_projector_window_impl(
    app: &AppHandle,
    state: &AppState,
    collection_id: String,
    index: usize,
) -> Result<(), String> {
    let monitor = app
        .available_monitors()
        .map_err(|e| e.to_string())?
        .get(index)
        .cloned()
        .ok_or("Дисплей не найден")?;
    let name = monitor.name().cloned().unwrap_or_default();
    let position = monitor.position();
    let size = monitor.size();
    let geometry = (position.x, position.y, size.width, size.height);
    {
        let mut projectors = state.projectors.lock().unwrap();
        projectors.retain_mut(|projector| matches!(projector.child.try_wait(), Ok(None)));
        if let Some(projector) = projectors
            .iter_mut()
            .find(|projector| projector.collection_id == collection_id && projector.index == index)
        {
            if writeln!(projector.input, "{}", json!({"focus": true})).is_ok() {
                return Ok(());
            }
            projectors.retain(|projector| {
                !(projector.collection_id == collection_id && projector.index == index)
            });
        }
        projectors.push(open_projector_native(
            &app,
            collection_id.clone(),
            index,
            &name,
            geometry,
        )?);
    }
    update_projector_images(&state, &collection_id);
    let master = stage_runtime(&state, &collection_id);
    if let Some(master) = master.filter(|runtime| runtime.is_video) {
        start_projector_video(&state, &collection_id, &master);
        let position = *master.position.lock().unwrap();
        let paused = *master.paused.lock().unwrap();
        sync_projector_video(&state, &collection_id, &master, position, paused, true);
    }
    Ok(())
}

/// Проверяет наличие внешних утилит и Qt-helper'а для понятного баннера в UI.
#[tauri::command]
async fn check_runtime(app: AppHandle) -> Vec<String> {
    tauri::async_runtime::spawn_blocking(move || check_runtime_impl(&app))
        .await
        .unwrap_or_default()
}

fn check_runtime_impl(app: &AppHandle) -> Vec<String> {
    let mut missing = Vec::new();
    for (tool, flag) in [
        ("mpv", "--version"),
        ("ffmpeg", "-version"),
        ("ffprobe", "-version"),
        ("pdftoppm", "-v"),
        ("pdfinfo", "-v"),
    ] {
        let ok = hidden_command(runtime_binary(tool))
            .arg(flag)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok();
        if !ok {
            missing.push(tool.to_string());
        }
    }
    if !projector_helper_path(app).is_file() {
        missing.push(PROJECTOR_HELPER_NAME.to_string());
    }
    missing
}

/// Останавливает все master/проекторные mpv и закрывает Qt-окна при выходе.
fn shutdown(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        state.projectors.lock().unwrap().clear();
        mpv::stop_all_players(&state);
    }
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| PathBuf::from(".").join("media54-data"));
            fs::create_dir_all(&data_dir)?;
            fs::create_dir_all(store::collections_root(&data_dir))?;
            fs::create_dir_all(store::playlists_root(&data_dir))?;
            let migrated = store::migrate_legacy(app.handle(), &data_dir);
            let state = AppState::new(data_dir.clone());
            let initial = store::load_all_from_disk(&data_dir);
            *state.collections.lock().unwrap() = initial;
            let initial_playlists = store::load_all_playlists_from_disk(&data_dir);
            *state.playlists.lock().unwrap() = initial_playlists;
            app.manage(state);
            // Тяжёлые ffprobe/ffmpeg для legacy-коллекций не блокируют старт.
            for id in migrated {
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    media::repair_collection_assets(handle, id);
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            collections_list,
            collection_create,
            collection_load,
            collection_save,
            collection_rename,
            collection_delete,
            import_files,
            ensure_waveform,
            ensure_pdf_page,
            video_preview_frame,
            video_preview_audio_start,
            video_preview_audio_set_paused,
            video_preview_audio_seek,
            video_preview_audio_stop,
            export_item_media,
            collection_export_archive,
            collection_import_archive,
            collection_import_archive_into,
            list_monitors,
            stage_get,
            player_get_state,
            players_get_states,
            stage_show_item,
            player_play_item,
            player_pause_item,
            player_resume_item,
            player_seek_item,
            player_stop_item,
            stage_set_page,
            stage_pause,
            stage_resume,
            stage_resume_reveal,
            stage_seek,
            stage_set_blocked,
            stage_pause_and_block,
            stage_close,
            player_set_track_volume,
            player_set_master_volume,
            player_set_limiter,
            player_fade,
            player_fade_pause_block,
            open_workspace_window,
            preview_toggle,
            preview_set_always_on_top,
            open_projector_window,
            check_runtime,
            playlist::playlists_list,
            playlist::playlist_create,
            playlist::playlist_load,
            playlist::playlist_rename,
            playlist::playlist_delete,
            playlist_export_archive,
            playlist_import_archive,
            playlist_import_archive_into,
            playlist::playlist_add_tracks,
            playlist::playlist_remove_track,
            playlist::playlist_reorder,
            playlist::playlist_get_state,
            playlist::playlist_get_states,
            playlist::playlist_play,
            playlist::playlist_pause,
            playlist::playlist_stop,
            playlist::playlist_next,
            playlist::playlist_prev,
            playlist::playlist_fade_out_pause,
            playlist::playlist_set_bookmarks,
            playlist::playlist_seek
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                shutdown(app_handle);
            }
        });
}
