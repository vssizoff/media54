//! Экспорт и импорт коллекций в архивы `.m54.zip` и плейлистов в архивы
//! `.m54a.zip`.
//!
//! Формат архива: `manifest.json` (Collection v2, при включении reference-
//! файлов они переписываются в `copy` с путями `files/ref-<id>.<ext>`) плюс
//! каталоги `files/`, `thumbs/`, `waveforms/`, `pages/`. Импорт создаёт
//! коллекцию с новым UUID и безопасно распаковывает только известные папки
//! (защита от path traversal через `enclosed_name()` и белый список первых
//! компонентов). Прогресс сообщается событиями `archive:progress`.
//!
//! Кроме импорта «как новой сущности» поддерживается частичный экспорт
//! (только выбранные треки) и слияние архива с уже существующей коллекцией
//! или плейлистом: элементы получают новые id, а их файлы — новые имена,
//! поэтому конфликтов с уже лежащими в папке файлами нет.

use crate::model::{
    Collection, Item, MediaMeta, Playlist, PlaylistTrack, Source, CURRENT_VERSION,
};
use crate::store::{collection_dir, is_safe_relative, write_collection};
use crate::AppState;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use tauri::{AppHandle, Emitter};
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

fn emit_progress_raw(
    app: &AppHandle,
    collection_id: Option<&str>,
    playlist_id: Option<&str>,
    phase: &str,
    done: usize,
    total: usize,
    file: Option<&str>,
) {
    let _ = app.emit(
        "archive:progress",
        serde_json::json!({
            "collectionId": collection_id,
            "playlistId": playlist_id,
            "phase": phase,
            "done": done,
            "total": total,
            "file": file,
        }),
    );
}

fn emit_progress(
    app: &AppHandle,
    collection_id: Option<&str>,
    phase: &str,
    done: usize,
    total: usize,
    file: Option<&str>,
) {
    emit_progress_raw(app, collection_id, None, phase, done, total, file);
}

fn emit_playlist_progress(
    app: &AppHandle,
    playlist_id: &str,
    phase: &str,
    done: usize,
    total: usize,
    file: Option<&str>,
) {
    emit_progress_raw(app, None, Some(playlist_id), phase, done, total, file);
}

/// Относительные пути файлов, принадлежащих одному треку: источник `copy`,
/// превью, waveform и отрендеренные страницы PDF. Используется частичным
/// экспортом, чтобы не тащить в архив файлы невыбранных треков.
fn item_asset_paths(dir: &Path, item: &Item) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(src) = &item.source {
        if src.kind == "copy" && is_safe_relative(&src.path) {
            out.push(src.path.replace('\\', "/"));
        }
    }
    for rel in [item.thumb.as_deref(), item.waveform.as_deref()]
        .into_iter()
        .flatten()
    {
        if !Path::new(rel).is_absolute() && is_safe_relative(rel) {
            out.push(rel.replace('\\', "/"));
        }
    }
    let pages = dir.join("pages").join(&item.id);
    if pages.is_dir() {
        for entry in WalkDir::new(&pages).into_iter().filter_map(|e| e.ok()) {
            if !entry.file_type().is_file() {
                continue;
            }
            if let Ok(rel) = entry.path().strip_prefix(dir) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    out
}

/// Открывает zip и читает `manifest.json` как `serde_json::Value`.
fn open_archive(zip_path: &str) -> Result<(ZipArchive<File>, serde_json::Value), String> {
    let file = File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = ZipArchive::new(file).map_err(|e| e.to_string())?;
    let manifest_json = {
        let mut entry = archive
            .by_name("manifest.json")
            .map_err(|_| "в архиве нет manifest.json".to_string())?;
        let mut s = String::new();
        entry.read_to_string(&mut s).map_err(|e| e.to_string())?;
        s
    };
    let raw: serde_json::Value =
        serde_json::from_str(&manifest_json).map_err(|e| format!("manifest: {e}"))?;
    Ok((archive, raw))
}

/// Имена всех файлов архива с нормализованными разделителями.
fn archive_entry_names(archive: &ZipArchive<File>) -> HashSet<String> {
    archive
        .file_names()
        .map(|name| name.replace('\\', "/"))
        .collect()
}

fn is_playlist_manifest(raw: &serde_json::Value) -> bool {
    raw.get("tracks")
        .and_then(|value| value.as_array())
        .is_some()
}

/// Расширение относительного пути в нижнем регистре (с точкой) или пусто.
fn path_ext(path: &str) -> String {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| format!(".{}", s.to_lowercase()))
        .unwrap_or_default()
}

