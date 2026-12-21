//! Плейлисты — отдельная от коллекций сущность: список аудиотреков,
//! которые воспроизводятся по очереди и после последнего начинаются с начала.
//!
//! Данные лежат в `app_data_dir/playlists/<id>/playlist.json`. Для звука
//! используется тот же mpv-пайплайн, что и для коллекций, но с синтетическим
//! владельцем `playlist:<id>` в общих map-ах `players`/`player_states`, чтобы
//! не пересекаться с коллекциями. По окончании трека `mpv::poll_loop` вызывает
//! `on_track_end`, который запускает следующий трек (по кругу).

use crate::model::{Playlist, PlaylistState, PlaylistSummary, PlaylistTrack};
use crate::{media, mpv, store, AppState};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};

pub const OWNER_PREFIX: &str = "playlist:";

/// Синтетический id владельца плеера для плейлиста в map-ах mpv.
pub fn owner_id(playlist_id: &str) -> String {
    format!("{OWNER_PREFIX}{playlist_id}")
}

fn playlist_state_for(state: &AppState, playlist_id: &str) -> PlaylistState {
    state
        .playlist_states
        .lock()
        .unwrap()
        .get(playlist_id)
        .cloned()
        .unwrap_or_else(|| PlaylistState {
            playlist_id: playlist_id.to_string(),
            ..PlaylistState::default()
        })
}

fn emit_state(app: &AppHandle, state: &AppState, playlist_id: &str) {
    let ps = playlist_state_for(state, playlist_id);
    let _ = app.emit("playlist:state", &ps);
}

fn store_state(app: &AppHandle, state: &AppState, playlist_id: &str, ps: PlaylistState) {
    state
        .playlist_states
        .lock()
        .unwrap()
        .insert(playlist_id.to_string(), ps);
    emit_state(app, state, playlist_id);
}

fn ensure_loaded(state: &AppState, playlist_id: &str) -> Result<Playlist, String> {
    let mut map = state.playlists.lock().unwrap();
    if let Some(pl) = map.get(playlist_id) {
        return Ok(pl.clone());
    }
    let dir = store::playlist_dir(&state.data_dir, playlist_id);
    let pl = store::read_playlist_dir(&dir)?;
    map.insert(pl.id.clone(), pl.clone());
    Ok(pl)
}

fn save_playlist(app: &AppHandle, state: &AppState, playlist: &mut Playlist) -> Result<(), String> {
    playlist.updated_at = crate::model::now_ms();
    store::write_playlist(&state.data_dir, playlist)?;
    state
        .playlists
        .lock()
        .unwrap()
        .insert(playlist.id.clone(), playlist.clone());
    let _ = app.emit("playlist:changed", json!({ "playlistId": playlist.id }));
    let _ = app.emit("playlists:changed", json!({}));
    Ok(())
}

fn current_runtime(
    state: &AppState,
    playlist_id: &str,
    track_id: &str,
) -> Option<Arc<mpv::PlayerRuntime>> {
    crate::get_runtime(state, &owner_id(playlist_id), track_id)
}

/// Ставит/снимает паузу с конкретного трека плейлиста, обновляя состояние.
fn set_track_paused(
    app: &AppHandle,
    state: &AppState,
    playlist_id: &str,
    track_id: &str,
    paused: bool,
) {
    let owner = owner_id(playlist_id);
    if let Some(rt) = current_runtime(state, playlist_id, track_id) {
        let _ = rt.set_paused(paused);
        *rt.paused.lock().unwrap() = paused;
        if !paused {
            let effective = *rt.effective.lock().unwrap();
            let _ = rt.apply_effective_volume(effective);
        }
    }
    let key = mpv::player_key(&owner, track_id);
    if let Some(ps) = state.player_states.lock().unwrap().get_mut(&key) {
        ps.active = true;
        ps.paused = paused;
        ps.playing = !paused;
    }
    mpv::emit_player_state(app, state, &owner, track_id);
}

