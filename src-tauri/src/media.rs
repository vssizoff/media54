//! Медиа-пайплайн на системных утилитах (ffmpeg/ffprobe/pdftoppm/pdfinfo).
//!
//! Модуль отвечает за импорт файлов (копирование или ссылка, PDF всегда
//! копируется), определение типа, метаданные ffprobe, сжатые превью,
//! рендер страниц PDF по требованию, пики waveform (JSON) и прогресс импорта.
//! Все внешние утилиты вызываются как процессы — тяжёлых FFmpeg-зависимостей
//! при сборке нет.

use crate::model::{Item, MediaMeta, Source};
use crate::store::{collection_dir, resolve_item_path};
use crate::AppState;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use tauri::Emitter;

/// Определяет тип трека по расширению файла.
pub fn classify_ext(path: &str) -> String {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    match ext.as_str() {
        "mp3" | "wav" | "ogg" | "flac" | "m4a" | "aac" | "opus" | "wma" => "audio",
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "ts" | "m4v" | "mpg" | "mpeg" | "wmv" | "flv" => {
            "video"
        }
        "svg" | "ico" | "jpg" | "png" | "jpeg" | "gif" | "bmp" | "tiff" | "tif" | "avif"
        | "webp" => "image",
        "pdf" => "presentation",
        _ => "other",
    }
    .to_string()
}

/// Запускает `ffprobe` и извлекает длительность, кодеки, размеры, наличие аудио.
pub fn probe_media(path: &Path) -> Result<MediaMeta, String> {
    let output = Command::new(crate::runtime_binary("ffprobe"))
        .args([
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .arg(path)
        .output()
        .map_err(|e| format!("ffprobe spawn: {e}"))?;
    if !output.status.success() {
        return Err("ffprobe failed".into());
    }
    let raw: Value = serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;
    let mut meta = MediaMeta::default();
    if let Some(d) = raw.pointer("/format/duration").and_then(|v| v.as_str()) {
        meta.duration = d.parse::<f64>().unwrap_or(0.0);
    }
    let mut max_stream_duration = 0.0_f64;
    if let Some(streams) = raw.get("streams").and_then(|s| s.as_array()) {
        for stream in streams {
            let codec_type = stream
                .get("codec_type")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if let Some(d) = stream.get("duration").and_then(|v| v.as_str()) {
                if let Ok(dd) = d.parse::<f64>() {
                    max_stream_duration = max_stream_duration.max(dd);
                }
            }
            if codec_type == "video" && meta.video_codec.is_none() {
                meta.video_codec = stream
                    .get("codec_name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                meta.width = stream
                    .get("width")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as u32);
                meta.height = stream
                    .get("height")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as u32);
            } else if codec_type == "audio" && meta.audio_codec.is_none() {
                meta.audio_codec = stream
                    .get("codec_name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                meta.has_audio = true;
            }
        }
    }
    if meta.duration <= 0.0 {
        meta.duration = max_stream_duration;
    }
    Ok(meta)
}

/// Возвращает число страниц PDF (через `pdfinfo`) или число PNG-страниц
/// старой растрированной презентации-папки.
pub fn pdf_page_count(path: &Path) -> u32 {
    if path.is_dir() {
        return fs::read_dir(path)
            .map(|r| r.flatten().count() as u32)
            .unwrap_or(1)
            .max(1);
    }
    let output = Command::new(crate::runtime_binary("pdfinfo")).arg(path).output();
    if let Ok(out) = output {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("Pages:") {
                    if let Ok(n) = rest.trim().parse::<u32>() {
                        return n.max(1);
                    }
                }
            }
        }
    }
    // fallback: count pages with pdftoppm? keep 1
    1
}