/// Экспортирует коллекцию в `.m54.zip`; `include_referenced` добавляет в архив
/// файлы, хранящиеся по абсолютным ссылкам (с переписыванием их в `copy`).
/// `item_ids` ограничивает экспорт выбранными треками (частичный экспорт).
pub fn export_archive_impl(
    app: &AppHandle,
    state: &AppState,
    collection_id: &str,
    dest: &str,
    include_referenced: bool,
    item_ids: Option<Vec<String>>,
) -> Result<String, String> {
    let (collection, dir) = {
        let collection = crate::store::ensure_loaded(state, collection_id)?;
        let dir = collection_dir(&state.data_dir, collection_id);
        (collection, dir)
    };
    let mut manifest = collection.clone();
    let selected: Option<HashSet<String>> =
        item_ids.map(|ids| ids.into_iter().collect::<HashSet<_>>());
    if let Some(selected) = &selected {
        manifest
            .items
            .retain(|item| selected.contains(&item.id));
        if manifest.items.is_empty() {
            return Err("Не выбрано ни одного трека для экспорта".into());
        }
        if manifest.items.len() < collection.items.len() {
            manifest.title = format!("{} — часть", collection.title);
        }
    }
    let mut referenced_to_add: Vec<(String, PathBuf)> = Vec::new();
    for item in &mut manifest.items {
        let Some(src) = item.source.as_mut() else {
            continue;
        };
        if src.kind == "reference" {
            if include_referenced {
                let abs = PathBuf::from(&src.path);
                if !abs.is_file() {
                    return Err(format!(
                        "Файл по ссылке не найден: {} ({})",
                        item.title, src.path
                    ));
                }
                let ext = abs
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|s| format!(".{}", s.to_lowercase()))
                    .unwrap_or_default();
                let rel = format!("files/ref-{}{}", item.id, ext);
                referenced_to_add.push((rel.clone(), abs));
                src.kind = "copy".into();
                src.path = rel;
            }
        }
    }
    // При частичном экспорте в архив попадают только файлы выбранных треков.
    let allowed: Option<HashSet<String>> = selected.as_ref().map(|_| {
        manifest
            .items
            .iter()
            .flat_map(|item| item_asset_paths(&dir, item))
            .collect()
    });
    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    for sub in ["files", "thumbs", "waveforms", "pages"] {
        let base = dir.join(sub);
        if !base.exists() {
            continue;
        }
        for entry in WalkDir::new(&base).into_iter().filter_map(|e| e.ok()) {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            let rel = path
                .strip_prefix(&dir)
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            if allowed.as_ref().is_some_and(|set| !set.contains(&rel)) {
                continue;
            }
            entries.push((rel, path.to_path_buf()));
        }
    }
    let manifest_json = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    if let Some(parent) = Path::new(dest).parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let total = entries.len() + referenced_to_add.len() + 1;
    let mut done = 0usize;
    let file = File::create(dest).map_err(|e| e.to_string())?;
    let mut zip = ZipWriter::new(file);
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    zip.start_file("manifest.json", deflated)
        .map_err(|e| e.to_string())?;
    zip.write_all(manifest_json.as_bytes())
        .map_err(|e| e.to_string())?;
    done += 1;
    emit_progress(
        app,
        Some(collection_id),
        "export",
        done,
        total,
        Some("manifest.json"),
    );

    for (rel, path) in entries {
        zip.start_file(&rel, stored).map_err(|e| e.to_string())?;
        let mut f = File::open(&path).map_err(|e| e.to_string())?;
        std::io::copy(&mut f, &mut zip).map_err(|e| e.to_string())?;
        done += 1;
        emit_progress(app, Some(collection_id), "export", done, total, Some(&rel));
    }
    for (rel, abs) in referenced_to_add {
        zip.start_file(&rel, stored).map_err(|e| e.to_string())?;
        let mut f = File::open(&abs).map_err(|e| e.to_string())?;
        std::io::copy(&mut f, &mut zip).map_err(|e| e.to_string())?;
        done += 1;
        emit_progress(app, Some(collection_id), "export", done, total, Some(&rel));
    }
    zip.finish().map_err(|e| e.to_string())?;
    crate::store::allow_file(app, Path::new(dest));
    Ok(dest.to_string())
}