/// Останавливает текущий mpv плейлиста, не трогая другие плейлисты/коллекции.
fn stop_internal(app: &AppHandle, state: &AppState, playlist_id: &str) -> bool {
    let prev = playlist_state_for(state, playlist_id);
    let owner = owner_id(playlist_id);
    if let Some(track_id) = prev.track_id.clone() {
        mpv::stop_player(state, &owner, &track_id);
        mpv::emit_player_state(app, state, &owner, &track_id);
    }
    mpv::stop_collection_players(state, &owner);
    let was_active = prev.active || prev.playing;
    if was_active {
        store_state(
            app,
            state,
            playlist_id,
            PlaylistState {
                playlist_id: playlist_id.to_string(),
                active: false,
                track_id: None,
                index: None,
                position: 0.0,
                duration: 0.0,
                paused: true,
                playing: false,
            },
        );
    }
    was_active
}

/// Запускает трек плейлиста по индексу (по кругу).
fn play_index(
    app: &AppHandle,
    state: &AppState,
    playlist_id: &str,
    index: usize,
    start: f64,
) -> Result<(), String> {
    let playlist = ensure_loaded(state, playlist_id)?;
    if playlist.tracks.is_empty() {
        return Err("Плейлист пуст".into());
    }
    let len = playlist.tracks.len();
    let index = index % len;
    let track = playlist.tracks[index].clone();
    let path = PathBuf::from(&track.path);
    if !path.is_file() {
        return Err(format!("Файл не найден: {}", track.path));
    }
    store::allow_file(app, &path);

    let owner = owner_id(playlist_id);
    mpv::stop_collection_players(state, &owner);
    mpv::spawn_player(
        app,
        state,
        owner,
        track.id.clone(),
        false,
        true,
        path.to_string_lossy().to_string(),
        start.max(0.0),
        true,
        1.0,
        track.duration,
    )?;

    store_state(
        app,
        state,
        playlist_id,
        PlaylistState {
            playlist_id: playlist_id.to_string(),
            active: true,
            track_id: Some(track.id),
            index: Some(index),
            position: start.max(0.0),
            duration: track.duration,
            paused: false,
            playing: true,
        },
    );
    Ok(())
}

/// Вызывается из `mpv::poll_loop` при обновлении позиции, чтобы UI получал
/// актуальный прогресс воспроизведения плейлиста.
pub fn on_tick(
    app: &AppHandle,
    state: &AppState,
    playlist_id: &str,
    track_id: &str,
    position: f64,
    duration: f64,
    paused: bool,
) {
    let mut ps = {
        let map = state.playlist_states.lock().unwrap();
        let Some(ps) = map.get(playlist_id).cloned() else {
            return;
        };
        ps
    };
    if !ps.active || ps.track_id.as_deref() != Some(track_id) {
        return;
    }
    ps.position = position;
    if duration > 0.0 {
        ps.duration = duration;
    }
    ps.paused = paused;
    ps.playing = !paused;
    store_state(app, state, playlist_id, ps);
}

/// Вызывается из `mpv::poll_loop` при естественном окончании трека.
/// Запускает следующий трек, а после последнего — снова первый.
/// Возвращает true, если воспроизведение продолжено следующим треком.
pub fn on_track_end(app: &AppHandle, state: &AppState, playlist_id: &str, track_id: &str) -> bool {
    let ps = playlist_state_for(state, playlist_id);
    if !ps.active || ps.track_id.as_deref() != Some(track_id) {
        return false;
    }
    let Ok(playlist) = ensure_loaded(state, playlist_id) else {
        return false;
    };
    let len = playlist.tracks.len();
    if len == 0 {
        store_state(
            app,
            state,
            playlist_id,
            PlaylistState {
                playlist_id: playlist_id.to_string(),
                active: false,
                track_id: None,
                index: None,
                position: 0.0,
                duration: 0.0,
                paused: true,
                playing: false,
            },
        );
        return false;
    }
    let current = ps
        .index
        .filter(|&idx| idx < len)
        .or_else(|| playlist.track_index(track_id))
        .unwrap_or(0);
    // Пропускаем недоступные файлы; если все недоступны — останавливаемся.
    for offset in 1..=len {
        let next = (current + offset) % len;
        if play_index(app, state, playlist_id, next, 0.0).is_ok() {
            return true;
        }
    }
    store_state(
        app,
        state,
        playlist_id,
        PlaylistState {
            playlist_id: playlist_id.to_string(),
            active: false,
            track_id: None,
            index: None,
            position: 0.0,
            duration: 0.0,
            paused: true,
            playing: false,
        },
    );
    false
}