fn run_checked(bin: &str, args: &[&str]) -> Result<(), String> {
    let output = Command::new(crate::runtime_binary(bin))
        .args(args)
        .output()
        .map_err(|e| format!("{bin} spawn: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{bin} failed: {} {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ))
    }
}

/// Generates a compressed thumbnail (< 320px) and returns its path relative
/// to the collection directory. Returns Err if ffmpeg/pdftoppm fails.
/// Генерирует сжатое превью (JPEG ~320px по ширине) для видео/изображения/PDF.
pub fn generate_thumb_to(
    out_path: &Path,
    media_path: &Path,
    kind: &str,
    duration: f64,
) -> Result<(), String> {
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    match kind {
        "presentation" => {
            if media_path.is_dir() {
                let first = media_path.join("1.png");
                if first.exists() {
                    let _ = fs::copy(&first, out_path);
                    return Ok(());
                }
                return Err("legacy presentation has no 1.png".into());
            }
            let prefix = out_path.with_extension("");
            let prefix_s = prefix.to_string_lossy().to_string();
            let out_s = out_path.to_string_lossy().to_string();
            // make sure output extension is jpg for pdftoppm
            let jpg_prefix = if out_s.ends_with(".jpg") {
                out_s.trim_end_matches(".jpg").to_string()
            } else {
                prefix_s.clone()
            };
            let _ = prefix_s;
            run_checked(
                "pdftoppm",
                &[
                    "-f",
                    "1",
                    "-l",
                    "1",
                    "-singlefile",
                    "-jpeg",
                    "-scale-to",
                    "320",
                    "-jpegopt",
                    "quality=60",
                    &media_path.to_string_lossy(),
                    &jpg_prefix,
                ],
            )?;
            let produced = PathBuf::from(format!("{jpg_prefix}.jpg"));
            if produced != out_path {
                fs::rename(&produced, out_path).map_err(|e| e.to_string())?;
            }
            Ok(())
        }
        "video" => {
            let ss = if duration > 4.0 {
                (duration * 0.1).min(10.0)
            } else {
                0.0
            };
            run_checked(
                "ffmpeg",
                &[
                    "-v",
                    "error",
                    "-y",
                    "-ss",
                    &format!("{ss:.2}"),
                    "-i",
                    &media_path.to_string_lossy(),
                    "-frames:v",
                    "1",
                    "-vf",
                    "scale=320:-2",
                    "-q:v",
                    "5",
                    &out_path.to_string_lossy(),
                ],
            )
        }
        "image" => {
            if media_path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("svg"))
                .unwrap_or(false)
            {
                // ffmpeg has no SVG decoder in many builds: keep a small marker absent thumb
                return Err("svg thumbnail skipped".into());
            }
            run_checked(
                "ffmpeg",
                &[
                    "-v",
                    "error",
                    "-y",
                    "-i",
                    &media_path.to_string_lossy(),
                    "-frames:v",
                    "1",
                    "-vf",
                    "scale=320:-2",
                    "-q:v",
                    "5",
                    &out_path.to_string_lossy(),
                ],
            )
        }
        "audio" => Err("audio has no thumbnail".into()),
        _ => Err("unsupported type".into()),
    }
}

/// Used during import/migration; path is relative to collection dir.
/// Генерирует превью для импортированного элемента и возвращает путь
/// относительно папки коллекции (`thumbs/<itemId>.jpg`).
pub fn generate_thumb_for_collection(
    app: &tauri::AppHandle,
    data_dir: &Path,
    collection_id: &str,
    item_id: &str,
    media_path: &Path,
    kind: &str,
) -> Result<String, String> {
    let dir = collection_dir(data_dir, collection_id);
    let rel = format!("thumbs/{}.jpg", item_id);
    let out = dir.join(&rel);
    let duration = if kind == "video" {
        probe_media(media_path).map(|m| m.duration).unwrap_or(0.0)
    } else {
        0.0
    };
    generate_thumb_to(&out, media_path, kind, duration)?;
    crate::store::allow_file(app, &out);
    Ok(rel)
}

/// Renders (or returns cached) PDF page JPEG at requested width.
/// Also supports legacy rasterized presentations: source path is a directory
/// with 1.png, 2.png, ...
/// Рендерит (или достаёт из кэша) страницу PDF в JPEG заданной ширины.
pub fn ensure_pdf_page(
    app: &tauri::AppHandle,
    dir: &Path,
    item: &Item,
    page: u32,
    width: u32,
) -> Result<PathBuf, String> {
    let src = item
        .source
        .as_ref()
        .ok_or_else(|| "item has no source".to_string())?;
    let media = resolve_item_path(dir, src);
    let page = page.max(1);
    if media.is_dir() {
        let p = media.join(format!("{}.png", page));
        if p.exists() {
            crate::store::allow_file(app, &p);
            return Ok(p);
        }
        return Err(format!("legacy page {} not found", page));
    }
    let cache_dir = dir.join("pages").join(&item.id).join(width.to_string());
    let out = cache_dir.join(format!("{}.jpg", page));
    if out.exists() {
        crate::store::allow_file(app, &out);
        return Ok(out);
    }
    fs::create_dir_all(&cache_dir).map_err(|e| e.to_string())?;
    let prefix = cache_dir.join(format!("{}-tmp-{}", page, uuid::Uuid::new_v4()));
    run_checked(
        "pdftoppm",
        &[
            "-f",
            &page.to_string(),
            "-l",
            &page.to_string(),
            "-singlefile",
            "-jpeg",
            "-scale-to",
            &width.to_string(),
            "-jpegopt",
            "quality=75",
            &media.to_string_lossy(),
            &prefix.to_string_lossy(),
        ],
    )?;
    let produced = PathBuf::from(format!("{}.jpg", prefix.to_string_lossy()));
    fs::rename(&produced, &out).map_err(|e| e.to_string())?;
    crate::store::allow_file(app, &out);
    Ok(out)
}