/// Экспортирует плейлист в `.m54a.zip`: `manifest.json` — плейлист с
/// переписанными на `files/<id>/<имя>` путями, рядом копии аудиофайлов.
/// `track_ids` ограничивает экспорт выбранными треками (частичный экспорт).
pub fn export_playlist_archive_impl(
    app: &AppHandle,
    state: &AppState,
    playlist_id: &str,
    dest: &str,
    track_ids: Option<Vec<String>>,
) -> Result<String, String> {
    let mut manifest: Playlist = {
        let cached = state.playlists.lock().unwrap().get(playlist_id).cloned();
        match cached {
            Some(pl) => pl,
            None => {
                let dir = crate::store::playlist_dir(&state.data_dir, playlist_id);
                crate::store::read_playlist_dir(&dir)?
            }
        }
    };
    if let Some(ids) = track_ids {
        let selected: HashSet<String> = ids.into_iter().collect();
        let total_before = manifest.tracks.len();
        manifest.tracks.retain(|track| selected.contains(&track.id));
        if manifest.tracks.is_empty() {
            return Err("Не выбрано ни одного трека для экспорта".into());
        }
        if manifest.tracks.len() < total_before {
            manifest.title = format!("{} — часть", manifest.title);
        }
    }
    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    for track in &mut manifest.tracks {
        let abs = PathBuf::from(&track.path);
        if !abs.is_file() {
            return Err(format!("Файл не найден: {} ({})", track.title, track.path));
        }
        let ext = abs
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| format!(".{}", s.to_lowercase()))
            .unwrap_or_default();
        // Сохраняем исходное имя файла: папка с id трека исключает коллизии,
        // а после импорта в UI остаётся прежнее имя аудиофайла.
        let file_name = abs
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| {
                n.chars()
                    .map(|c| if matches!(c, '/' | '\\' | '\0') { '_' } else { c })
                    .collect::<String>()
            })
            .filter(|n| !n.is_empty() && n != "." && n != "..")
            .unwrap_or_else(|| format!("track-{}{}", track.id, ext));
        let rel = format!("files/{}/{}", track.id, file_name);
        entries.push((rel.clone(), abs));
        track.path = rel;
    }
    let manifest_json = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    if let Some(parent) = Path::new(dest).parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let total = entries.len() + 1;
    let mut done = 0usize;
    let file = File::create(dest).map_err(|e| e.to_string())?;
    let mut zip = ZipWriter::new(file);
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    zip.start_file("manifest.json", deflated)
        .map_err(|e| e.to_string())?;
    zip.write_all(manifest_json.as_bytes())
        .map_err(|e| e.to_string())?;
    done += 1;
    emit_playlist_progress(app, playlist_id, "export", done, total, Some("manifest.json"));

    for (rel, path) in entries {
        zip.start_file(&rel, stored).map_err(|e| e.to_string())?;
        let mut f = File::open(&path).map_err(|e| e.to_string())?;
        std::io::copy(&mut f, &mut zip).map_err(|e| e.to_string())?;
        done += 1;
        emit_playlist_progress(app, playlist_id, "export", done, total, Some(&rel));
    }
    zip.finish().map_err(|e| e.to_string())?;
    crate::store::allow_file(app, Path::new(dest));
    Ok(dest.to_string())
}