// ---------------------------------------------------------------------------
// Команды
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn playlists_list(state: State<AppState>) -> Vec<PlaylistSummary> {
    let playlists = store::load_all_playlists_from_disk(&state.data_dir);
    {
        let mut map = state.playlists.lock().unwrap();
        for (id, pl) in &playlists {
            map.entry(id.clone()).or_insert_with(|| pl.clone());
        }
    }
    let mut list: Vec<PlaylistSummary> = playlists
        .values()
        .map(|pl| PlaylistSummary {
            id: pl.id.clone(),
            title: pl.title.clone(),
            track_count: pl.tracks.len(),
            total_duration: pl.tracks.iter().map(|t| t.duration).sum(),
            updated_at: pl.updated_at,
        })
        .collect();
    list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    list
}

#[tauri::command]
pub fn playlist_create(
    app: AppHandle,
    state: State<AppState>,
    title: Option<String>,
) -> Result<Playlist, String> {
    let title = title
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "Новый плейлист".into());
    let mut playlist = Playlist::new(title);
    save_playlist(&app, &state, &mut playlist)?;
    Ok(playlist)
}

#[tauri::command]
pub fn playlist_load(state: State<AppState>, id: String) -> Result<Playlist, String> {
    ensure_loaded(&state, &id)
}

#[tauri::command]
pub fn playlist_rename(
    app: AppHandle,
    state: State<AppState>,
    id: String,
    title: String,
) -> Result<Playlist, String> {
    let title = title.trim().to_string();
    if title.is_empty() {
        return Err("Название плейлиста не может быть пустым".into());
    }
    let mut playlist = ensure_loaded(&state, &id)?;
    playlist.title = title;
    save_playlist(&app, &state, &mut playlist)?;
    Ok(playlist)
}

#[tauri::command]
pub fn playlist_delete(app: AppHandle, state: State<AppState>, id: String) -> Result<(), String> {
    stop_internal(&app, &state, &id);
    mpv::stop_collection_players(&state, &owner_id(&id));
    state.playlist_states.lock().unwrap().remove(&id);
    state.playlists.lock().unwrap().remove(&id);
    let dir = store::playlist_dir(&state.data_dir, &id);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
    }
    let _ = app.emit("playlist:deleted", json!({ "playlistId": id }));
    let _ = app.emit("playlists:changed", json!({}));
    Ok(())
}