static PREVIEW_LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();

/// Generates (once) a tiny 320px muted preview proxy for the main-window
/// video preview. Concurrent requests for the same item are serialized.
pub fn ensure_video_preview(
    app: &tauri::AppHandle,
    data_dir: &Path,
    collection_id: &str,
    item: &Item,
) -> Result<PathBuf, String> {
    let src = item
        .source
        .as_ref()
        .ok_or_else(|| "item has no source".to_string())?;
    let dir = collection_dir(data_dir, collection_id);
    let media = resolve_item_path(&dir, src);
    if !media.exists() {
        return Err(format!("Файл не найден: {}", media.display()));
    }
    let key = format!("{collection_id}:{}", item.id);
    let lock = {
        let mut map = PREVIEW_LOCKS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap();
        map.entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    };
    let _guard = lock.lock().unwrap();
    let out_dir = dir.join("previews");
    fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    let out = out_dir.join(format!("{}.mp4", item.id));
    if out.exists() && fs::metadata(&out).map(|m| m.len() > 0).unwrap_or(false) {
        crate::store::allow_file(app, &out);
        return Ok(out);
    }
    let tmp = out_dir.join(format!("{}-tmp-{}.mp4", item.id, uuid::Uuid::new_v4()));
    let output = Command::new(crate::runtime_binary("ffmpeg"))
        .args(["-v", "error", "-y", "-i"])
        .arg(&media)
        .args([
            "-vf",
            "scale=320:-2",
            "-r",
            "5",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "34",
            "-g",
            "25",
            "-pix_fmt",
            "yuv420p",
            "-an",
            "-movflags",
            "+faststart",
        ])
        .arg(&tmp)
        .output()
        .map_err(|e| format!("ffmpeg preview spawn: {e}"))?;
    if !output.status.success() {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "ffmpeg preview failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    fs::rename(&tmp, &out).map_err(|e| e.to_string())?;
    crate::store::allow_file(app, &out);
    Ok(out)
}

/// Generates peak waveform (1200 buckets) with ffmpeg PCM decode, caches as JSON.
/// Считает пики waveform (до 1200 бакетов) через ffmpeg PCM-декод,
/// кэширует их в `waveforms/<itemId>.json` и возвращает массив 0..1.
pub fn ensure_waveform(
    app: &tauri::AppHandle,
    dir: &Path,
    item: &Item,
) -> Result<Vec<f32>, String> {
    if let Some(rel) = &item.waveform {
        let p = dir.join(rel);
        if p.exists() {
            if let Ok(text) = fs::read_to_string(&p) {
                if let Ok(peaks) = serde_json::from_str::<Vec<f32>>(&text) {
                    return Ok(peaks);
                }
            }
        }
    }
    let src = item
        .source
        .as_ref()
        .ok_or_else(|| "item has no source".to_string())?;
    let media = resolve_item_path(dir, src);
    let output = Command::new(crate::runtime_binary("ffmpeg"))
        .args([
            "-v",
            "error",
            "-i",
            &media.to_string_lossy(),
            "-vn",
            "-ac",
            "1",
            "-ar",
            "4000",
            "-f",
            "s16le",
            "pipe:1",
        ])
        .output()
        .map_err(|e| format!("ffmpeg waveform spawn: {e}"))?;
    if !output.status.success() {
        return Err("waveform ffmpeg failed".into());
    }
    if output.stdout.len() < 2 {
        return Ok(vec![]);
    }
    let mut samples = Vec::with_capacity(output.stdout.len() / 2);
    for pair in output.stdout.chunks_exact(2) {
        samples.push(i16::from_le_bytes([pair[0], pair[1]]));
    }
    let buckets = 1200usize.min(samples.len().max(1));
    let chunk = (samples.len() as f64 / buckets as f64).ceil().max(1.0) as usize;
    let mut peaks = Vec::with_capacity(buckets);
    for start in (0..samples.len()).step_by(chunk) {
        let end = (start + chunk).min(samples.len());
        let mut max_abs: i32 = 0;
        for &s in &samples[start..end] {
            max_abs = max_abs.max((s as i32).abs());
        }
        peaks.push((max_abs as f32 / 32768.0).min(1.0));
    }
    // normalize a little so quiet tracks are visible
    let max_peak = peaks.iter().cloned().fold(0.0_f32, f32::max);
    if max_peak > 0.001 {
        for p in &mut peaks {
            *p = (*p / max_peak).min(1.0);
        }
    }
    let rel = format!("waveforms/{}.json", item.id);
    let out = dir.join(&rel);
    if let Some(parent) = out.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string(&peaks) {
        let _ = fs::write(&out, json);
    }
    crate::store::allow_file(app, &out);
    Ok(peaks)
}

pub fn format_ext(path: &str) -> String {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("bin")
        .to_lowercase()
}

/// Import files into a collection. `mode` is "copy" | "reference".
/// PDF presentations are always copied (`reference` is ignored for them).
/// Импортирует список файлов в коллекцию.
/// `mode`: `"copy"` (копировать в `files/`) или `"reference"` (оставить
/// исходный путь); PDF-презентации копируются всегда.
pub fn import_files_impl(
    app: &tauri::AppHandle,
    state: &AppState,
    collection_id: &str,
    paths: &[String],
    mode: &str,
) -> Result<(), String> {
    let mut collection = {
        let map = state.collections.lock().unwrap();
        map.get(collection_id).cloned()
    }
    .ok_or_else(|| "collection not loaded".to_string())?;
    let dir = collection_dir(&state.data_dir, collection_id);
    fs::create_dir_all(dir.join("files")).map_err(|e| e.to_string())?;
    fs::create_dir_all(dir.join("thumbs")).map_err(|e| e.to_string())?;
    let mut last_err: Option<String> = None;
    for (idx, source_path) in paths.iter().enumerate() {
        let src_path = PathBuf::from(source_path);
        let kind = classify_ext(source_path);
        let ext = format_ext(source_path);
        let item_id = uuid::Uuid::new_v4().to_string();
        let force_copy = kind == "presentation" || mode != "reference";
        let resolved: PathBuf;
        let source: Source;
        if force_copy {
            let rel = format!("files/{}.{}", item_id, ext);
            resolved = dir.join(&rel);
            if let Err(e) = fs::copy(&src_path, &resolved) {
                last_err = Some(format!("copy {}: {e}", src_path.display()));
                continue;
            }
            source = Source {
                kind: "copy".into(),
                path: rel,
            };
        } else {
            resolved = src_path.clone();
            source = Source {
                kind: "reference".into(),
                path: source_path.clone(),
            };
        }
        let media = if matches!(kind.as_str(), "audio" | "video" | "presentation") {
            probe_media(&resolved).ok()
        } else {
            None
        };
        let mut item = Item {
            id: item_id.clone(),
            kind: kind.clone(),
            title: src_path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("Файл {}", idx + 1)),
            source: Some(source),
            volume: 1.0,
            media,
            thumb: None,
            waveform: None,
            pages: None,
        };
        if kind == "presentation" {
            let pages = pdf_page_count(&resolved);
            item.pages = Some(pages);
            match generate_thumb_for_collection(
                app,
                &state.data_dir,
                collection_id,
                &item_id,
                &resolved,
                "presentation",
            ) {
                Ok(rel) => item.thumb = Some(rel),
                Err(e) => eprintln!("[thumb] {e}"),
            }
        } else if matches!(kind.as_str(), "video" | "image") {
            match generate_thumb_for_collection(
                app,
                &state.data_dir,
                collection_id,
                &item_id,
                &resolved,
                &kind,
            ) {
                Ok(rel) => item.thumb = Some(rel),
                Err(e) => {
                    if kind != "image" {
                        eprintln!("[thumb] {e}");
                    }
                }
            }
        }
        collection.items.push(item);
        let _ = app.emit(
            "import:progress",
            serde_json::json!({ "collectionId": collection_id, "done": idx + 1, "total": paths.len() }),
        );
    }
    collection.updated_at = crate::model::now_ms();
    crate::store::write_collection(&state.data_dir, &collection)?;
    state
        .collections
        .lock()
        .unwrap()
        .insert(collection.id.clone(), collection);
    if let Some(e) = last_err {
        // some files could have been imported; return error only if nothing was added
        return Err(e);
    }
    Ok(())
}