/// Импортирует `.m54a.zip` как новый плейлист (новый UUID), распаковывая
/// аудио из `files/` внутрь папки плейлиста и переписывая пути треков.
pub fn import_playlist_archive_impl(
    app: &AppHandle,
    state: &AppState,
    zip_path: &str,
) -> Result<Playlist, String> {
    let file = File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = ZipArchive::new(file).map_err(|e| e.to_string())?;
    let manifest_json = {
        let mut entry = archive
            .by_name("manifest.json")
            .map_err(|_| "в архиве нет manifest.json".to_string())?;
        let mut s = String::new();
        entry.read_to_string(&mut s).map_err(|e| e.to_string())?;
        s
    };
    let raw: serde_json::Value =
        serde_json::from_str(&manifest_json).map_err(|e| format!("manifest: {e}"))?;
    let version = raw
        .get("version")
        .and_then(|value| value.as_u64())
        .unwrap_or(1) as u32;
    if version > 1 {
        return Err(format!(
            "Версия архива плейлиста {version} новее поддерживаемой (1)"
        ));
    }
    let mut playlist: Playlist =
        serde_json::from_value(raw).map_err(|e| format!("manifest: {e}"))?;
    playlist.version = 1;
    for track in &playlist.tracks {
        let first_is_files = Path::new(&track.path)
            .components()
            .next()
            .map(|c| c.as_os_str() == "files")
            .unwrap_or(false);
        if !is_safe_relative(&track.path) || !first_is_files {
            return Err(format!("Некорректный путь в manifest: {}", track.path));
        }
    }
    let now = crate::model::now_ms();
    playlist.id = uuid::Uuid::new_v4().to_string();
    playlist.created_at = now;
    playlist.updated_at = now;
    if playlist.title.trim().is_empty() {
        playlist.title = "Импортированный плейлист".into();
    }
    let mut seen_ids = std::collections::HashSet::new();
    for track in &mut playlist.tracks {
        if track.id.trim().is_empty() || !seen_ids.insert(track.id.clone()) {
            track.id = uuid::Uuid::new_v4().to_string();
            seen_ids.insert(track.id.clone());
        }
    }

    let dir = crate::store::playlist_dir(&state.data_dir, &playlist.id);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let total = archive.len();
    let mut done = 0usize;
    emit_playlist_progress(app, &playlist.id, "import", done, total, None);
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(enclosed) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            done += 1;
            emit_playlist_progress(app, &playlist.id, "import", done, total, None);
            continue;
        };
        if enclosed == Path::new("manifest.json") {
            done += 1;
            emit_playlist_progress(
                app,
                &playlist.id,
                "import",
                done,
                total,
                Some("manifest.json"),
            );
            continue;
        }
        let first = enclosed
            .components()
            .next()
            .and_then(|c| c.as_os_str().to_str())
            .unwrap_or("");
        if first != "files" {
            done += 1;
            emit_playlist_progress(app, &playlist.id, "import", done, total, None);
            continue;
        }
        let rel = enclosed.to_string_lossy().replace('\\', "/");
        let out = dir.join(&enclosed);
        if entry.is_dir() {
            done += 1;
            emit_playlist_progress(app, &playlist.id, "import", done, total, Some(&rel));
            continue;
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut f = File::create(&out).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut f).map_err(|e| e.to_string())?;
        crate::store::allow_file(app, &out);
        done += 1;
        emit_playlist_progress(app, &playlist.id, "import", done, total, Some(&rel));
    }

    for track in &mut playlist.tracks {
        let out = dir.join(&track.path);
        if !out.is_file() {
            let _ = fs::remove_dir_all(&dir);
            return Err(format!("В архиве отсутствует аудиофайл: {}", track.path));
        }
        crate::store::allow_file(app, &out);
        track.path = out.to_string_lossy().to_string();
    }

    crate::store::write_playlist(&state.data_dir, &playlist)?;
    state
        .playlists
        .lock()
        .unwrap()
        .insert(playlist.id.clone(), playlist.clone());
    let _ = app.emit(
        "playlist:changed",
        serde_json::json!({ "playlistId": playlist.id }),
    );
    let _ = app.emit("playlists:changed", serde_json::json!({}));
    Ok(playlist)
}