#[tauri::command]
pub async fn playlist_add_tracks(
    app: AppHandle,
    playlist_id: String,
    paths: Vec<String>,
    insert_index: Option<usize>,
) -> Result<Playlist, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut playlist = ensure_loaded(&state, &playlist_id)?;
        let mut added_tracks = Vec::new();
        for raw in paths {
            let path = PathBuf::from(raw.trim());
            if !path.is_file() {
                continue;
            }
            if media::classify_ext(&path.to_string_lossy()) != "audio" {
                continue;
            }
            let duration = media::probe_media(&path).map(|m| m.duration).unwrap_or(0.0);
            let title = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Аудио".into());
            store::allow_file(&app, &path);
            added_tracks.push(PlaylistTrack {
                id: uuid::Uuid::new_v4().to_string(),
                title,
                path: path.to_string_lossy().to_string(),
                duration,
                bookmarks: Vec::new(),
            });
        }
        if added_tracks.is_empty() {
            return Err("Не выбрано ни одного аудиофайла".into());
        }
        let insert_at = insert_index
            .unwrap_or(playlist.tracks.len())
            .min(playlist.tracks.len());
        playlist.tracks.splice(insert_at..insert_at, added_tracks);
        save_playlist(&app, &state, &mut playlist)?;

        // Если сейчас играет трек плейлиста, обновляем его индекс после
        // вставки треков перед ним.
        let mut ps = playlist_state_for(&state, &playlist_id);
        if let Some(current_id) = ps.track_id.clone() {
            if let Some(idx) = playlist.track_index(&current_id) {
                if ps.index != Some(idx) {
                    ps.index = Some(idx);
                    store_state(&app, &state, &playlist_id, ps);
                }
            }
        }
        Ok(playlist)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn playlist_remove_track(
    app: AppHandle,
    state: State<AppState>,
    playlist_id: String,
    track_id: String,
) -> Result<Playlist, String> {
    let mut playlist = ensure_loaded(&state, &playlist_id)?;
    let Some(index) = playlist.track_index(&track_id) else {
        return Err("Трек не найден в плейлисте".into());
    };
    let ps = playlist_state_for(&state, &playlist_id);
    let was_current = ps.active && ps.track_id.as_deref() == Some(track_id.as_str());
    if was_current {
        stop_internal(&app, &state, &playlist_id);
    }
    playlist.tracks.remove(index);
    save_playlist(&app, &state, &mut playlist)?;

    if !was_current {
        // Если воспроизводимый трек остался, сдвигаем его индекс, если
        // удалённый стоял перед ним.
        let mut ps2 = playlist_state_for(&state, &playlist_id);
        if let Some(current_id) = ps2.track_id.clone() {
            if let Some(new_idx) = playlist.track_index(&current_id) {
                if ps2.index != Some(new_idx) {
                    ps2.index = Some(new_idx);
                    store_state(&app, &state, &playlist_id, ps2);
                }
            }
        }
    }
    Ok(playlist)
}

#[tauri::command]
pub fn playlist_reorder(
    app: AppHandle,
    state: State<AppState>,
    playlist_id: String,
    track_ids: Vec<String>,
) -> Result<Playlist, String> {
    let mut playlist = ensure_loaded(&state, &playlist_id)?;
    if track_ids.len() != playlist.tracks.len() {
        return Err("Некорректный порядок треков".into());
    }
    let mut by_id: HashMap<String, PlaylistTrack> = playlist
        .tracks
        .drain(..)
        .map(|t| (t.id.clone(), t))
        .collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut ordered = Vec::with_capacity(track_ids.len());
    for id in track_ids {
        if !seen.insert(id.clone()) {
            return Err("Некорректный порядок треков".into());
        }
        let Some(track) = by_id.remove(&id) else {
            return Err("Некорректный порядок треков".into());
        };
        ordered.push(track);
    }
    if !by_id.is_empty() {
        return Err("Некорректный порядок треков".into());
    }
    playlist.tracks = ordered;
    save_playlist(&app, &state, &mut playlist)?;

    let mut ps = playlist_state_for(&state, &playlist_id);
    if let Some(current_id) = ps.track_id.clone() {
        if let Some(idx) = playlist.track_index(&current_id) {
            if ps.index != Some(idx) {
                ps.index = Some(idx);
                store_state(&app, &state, &playlist_id, ps);
            }
        }
    }
    Ok(playlist)
}

#[tauri::command]
pub fn playlist_get_state(state: State<AppState>, playlist_id: String) -> PlaylistState {
    playlist_state_for(&state, &playlist_id)
}

