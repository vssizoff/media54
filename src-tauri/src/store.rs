//! Хранилище коллекций на диске.
//!
//! Данные приложения лежат в `app_data_dir()`:
//! `collections/<uuid>/collection.json` + подпапки `files/`, `thumbs/`,
//! `waveforms/`, `pages/`. Запись манифеста атомарная (tmp + fsync + rename).
//! Здесь же реализована одноразовая миграция старых коллекций Electron из
//! `~/.media54/<n>/collection.json` (без копирования больших файлов).

use crate::model::{Collection, CollectionSummary, Item, LoadResult, Playlist, Source};
use crate::AppState;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use tauri::{AppHandle, Emitter, Manager};

pub fn collections_root(data_dir: &Path) -> PathBuf {
    data_dir.join("collections")
}

pub fn collection_dir(data_dir: &Path, id: &str) -> PathBuf {
    collections_root(data_dir).join(id)
}

pub fn playlists_root(data_dir: &Path) -> PathBuf {
    data_dir.join("playlists")
}

pub fn playlist_dir(data_dir: &Path, id: &str) -> PathBuf {
    playlists_root(data_dir).join(id)
}

/// Записывает `playlists/<id>/playlist.json` (создаёт папку при необходимости).
pub fn write_playlist(data_dir: &Path, playlist: &Playlist) -> Result<(), String> {
    let dir = playlist_dir(data_dir, &playlist.id);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(playlist).map_err(|e| e.to_string())?;
    atomic_write(&dir.join("playlist.json"), &json).map_err(|e| e.to_string())
}

pub fn read_playlist_dir(dir: &Path) -> Result<Playlist, String> {
    let text = fs::read_to_string(dir.join("playlist.json")).map_err(|e| e.to_string())?;
    serde_json::from_str::<Playlist>(&text).map_err(|e| e.to_string())
}

/// Сканирует `playlists/` и возвращает все валидные плейлисты по id.
pub fn load_all_playlists_from_disk(data_dir: &Path) -> HashMap<String, Playlist> {
    let mut map = HashMap::new();
    let root = playlists_root(data_dir);
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if let Ok(playlist) = read_playlist_dir(&path) {
                map.insert(playlist.id.clone(), playlist);
            }
        }
    }
    map
}

/// Атомарно записывает текстовые данные: временный файл в той же папке,
/// `sync_all()` для сброса на диск и `rename()` поверх целевого файла.
pub fn atomic_write(path: &Path, data: &str) -> io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data.as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Записывает `collection.json` коллекции (создаёт папку при необходимости).
pub fn write_collection(data_dir: &Path, collection: &Collection) -> Result<PathBuf, String> {
    let dir = collection_dir(data_dir, &collection.id);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(collection).map_err(|e| e.to_string())?;
    atomic_write(&dir.join("collection.json"), &json).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// Читает и десериализует `collection.json` из папки коллекции.
pub fn read_collection_dir(dir: &Path) -> Result<Collection, String> {
    let text = fs::read_to_string(dir.join("collection.json")).map_err(|e| e.to_string())?;
    serde_json::from_str::<Collection>(&text).map_err(|e| e.to_string())
}

/// Сканирует `collections/` и возвращает все валидные коллекции по id.
pub fn load_all_from_disk(data_dir: &Path) -> HashMap<String, Collection> {
    let mut map = HashMap::new();
    let root = collections_root(data_dir);
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if let Ok(col) = read_collection_dir(&path) {
                map.insert(col.id.clone(), col);
            }
        }
    }
    map
}

pub fn ensure_loaded(state: &AppState, id: &str) -> Result<Collection, String> {
    let mut map = state.collections.lock().unwrap();
    if let Some(c) = map.get(id) {
        return Ok(c.clone());
    }
    let dir = collection_dir(&state.data_dir, id);
    let c = read_collection_dir(&dir)?;
    map.insert(c.id.clone(), c.clone());
    Ok(c)
}

pub fn load_with_missing(state: &AppState, id: &str) -> Result<LoadResult, String> {
    let collection = ensure_loaded(state, id)?;
    let dir = collection_dir(&state.data_dir, id);
    let mut missing = Vec::new();
    for item in &collection.items {
        if item.kind == "label" {
            continue;
        }
        let Some(src) = &item.source else { continue };
        let p = resolve_item_path(&dir, src);
        if !p.exists() {
            missing.push(item.id.clone());
        }
    }
    Ok(LoadResult {
        collection,
        dir: dir.to_string_lossy().to_string(),
        missing,
    })
}