/// Импортирует `.m54.zip` как новую коллекцию (новый UUID) и возвращает её.
pub fn import_archive_impl(
    app: &AppHandle,
    state: &AppState,
    zip_path: &str,
) -> Result<Collection, String> {
    let file = File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = ZipArchive::new(file).map_err(|e| e.to_string())?;
    let manifest_json = {
        let mut entry = archive
            .by_name("manifest.json")
            .map_err(|_| "в архиве нет manifest.json".to_string())?;
        let mut s = String::new();
        entry.read_to_string(&mut s).map_err(|e| e.to_string())?;
        s
    };
    let raw: serde_json::Value =
        serde_json::from_str(&manifest_json).map_err(|e| format!("manifest: {e}"))?;
    let version = raw
        .get("version")
        .and_then(|value| value.as_u64())
        .unwrap_or(CURRENT_VERSION as u64) as u32;
    if version > CURRENT_VERSION {
        return Err(format!(
            "Версия архива {version} новее поддерживаемой ({CURRENT_VERSION})"
        ));
    }
    let mut collection: Collection =
        serde_json::from_value(raw).map_err(|e| format!("manifest: {e}"))?;
    collection.version = CURRENT_VERSION;
    // Не доверяем путям из manifest: copy-пути должны быть относительными
    // и не содержать `..`/корней, иначе импорт мог бы ссылаться за пределы
    // папки коллекции.
    for item in &collection.items {
        if let Some(src) = &item.source {
            if src.kind == "copy" {
                let invalid = !is_safe_relative(&src.path)
                    || Path::new(&src.path)
                        .components()
                        .any(|c| matches!(c, Component::ParentDir | Component::RootDir));
                if invalid {
                    return Err(format!("Некорректный путь в manifest: {}", src.path));
                }
            }
        }
    }
    collection.id = uuid::Uuid::new_v4().to_string();
    collection.updated_at = crate::model::now_ms();
    let dir = collection_dir(&state.data_dir, &collection.id);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    let total = archive.len();
    let mut done = 0usize;
    emit_progress(app, Some(&collection.id), "import", done, total, None);
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(enclosed) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            done += 1;
            emit_progress(app, Some(&collection.id), "import", done, total, None);
            continue;
        };
        if enclosed == Path::new("manifest.json") {
            done += 1;
            emit_progress(
                app,
                Some(&collection.id),
                "import",
                done,
                total,
                Some("manifest.json"),
            );
            continue;
        }
        // only known collection-relative folders are extracted
        let first = enclosed
            .components()
            .next()
            .and_then(|c| c.as_os_str().to_str())
            .unwrap_or("");
        if !matches!(first, "files" | "thumbs" | "waveforms" | "pages") {
            done += 1;
            emit_progress(app, Some(&collection.id), "import", done, total, None);
            continue;
        }
        let rel = enclosed.to_string_lossy().replace('\\', "/");
        let out = dir.join(&enclosed);
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if entry.is_dir() {
            done += 1;
            emit_progress(app, Some(&collection.id), "import", done, total, Some(&rel));
            continue;
        }
        let mut f = File::create(&out).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut f).map_err(|e| e.to_string())?;
        crate::store::allow_file(app, &out);
        done += 1;
        emit_progress(app, Some(&collection.id), "import", done, total, Some(&rel));
    }

    // restore in-memory/disk collection
    write_collection(&state.data_dir, &collection)?;
    state
        .collections
        .lock()
        .unwrap()
        .insert(collection.id.clone(), collection.clone());
    let _ = app.emit(
        "collection:changed",
        serde_json::json!({ "collectionId": collection.id, "sourceWindow": null }),
    );
    // Недостающие превью/waveform/метаданные догенерируем в фоне, чтобы не
    // задерживать возврат из импорта.
    let repair_app = app.clone();
    let repair_id = collection.id.clone();
    std::thread::spawn(move || {
        crate::media::repair_collection_assets(repair_app, repair_id);
    });
    Ok(collection)
}