#[tauri::command]
pub fn playlist_get_states(state: State<AppState>) -> Vec<PlaylistState> {
    state
        .playlist_states
        .lock()
        .unwrap()
        .values()
        .cloned()
        .collect()
}

#[tauri::command]
pub fn playlist_play(
    app: AppHandle,
    state: State<AppState>,
    playlist_id: String,
    track_id: Option<String>,
) -> Result<(), String> {
    if let Some(track_id) = track_id {
        let playlist = ensure_loaded(&state, &playlist_id)?;
        let index = playlist
            .track_index(&track_id)
            .ok_or_else(|| "Трек не найден в плейлисте".to_string())?;
        return play_index(&app, &state, &playlist_id, index, 0.0);
    }
    let ps = playlist_state_for(&state, &playlist_id);
    if ps.active {
        if ps.playing {
            return Ok(());
        }
        if let Some(track_id) = ps.track_id.clone() {
            if current_runtime(&state, &playlist_id, &track_id).is_some() {
                set_track_paused(&app, &state, &playlist_id, &track_id, false);
                let mut next = ps;
                next.paused = false;
                next.playing = true;
                store_state(&app, &state, &playlist_id, next);
                return Ok(());
            }
            if let Some(index) = ps.index {
                return play_index(&app, &state, &playlist_id, index, ps.position);
            }
        }
    }
    play_index(&app, &state, &playlist_id, 0, 0.0)
}

#[tauri::command]
pub fn playlist_pause(
    app: AppHandle,
    state: State<AppState>,
    playlist_id: String,
) -> Result<(), String> {
    let mut ps = playlist_state_for(&state, &playlist_id);
    if !ps.active || !ps.playing {
        return Ok(());
    }
    let Some(track_id) = ps.track_id.clone() else {
        return Ok(());
    };
    set_track_paused(&app, &state, &playlist_id, &track_id, true);
    ps.paused = true;
    ps.playing = false;
    store_state(&app, &state, &playlist_id, ps);
    Ok(())
}

#[tauri::command]
pub fn playlist_stop(
    app: AppHandle,
    state: State<AppState>,
    playlist_id: String,
) -> Result<(), String> {
    stop_internal(&app, &state, &playlist_id);
    Ok(())
}

#[tauri::command]
pub fn playlist_next(
    app: AppHandle,
    state: State<AppState>,
    playlist_id: String,
) -> Result<(), String> {
    let playlist = ensure_loaded(&state, &playlist_id)?;
    let len = playlist.tracks.len();
    if len == 0 {
        return Err("Плейлист пуст".into());
    }
    let ps = playlist_state_for(&state, &playlist_id);
    let current = ps.index.unwrap_or(0);
    play_index(&app, &state, &playlist_id, (current + 1) % len, 0.0)
}

#[tauri::command]
pub fn playlist_prev(
    app: AppHandle,
    state: State<AppState>,
    playlist_id: String,
) -> Result<(), String> {
    let playlist = ensure_loaded(&state, &playlist_id)?;
    let len = playlist.tracks.len();
    if len == 0 {
        return Err("Плейлист пуст".into());
    }
    let ps = playlist_state_for(&state, &playlist_id);
    let current = ps.index.unwrap_or(0);
    play_index(&app, &state, &playlist_id, (current + len - 1) % len, 0.0)
}