pub fn resolve_item_path(dir: &Path, source: &Source) -> PathBuf {
    if source.kind == "reference" {
        PathBuf::from(&source.path)
    } else {
        dir.join(&source.path)
    }
}

pub fn file_url_to_path(url: &str) -> String {
    let mut s = url.strip_prefix("file://").unwrap_or(url).to_string();
    // percent-decode the subset that occurs in file URLs
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    if let Ok(decoded) = String::from_utf8(out) {
        s = decoded;
    }
    s
}

/// Формирует краткие карточки коллекций для Launcher-экрана
/// (название, число треков, до четырёх превью-миниатюр для мозаики).
pub fn list_summaries(app: &AppHandle, state: &AppState) -> Vec<CollectionSummary> {
    let collections = load_all_from_disk(&state.data_dir);
    {
        let mut map = state.collections.lock().unwrap();
        for (id, col) in &collections {
            map.entry(id.clone()).or_insert_with(|| col.clone());
        }
    }
    let mut list: Vec<CollectionSummary> = collections
        .values()
        .map(|col| {
            let dir = collection_dir(&state.data_dir, &col.id);
            let mut cover_thumbs = Vec::new();
            for item in &col.items {
                if let Some(thumb) = &item.thumb {
                    let p = dir.join(thumb);
                    if p.exists() {
                        allow_file(app, &p);
                        cover_thumbs.push(p.to_string_lossy().to_string());
                        if cover_thumbs.len() >= 4 {
                            break;
                        }
                    }
                }
            }
            let cover_thumb = cover_thumbs.first().cloned();
            CollectionSummary {
                id: col.id.clone(),
                title: col.title.clone(),
                item_count: col.items.len(),
                cover_thumb,
                cover_thumbs,
                updated_at: col.updated_at,
            }
        })
        .collect();
    list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    list
}

/// Разрешает WebView читать конкретный файл через asset protocol.
pub fn allow_file(app: &AppHandle, path: &Path) {
    let _ = app.asset_protocol_scope().allow_file(path);
}

/// Безопасный относительный путь внутри папки коллекции (без `..`/корней).
pub fn is_safe_relative(path: &str) -> bool {
    let p = Path::new(path);
    !path.is_empty()
        && !p.is_absolute()
        && p.components()
            .all(|component| matches!(component, Component::Normal(_)))
}

/// Удаляет скопированные файлы, превью, waveform и страницы PDF для
/// элементов, которых больше нет в коллекции. Reference-файлы не трогаем.
pub fn cleanup_removed_items(data_dir: &Path, old: &Collection, new: &Collection) {
    let dir = collection_dir(data_dir, &old.id);
    let new_ids: HashSet<&str> = new.items.iter().map(|item| item.id.as_str()).collect();
    let mut protected: HashSet<String> = HashSet::new();
    for item in &new.items {
        if let Some(src) = &item.source {
            if src.kind == "copy" {
                protected.insert(src.path.clone());
            }
        }
        if let Some(thumb) = &item.thumb {
            if !Path::new(thumb).is_absolute() {
                protected.insert(thumb.clone());
            }
        }
        if let Some(waveform) = &item.waveform {
            if !Path::new(waveform).is_absolute() {
                protected.insert(waveform.clone());
            }
        }
    }
    for item in &old.items {
        if new_ids.contains(item.id.as_str()) {
            continue;
        }
        if let Some(src) = &item.source {
            if src.kind == "copy" && is_safe_relative(&src.path) && !protected.contains(&src.path) {
                let _ = fs::remove_file(dir.join(&src.path));
            }
        }
        if let Some(thumb) = &item.thumb {
            if !Path::new(thumb).is_absolute()
                && is_safe_relative(thumb)
                && !protected.contains(thumb)
            {
                let _ = fs::remove_file(dir.join(thumb));
            }
        }
        if let Some(waveform) = &item.waveform {
            if !Path::new(waveform).is_absolute()
                && is_safe_relative(waveform)
                && !protected.contains(waveform)
            {
                let _ = fs::remove_file(dir.join(waveform));
            }
        }
        let pages = dir.join("pages").join(&item.id);
        if pages.is_dir() {
            let _ = fs::remove_dir_all(&pages);
        }
        let previews = dir.join("previews").join(&item.id);
        if previews.is_dir() {
            let _ = fs::remove_dir_all(&previews);
        }
    }
}