/// Добавляет треки из архива `.m54.zip` или `.m54a.zip` в существующую
/// коллекцию. Новые элементы получают свежие id, а их файлы — новые имена в
/// папке коллекции, поэтому конфликтов с уже имеющимися файлами нет.
/// Возвращает число добавленных треков.
pub fn import_archive_into_collection_impl(
    app: &AppHandle,
    state: &AppState,
    collection_id: &str,
    zip_path: &str,
) -> Result<usize, String> {
    let (mut archive, raw) = open_archive(zip_path)?;
    let names = archive_entry_names(&archive);
    let mut collection = crate::store::ensure_loaded(state, collection_id)?;
    let dir = collection_dir(&state.data_dir, collection_id);
    fs::create_dir_all(dir.join("files")).map_err(|e| e.to_string())?;
    fs::create_dir_all(dir.join("thumbs")).map_err(|e| e.to_string())?;

    let mut new_items: Vec<Item> = Vec::new();
    let mut file_map: HashMap<String, String> = HashMap::new();
    let mut page_remap: Vec<(String, String)> = Vec::new();

    if is_playlist_manifest(&raw) {
        let playlist: Playlist =
            serde_json::from_value(raw).map_err(|e| format!("manifest: {e}"))?;
        for track in playlist.tracks {
            let first_is_files = Path::new(&track.path)
                .components()
                .next()
                .map(|c| c.as_os_str() == "files")
                .unwrap_or(false);
            if !is_safe_relative(&track.path) || !first_is_files {
                return Err(format!("Некорректный путь в manifest: {}", track.path));
            }
            let rel = track.path.replace('\\', "/");
            if !names.contains(&rel) {
                return Err(format!("В архиве отсутствует аудиофайл: {}", track.path));
            }
            let new_id = uuid::Uuid::new_v4().to_string();
            let target = format!("files/{}{}", new_id, path_ext(&rel));
            file_map.insert(rel, target.clone());
            let kind = crate::media::classify_ext(&track.path);
            new_items.push(Item {
                id: new_id,
                kind: if kind == "other" { "audio".into() } else { kind },
                title: track.title,
                source: Some(Source {
                    kind: "copy".into(),
                    path: target,
                }),
                volume: 1.0,
                media: Some(MediaMeta {
                    duration: track.duration,
                    ..Default::default()
                }),
                thumb: None,
                waveform: None,
                pages: None,
                bookmarks: track.bookmarks,
                trim_start: None,
                trim_end: None,
            });
        }
    } else {
        let version = raw
            .get("version")
            .and_then(|value| value.as_u64())
            .unwrap_or(CURRENT_VERSION as u64) as u32;
        if version > CURRENT_VERSION {
            return Err(format!(
                "Версия архива {version} новее поддерживаемой ({CURRENT_VERSION})"
            ));
        }
        let source: Collection =
            serde_json::from_value(raw).map_err(|e| format!("manifest: {e}"))?;
        for item in source.items {
            if let Some(src) = &item.source {
                if src.kind == "copy" {
                    let invalid = !is_safe_relative(&src.path)
                        || Path::new(&src.path)
                            .components()
                            .any(|c| matches!(c, Component::ParentDir | Component::RootDir));
                    if invalid {
                        return Err(format!("Некорректный путь в manifest: {}", src.path));
                    }
                }
            }
            let old_id = item.id.clone();
            let new_id = uuid::Uuid::new_v4().to_string();
            let mut new_item = item;
            new_item.id = new_id.clone();
            if let Some(src) = new_item.source.as_mut() {
                if src.kind == "copy" {
                    let rel = src.path.replace('\\', "/");
                    if !names.contains(&rel) {
                        return Err(format!("В архиве отсутствует файл: {}", src.path));
                    }
                    let target = format!("files/{}{}", new_id, path_ext(&rel));
                    file_map.insert(rel, target.clone());
                    src.path = target;
                }
            }
            if let Some(thumb) = new_item.thumb.clone() {
                if Path::new(&thumb).is_absolute() {
                    new_item.thumb = None;
                } else {
                    let rel = thumb.replace('\\', "/");
                    if names.contains(&rel) {
                        let target = format!("thumbs/{}{}", new_id, path_ext(&rel));
                        file_map.insert(rel, target.clone());
                        new_item.thumb = Some(target);
                    } else {
                        new_item.thumb = None;
                    }
                }
            }
            if let Some(waveform) = new_item.waveform.clone() {
                if Path::new(&waveform).is_absolute() {
                    new_item.waveform = None;
                } else {
                    let rel = waveform.replace('\\', "/");
                    if names.contains(&rel) {
                        let target = format!("waveforms/{}{}", new_id, path_ext(&rel));
                        file_map.insert(rel, target.clone());
                        new_item.waveform = Some(target);
                    } else {
                        new_item.waveform = None;
                    }
                }
            }
            page_remap.push((old_id, new_id));
            new_items.push(new_item);
        }
    }

    if new_items.is_empty() {
        return Err("В архиве нет треков для добавления".into());
    }

    let total = archive.len();
    let mut done = 0usize;
    emit_progress(app, Some(collection_id), "import", done, total, None);
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(enclosed) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            done += 1;
            emit_progress(app, Some(collection_id), "import", done, total, None);
            continue;
        };
        let rel = enclosed.to_string_lossy().replace('\\', "/");
        if rel == "manifest.json" {
            done += 1;
            emit_progress(
                app,
                Some(collection_id),
                "import",
                done,
                total,
                Some("manifest.json"),
            );
            continue;
        }
        let target = if let Some(target) = file_map.get(&rel) {
            Some(target.clone())
        } else {
            page_remap.iter().find_map(|(old_id, new_id)| {
                let prefix = format!("pages/{old_id}");
                if rel == prefix {
                    Some(format!("pages/{new_id}"))
                } else if let Some(rest) = rel.strip_prefix(&format!("{prefix}/")) {
                    Some(format!("pages/{new_id}/{rest}"))
                } else {
                    None
                }
            })
        };
        let Some(target) = target else {
            done += 1;
            emit_progress(app, Some(collection_id), "import", done, total, None);
            continue;
        };
        let out = dir.join(&target);
        if entry.is_dir() {
            done += 1;
            emit_progress(
                app,
                Some(collection_id),
                "import",
                done,
                total,
                Some(&target),
            );
            continue;
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut f = File::create(&out).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut f).map_err(|e| e.to_string())?;
        crate::store::allow_file(app, &out);
        done += 1;
        emit_progress(
            app,
            Some(collection_id),
            "import",
            done,
            total,
            Some(&target),
        );
    }

    let added = new_items.len();
    collection.items.extend(new_items);
    collection.updated_at = crate::model::now_ms();
    write_collection(&state.data_dir, &collection)?;
    state
        .collections
        .lock()
        .unwrap()
        .insert(collection.id.clone(), collection.clone());
    let _ = app.emit(
        "collection:changed",
        serde_json::json!({ "collectionId": collection.id, "sourceWindow": null }),
    );
    let _ = app.emit("collections:changed", serde_json::json!({}));
    // Недостающие превью/waveform/метаданные догенерируем в фоне.
    let repair_app = app.clone();
    let repair_id = collection.id.clone();
    std::thread::spawn(move || {
        crate::media::repair_collection_assets(repair_app, repair_id);
    });
    Ok(added)
}

