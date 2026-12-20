//! Экспорт и импорт коллекций в архивы `.m54.zip`.
//!
//! Формат архива: `manifest.json` (Collection v2, при включении reference-
//! файлов они переписываются в `copy` с путями `files/ref-<id>.<ext>`) плюс
//! каталоги `files/`, `thumbs/`, `waveforms/`, `pages/`. Импорт создаёт
//! коллекцию с новым UUID и безопасно распаковывает только известные папки
//! (защита от path traversal через `enclosed_name()` и белый список первых
//! компонентов). Прогресс сообщается событиями `archive:progress`.

use crate::model::{Collection, CURRENT_VERSION};
use crate::store::{collection_dir, is_safe_relative, write_collection};
use crate::AppState;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use tauri::{AppHandle, Emitter};
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

fn emit_progress(
    app: &AppHandle,
    collection_id: Option<&str>,
    phase: &str,
    done: usize,
    total: usize,
    file: Option<&str>,
) {
    let _ = app.emit(
        "archive:progress",
        serde_json::json!({
            "collectionId": collection_id,
            "phase": phase,
            "done": done,
            "total": total,
            "file": file,
        }),
    );
}

/// Экспортирует коллекцию в `.m54.zip`; `include_referenced` добавляет в архив
/// файлы, хранящиеся по абсолютным ссылкам (с переписыванием их в `copy`).
pub fn export_archive_impl(
    app: &AppHandle,
    state: &AppState,
    collection_id: &str,
    dest: &str,
    include_referenced: bool,
) -> Result<String, String> {
    let (collection, dir) = {
        let collection = crate::store::ensure_loaded(state, collection_id)?;
        let dir = collection_dir(&state.data_dir, collection_id);
        (collection, dir)
    };
    let mut manifest = collection.clone();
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