#[derive(serde::Deserialize)]
struct LegacyCollection {
    title: Option<String>,
    files: Option<Vec<LegacyItem>>,
}

#[derive(serde::Deserialize)]
struct LegacyItem {
    title: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    file: Option<String>,
    volume: Option<f64>,
    max: Option<u32>,
}

/// Import old Electron collections from ~/.media54/<n>/collection.json as v2,
/// referencing their existing files (no multi-GB copies). Возвращает id
/// созданных коллекций, чтобы вызывающий код поставил генерацию превью,
/// метаданных и waveform в фоновую очередь.
pub fn migrate_legacy(app: &AppHandle, data_dir: &Path) -> Vec<String> {
    let mut migrated = Vec::new();
    let marker = data_dir.join(".legacy-migrated");
    if marker.exists() {
        return migrated;
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from));
    let Some(home) = home else {
        return migrated;
    };
    let legacy_root = home.join(".media54");
    if !legacy_root.is_dir() {
        let _ = fs::create_dir_all(data_dir);
        let _ = fs::write(&marker, "1");
        return migrated;
    }
    let entries = match fs::read_dir(&legacy_root) {
        Ok(e) => e,
        Err(_) => return migrated,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let json_path = path.join("collection.json");
        let Ok(text) = fs::read_to_string(&json_path) else {
            continue;
        };
        let Ok(legacy) = serde_json::from_str::<LegacyCollection>(&text) else {
            continue;
        };
        if legacy.files.is_none() {
            continue;
        }
        let mut col = Collection::new(legacy.title.unwrap_or_else(|| "Коллекция".into()));
        for (idx, old) in legacy.files.unwrap_or_default().into_iter().enumerate() {
            let kind = old.kind.unwrap_or_else(|| "other".into());
            let title = old.title.unwrap_or_else(|| format!("Трек {}", idx + 1));
            if kind == "label" {
                col.items.push(Item {
                    id: uuid::Uuid::new_v4().to_string(),
                    kind: "label".into(),
                    title,
                    source: None,
                    volume: 1.0,
                    media: None,
                    thumb: None,
                    waveform: None,
                    pages: None,
                    bookmarks: Vec::new(),
                    trim_start: None,
                    trim_end: None,
                });
                continue;
            }
            let Some(file_url) = old.file else { continue };
            let abs = file_url_to_path(&file_url);
            let p = PathBuf::from(&abs);
            let src = Source {
                kind: "reference".into(),
                path: abs.clone(),
            };
            let mut item = Item {
                id: uuid::Uuid::new_v4().to_string(),
                kind: kind.clone(),
                title,
                source: Some(src),
                volume: old.volume.unwrap_or(1.0).clamp(0.0, 2.0),
                media: None,
                thumb: None,
                waveform: None,
                pages: if kind == "presentation" {
                    old.max.or(Some(1))
                } else {
                    None
                },
                bookmarks: Vec::new(),
                trim_start: None,
                trim_end: None,
            };
            if kind == "presentation" && p.is_dir() {
                // legacy rasterized PDF: pages are <dir>/1.png, 2.png...
                let first = p.join("1.png");
                if first.exists() {
                    item.thumb = Some(first.to_string_lossy().to_string());
                }
                // count pages if max missing
                if item.pages.unwrap_or(0) <= 1 {
                    let cnt = fs::read_dir(&p).map(|r| r.flatten().count()).unwrap_or(1) as u32;
                    item.pages = Some(cnt.max(1));
                }
            }
            col.items.push(item);
        }
        if write_collection(data_dir, &col).is_ok() {
            let _ = app.emit(
                "collection:changed",
                serde_json::json!({ "collectionId": col.id, "sourceWindow": null }),
            );
            migrated.push(col.id.clone());
        }
    }
    let _ = fs::write(&marker, "1");
    migrated
}