/// Добавляет треки из архива `.m54a.zip` (или аудиотреки из `.m54.zip`) в
/// существующий плейлист. Возвращает обновлённый плейлист.
pub fn import_archive_into_playlist_impl(
    app: &AppHandle,
    state: &AppState,
    playlist_id: &str,
    zip_path: &str,
    insert_index: Option<usize>,
) -> Result<Playlist, String> {
    let (mut archive, raw) = open_archive(zip_path)?;
    let names = archive_entry_names(&archive);
    let mut playlist = {
        let cached = state.playlists.lock().unwrap().get(playlist_id).cloned();
        match cached {
            Some(pl) => pl,
            None => {
                let dir = crate::store::playlist_dir(&state.data_dir, playlist_id);
                crate::store::read_playlist_dir(&dir)?
            }
        }
    };
    let dir = crate::store::playlist_dir(&state.data_dir, playlist_id);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    let mut added: Vec<PlaylistTrack> = Vec::new();
    let mut file_map: HashMap<String, String> = HashMap::new();

    if is_playlist_manifest(&raw) {
        let source: Playlist =
            serde_json::from_value(raw).map_err(|e| format!("manifest: {e}"))?;
        for track in source.tracks {
            let first_is_files = Path::new(&track.path)
                .components()
                .next()
                .map(|c| c.as_os_str() == "files")
                .unwrap_or(false);
            if !is_safe_relative(&track.path) || !first_is_files {
                return Err(format!("Некорректный путь в manifest: {}", track.path));
            }
            let rel = track.path.replace('\\', "/");
            if !names.contains(&rel) {
                return Err(format!("В архиве отсутствует аудиофайл: {}", track.path));
            }
            let new_id = uuid::Uuid::new_v4().to_string();
            let file_name = Path::new(&rel)
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| {
                    n.chars()
                        .map(|c| if matches!(c, '/' | '\\' | '\0') { '_' } else { c })
                        .collect::<String>()
                })
                .filter(|n| !n.is_empty() && n != "." && n != "..")
                .unwrap_or_else(|| format!("track{}{}", new_id, path_ext(&rel)));
            let target_rel = format!("files/{}/{}", new_id, file_name);
            file_map.insert(rel, target_rel.clone());
            added.push(PlaylistTrack {
                id: new_id,
                title: track.title,
                path: dir.join(&target_rel).to_string_lossy().to_string(),
                duration: track.duration,
                bookmarks: track.bookmarks,
            });
        }
    } else {
        let version = raw
            .get("version")
            .and_then(|value| value.as_u64())
            .unwrap_or(CURRENT_VERSION as u64) as u32;
        if version > CURRENT_VERSION {
            return Err(format!(
                "Версия архива {version} новее поддерживаемой ({CURRENT_VERSION})"
            ));
        }
        let source: Collection =
            serde_json::from_value(raw).map_err(|e| format!("manifest: {e}"))?;
        for item in source.items {
            if item.kind != "audio" {
                continue;
            }
            let Some(src) = item.source else { continue };
            let new_id = uuid::Uuid::new_v4().to_string();
            let duration = item.media.as_ref().map(|m| m.duration).unwrap_or(0.0);
            if src.kind == "reference" {
                let abs = PathBuf::from(&src.path);
                if !abs.is_file() {
                    continue;
                }
                crate::store::allow_file(app, &abs);
                added.push(PlaylistTrack {
                    id: new_id,
                    title: item.title,
                    path: abs.to_string_lossy().to_string(),
                    duration,
                    bookmarks: item.bookmarks,
                });
            } else {
                let invalid = !is_safe_relative(&src.path)
                    || Path::new(&src.path)
                        .components()
                        .any(|c| matches!(c, Component::ParentDir | Component::RootDir));
                if invalid {
                    return Err(format!("Некорректный путь в manifest: {}", src.path));
                }
                let rel = src.path.replace('\\', "/");
                if !names.contains(&rel) {
                    return Err(format!("В архиве отсутствует аудиофайл: {}", src.path));
                }
                let target_rel = format!("files/{}{}", new_id, path_ext(&rel));
                file_map.insert(rel, target_rel.clone());
                added.push(PlaylistTrack {
                    id: new_id,
                    title: item.title,
                    path: dir.join(&target_rel).to_string_lossy().to_string(),
                    duration,
                    bookmarks: item.bookmarks,
                });
            }
        }
        if added.is_empty() {
            return Err("В архиве коллекции нет аудиотреков".into());
        }
    }

    if added.is_empty() {
        return Err("В архиве нет аудиотреков".into());
    }

    let total = archive.len();
    let mut done = 0usize;
    emit_playlist_progress(app, playlist_id, "import", done, total, None);
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(enclosed) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            done += 1;
            emit_playlist_progress(app, playlist_id, "import", done, total, None);
            continue;
        };
        let rel = enclosed.to_string_lossy().replace('\\', "/");
        if rel == "manifest.json" {
            done += 1;
            emit_playlist_progress(
                app,
                playlist_id,
                "import",
                done,
                total,
                Some("manifest.json"),
            );
            continue;
        }
        let Some(target_rel) = file_map.get(&rel).cloned() else {
            done += 1;
            emit_playlist_progress(app, playlist_id, "import", done, total, None);
            continue;
        };
        let out = dir.join(&target_rel);
        if entry.is_dir() {
            done += 1;
            emit_playlist_progress(
                app,
                playlist_id,
                "import",
                done,
                total,
                Some(&target_rel),
            );
            continue;
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut f = File::create(&out).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut f).map_err(|e| e.to_string())?;
        crate::store::allow_file(app, &out);
        done += 1;
        emit_playlist_progress(
            app,
            playlist_id,
            "import",
            done,
            total,
            Some(&target_rel),
        );
    }

    let insert_at = insert_index
        .unwrap_or(playlist.tracks.len())
        .min(playlist.tracks.len());
    playlist.tracks.splice(insert_at..insert_at, added);
    playlist.updated_at = crate::model::now_ms();
    crate::store::write_playlist(&state.data_dir, &playlist)?;
    state
        .playlists
        .lock()
        .unwrap()
        .insert(playlist.id.clone(), playlist.clone());
    let _ = app.emit(
        "playlist:changed",
        serde_json::json!({ "playlistId": playlist.id }),
    );
    let _ = app.emit("playlists:changed", serde_json::json!({}));

    // Если сейчас играет трек плейлиста, обновляем его индекс после вставки.
    let updated_state = {
        let mut map = state.playlist_states.lock().unwrap();
        if let Some(ps) = map.get_mut(playlist_id) {
            if let Some(idx) = ps
                .track_id
                .clone()
                .and_then(|track_id| playlist.track_index(&track_id))
            {
                ps.index = Some(idx);
            }
        }
        map.get(playlist_id).cloned()
    };
    if let Some(ps) = updated_state {
        let _ = app.emit("playlist:state", &ps);
    }
    Ok(playlist)
}