/// Плавно погасить звук текущего трека плейлиста и поставить на паузу.
#[tauri::command]
pub fn playlist_fade_out_pause(
    app: AppHandle,
    state: State<AppState>,
    playlist_id: String,
) -> Result<(), String> {
    let ps = playlist_state_for(&state, &playlist_id);
    if !ps.active {
        return Ok(());
    }
    let Some(track_id) = ps.track_id.clone() else {
        return Ok(());
    };
    let Some(rt) = current_runtime(&state, &playlist_id, &track_id) else {
        return Ok(());
    };
    if *rt.paused.lock().unwrap() {
        return Ok(());
    }
    let target = *rt.effective.lock().unwrap();
    let fade_id = rt.fade_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let app2 = app.clone();
    let rt2 = rt.clone();
    let pid = playlist_id;
    let iid = track_id;
    std::thread::spawn(move || {
        let steps = 24usize;
        let delay = std::time::Duration::from_millis(28);
        for i in 1..=steps {
            if rt2.stop.load(Ordering::SeqCst) || rt2.fade_gen.load(Ordering::SeqCst) != fade_id {
                return;
            }
            let t = i as f64 / steps as f64;
            let eased = 1.0 - (1.0 - t) * (1.0 - t);
            let v = target * (1.0 - eased);
            let _ = rt2.set_property("volume", json!((v * 100.0).clamp(0.0, 200.0)));
            std::thread::sleep(delay);
        }
        if rt2.stop.load(Ordering::SeqCst) || rt2.fade_gen.load(Ordering::SeqCst) != fade_id {
            return;
        }
        let st = app2.state::<AppState>();
        let owner = owner_id(&pid);
        let key = mpv::player_key(&owner, &iid);
        let same = st
            .players
            .lock()
            .unwrap()
            .get(&key)
            .map(|p| p.generation == rt2.generation)
            .unwrap_or(false);
        if !same {
            return;
        }
        let _ = rt2.set_property("volume", json!(0.0));
        set_track_paused(&app2, st.inner(), &pid, &iid, true);
        let mut ps2 = playlist_state_for(st.inner(), &pid);
        if ps2.track_id.as_deref() == Some(iid.as_str()) {
            ps2.paused = true;
            ps2.playing = false;
            store_state(&app2, st.inner(), &pid, ps2);
        }
        // Возвращаем целевую громкость для следующего resume (трек на паузе).
        let _ = rt2.apply_effective_volume(target);
    });
    Ok(())
}

#[tauri::command]
pub fn playlist_set_bookmarks(
    app: AppHandle,
    state: State<AppState>,
    playlist_id: String,
    track_id: String,
    bookmarks: Vec<f64>,
) -> Result<Playlist, String> {
    let mut playlist = ensure_loaded(&state, &playlist_id)?;
    let Some(track) = playlist.tracks.iter_mut().find(|t| t.id == track_id) else {
        return Err("Трек не найден в плейлисте".into());
    };
    let duration = track.duration;
    let mut cleaned: Vec<f64> = bookmarks
        .into_iter()
        .filter(|s| s.is_finite() && *s >= 0.0)
        .collect();
    if duration > 0.0 {
        cleaned.retain(|s| *s <= duration + 0.001);
    }
    cleaned.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    cleaned.dedup_by(|a, b| (*a - *b).abs() < 0.01);
    track.bookmarks = cleaned;
    save_playlist(&app, &state, &mut playlist)?;
    Ok(playlist)
}

#[tauri::command]
pub fn playlist_seek(
    app: AppHandle,
    state: State<AppState>,
    playlist_id: String,
    sec: f64,
) -> Result<(), String> {
    let ps = playlist_state_for(&state, &playlist_id);
    if !ps.active {
        return Ok(());
    }
    let Some(track_id) = ps.track_id.clone() else {
        return Ok(());
    };
    let Some(rt) = current_runtime(&state, &playlist_id, &track_id) else {
        return Ok(());
    };
    let sec = sec.max(0.0);
    rt.seek(sec)?;
    *rt.position.lock().unwrap() = sec;
    let owner = owner_id(&playlist_id);
    let key = mpv::player_key(&owner, &track_id);
    if let Some(pl_state) = state.player_states.lock().unwrap().get_mut(&key) {
        pl_state.position = sec;
    }
    mpv::emit_player_state(&app, &state, &owner, &track_id);
    let mut next = ps;
    next.position = sec;
    store_state(&app, &state, &playlist_id, next);
    Ok(())
}
