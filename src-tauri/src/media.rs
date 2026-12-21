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
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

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
    let output = crate::hidden_command(crate::runtime_binary("ffprobe"))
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
    let output = crate::hidden_command(crate::runtime_binary("pdfinfo"))
        .arg(path)
        .output();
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
    let output = crate::hidden_command(crate::runtime_binary(bin))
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
        "audio" => {
            // Пытаемся извлечь вложенную обложку из метаданных (ID3/FLAC/MP4).
            run_checked(
                "ffmpeg",
                &[
                    "-v",
                    "error",
                    "-y",
                    "-i",
                    &media_path.to_string_lossy(),
                    "-an",
                    "-frames:v",
                    "1",
                    "-vf",
                    "scale=320:-2",
                    "-q:v",
                    "5",
                    &out_path.to_string_lossy(),
                ],
            )?;
            if out_path.is_file() {
                Ok(())
            } else {
                Err("audio has no embedded cover".into())
            }
        }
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

/// Догенерирует недостающие метаданные, превью и waveform для коллекции
/// в фоне (после миграции legacy-коллекций или импорта архива).
pub fn repair_collection_assets(app: AppHandle, collection_id: String) {
    let state = app.state::<AppState>();
    let data_dir = state.data_dir.clone();
    let dir = collection_dir(&data_dir, &collection_id);
    let Ok(mut col) = crate::store::read_collection_dir(&dir) else {
        return;
    };
    let mut changed = false;
    for item in &mut col.items {
        let Some(src) = item.source.clone() else {
            continue;
        };
        let kind = item.kind.clone();
        if !matches!(kind.as_str(), "audio" | "video" | "image" | "presentation") {
            continue;
        }
        let media = resolve_item_path(&dir, &src);
        if !media.exists() {
            continue;
        }
        if item.media.is_none() && matches!(kind.as_str(), "audio" | "video") && media.is_file() {
            if let Ok(meta) = probe_media(&media) {
                item.media = Some(meta);
                changed = true;
            }
        }
        if kind == "presentation" && item.pages.is_none() {
            let pages = pdf_page_count(&media);
            item.pages = Some(pages.max(1));
            changed = true;
        }
        if item.thumb.is_none() {
            let item_id = item.id.clone();
            if let Ok(rel) = generate_thumb_for_collection(
                &app,
                &data_dir,
                &collection_id,
                &item_id,
                &media,
                &kind,
            ) {
                item.thumb = Some(rel);
                changed = true;
            }
        }
        if item.waveform.is_none() && matches!(kind.as_str(), "audio" | "video") {
            let item_clone = item.clone();
            if let Ok(peaks) = ensure_waveform(&app, &dir, &item_clone) {
                if !peaks.is_empty() {
                    item.waveform = Some(format!("waveforms/{}.json", item.id));
                    changed = true;
                }
            }
        }
    }
    if changed {
        let _ = crate::store::write_collection(&data_dir, &col);
        state
            .collections
            .lock()
            .unwrap()
            .insert(col.id.clone(), col.clone());
        let _ = app.emit(
            "collection:changed",
            serde_json::json!({ "collectionId": collection_id, "sourceWindow": null }),
        );
    }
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

/// Удаляет старые файлы предпросмотра с указанным префиксом, оставляя `keep`
/// самых свежих (кэш seek-кадров и live-кадров не растёт бесконечно).
fn prune_preview_files(dir: &Path, prefix: &str, keep: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(prefix))
        .filter_map(|entry| {
            let path = entry.path();
            if path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_none_or(|ext| !ext.eq_ignore_ascii_case("jpg"))
            {
                return None;
            }
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, path))
        })
        .collect();
    if files.len() <= keep {
        return;
    }
    files.sort_by_key(|(modified, _)| *modified);
    let remove = files.len() - keep;
    for (_, path) in files.into_iter().take(remove) {
        let _ = fs::remove_file(path);
    }
}

/// Извлекает один кадр видео через ffmpeg в JPEG для hover-превью seek и
/// живого превью сцены. Используется тот же внешний `ffmpeg`, что и для
/// thumb/waveform, без новых нативных зависимостей (безопасно для AppImage).
///
/// `live = false`: кадр кэшируется по секунде (`seek-<width>-<bucket>.jpg`);
/// `live = true`: каждый кадр получает уникальное имя, старые подчищаются.
pub fn video_preview_frame(
    app: &tauri::AppHandle,
    dir: &Path,
    item_id: &str,
    media: &Path,
    sec: f64,
    width: u32,
    live: bool,
) -> Result<PathBuf, String> {
    let width = width.clamp(64, 1280);
    let base = dir.join("previews").join(item_id);
    fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    let sec = sec.max(0.0);
    let (prefix, file_name) = if live {
        let prefix = format!("live-{width}-");
        let name = format!("{prefix}{}.jpg", uuid::Uuid::new_v4());
        (prefix, name)
    } else {
        let prefix = format!("seek-{width}-");
        let bucket = sec.floor() as u64;
        (prefix.clone(), format!("{prefix}{bucket}.jpg"))
    };
    let out = base.join(&file_name);
    if !live && out.is_file() {
        crate::store::allow_file(app, &out);
        return Ok(out);
    }
    let tmp = base.join(format!("tmp-{}.jpg", uuid::Uuid::new_v4()));
    let vf = format!("scale={width}:-2");
    let result = run_checked(
        "ffmpeg",
        &[
            "-v",
            "error",
            "-y",
            "-ss",
            &format!("{sec:.3}"),
            "-i",
            &media.to_string_lossy(),
            "-an",
            "-frames:v",
            "1",
            "-vf",
            &vf,
            "-q:v",
            "5",
            "-f",
            "image2",
            &tmp.to_string_lossy(),
        ],
    );
    if let Err(error) = result {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    if !tmp.is_file() {
        let _ = fs::remove_file(&tmp);
        return Err("ffmpeg не создал кадр предпросмотра".into());
    }
    if let Err(error) = fs::rename(&tmp, &out) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("не удалось сохранить кадр предпросмотра: {error}"));
    }
    crate::store::allow_file(app, &out);
    prune_preview_files(&base, &prefix, if live { 6 } else { 160 });
    Ok(out)
}

/// Экспортирует исходный медиафайл трека (`processed = false`) либо его
/// обработанную версию с применением сохранённого диапазона обрезки
/// (`processed = true`). Исходный файл в коллекции никогда не изменяется.
pub fn export_item_media_impl(
    app: &tauri::AppHandle,
    state: &AppState,
    collection_id: &str,
    item_id: &str,
    dest: &str,
    processed: bool,
) -> Result<String, String> {
    let collection = crate::store::ensure_loaded(state, collection_id)?;
    let item = collection
        .item(item_id)
        .ok_or_else(|| "Трек не найден".to_string())?;
    if item.kind != "audio" && item.kind != "video" && item.kind != "image" {
        return Err("Экспорт файла доступен только для аудио, видео и изображений".into());
    }
    let source = item
        .source
        .as_ref()
        .ok_or_else(|| "У трека отсутствует исходный файл".to_string())?;
    let dir = collection_dir(&state.data_dir, collection_id);
    let media_path = resolve_item_path(&dir, source);
    if !media_path.is_file() {
        return Err(format!("Исходный файл не найден: {}", media_path.display()));
    }
    let dest_path = PathBuf::from(dest);
    if dest.trim().is_empty() {
        return Err("Не указан путь экспорта".into());
    }
    if let (Ok(src_abs), Ok(dest_abs)) = (fs::canonicalize(&media_path), fs::canonicalize(&dest_path)) {
        if src_abs == dest_abs {
            return Err("Нельзя перезаписать исходный файл трека".into());
        }
    }
    if let Some(parent) = dest_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("Не удалось создать папку: {e}"))?;
        }
    }
    let trimmed = processed && (item.trim_start.is_some() || item.trim_end.is_some());
    if !trimmed {
        fs::copy(&media_path, &dest_path)
            .map_err(|e| format!("Не удалось скопировать файл: {e}"))?;
        crate::store::allow_file(app, &dest_path);
        return Ok(dest_path.to_string_lossy().to_string());
    }
    let start = item.trim_start.unwrap_or(0.0);
    let end = item.trim_end.unwrap_or_else(|| {
        item.media
            .as_ref()
            .map(|m| m.duration)
            .unwrap_or(0.0)
    });
    if !start.is_finite() || !end.is_finite() || start < 0.0 || end <= start {
        return Err("Некорректный диапазон обрезки".into());
    }
    let duration = end - start;
    let mut cmd = crate::hidden_command(crate::runtime_binary("ffmpeg"));
    cmd.args([
        "-y",
        "-v",
        "error",
        "-ss",
        &format!("{start:.3}"),
        "-i",
        &media_path.to_string_lossy(),
        "-t",
        &format!("{duration:.3}"),
    ]);
    if item.kind == "audio" {
        cmd.args(["-vn", "-map", "0:a:0?"]);
    } else {
        cmd.args(["-map", "0:v:0?", "-map", "0:a:0?"]);
    }
    // Копируем потоки без перекодирования: обрезка остаётся быстрой и не
    // теряет качество, а файл не остаётся нулевого размера на время долгого
    // ре-энкода. Точность начала ограничена ближайшим ключевым кадром.
    cmd.arg("-c").arg("copy");
    cmd.arg("-avoid_negative_ts").arg("make_zero");
    cmd.arg(&dest_path);
    let output = cmd
        .output()
        .map_err(|e| format!("ffmpeg export spawn: {e}"))?;
    if !output.status.success() {
        let _ = fs::remove_file(&dest_path);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("ffmpeg не смог обработать файл: {}", stderr.trim()));
    }
    let size = fs::metadata(&dest_path)
        .map(|m| m.len())
        .map_err(|e| format!("Не удалось проверить файл экспорта: {e}"))?;
    if size == 0 {
        let _ = fs::remove_file(&dest_path);
        return Err("ffmpeg создал пустой файл экспорта".into());
    }
    crate::store::allow_file(app, &dest_path);
    Ok(dest_path.to_string_lossy().to_string())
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
    let output = crate::hidden_command(crate::runtime_binary("ffmpeg"))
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

#[allow(clippy::too_many_arguments)]
fn emit_import_progress(
    app: &tauri::AppHandle,
    collection_id: &str,
    completed: usize,
    total: usize,
    file_index: usize,
    file_total: usize,
    phase: &str,
    file: &str,
    bytes_done: u64,
    bytes_total: u64,
    page_done: u32,
    page_total: u32,
) {
    let _ = app.emit(
        "import:progress",
        serde_json::json!({
            "collectionId": collection_id,
            "done": completed,
            "total": total,
            "fileIndex": file_index,
            "fileTotal": file_total,
            "phase": phase,
            "file": file,
            "bytesDone": bytes_done,
            "bytesTotal": bytes_total,
            "pageDone": page_done,
            "pageTotal": page_total,
        }),
    );
}

/// Потоковое копирование файла с событиями `import:progress` (phase = `copy`).
fn copy_file_with_progress(
    app: &tauri::AppHandle,
    collection_id: &str,
    src: &Path,
    dst: &Path,
    file_index: usize,
    file_total: usize,
    file_name: &str,
) -> Result<(), String> {
    let bytes_total = fs::metadata(src).map(|m| m.len()).unwrap_or(0);
    emit_import_progress(
        app,
        collection_id,
        file_index - 1,
        file_total,
        file_index,
        file_total,
        "copy",
        file_name,
        0,
        bytes_total,
        0,
        0,
    );
    let result = (|| -> Result<(), String> {
        let mut reader = fs::File::open(src).map_err(|e| format!("copy {}: {e}", src.display()))?;
        let mut writer =
            fs::File::create(dst).map_err(|e| format!("copy {}: {e}", dst.display()))?;
        let mut buf = vec![0u8; 1024 * 1024];
        let mut bytes_done = 0u64;
        let mut last_emit = Instant::now() - Duration::from_millis(500);
        loop {
            let read = reader
                .read(&mut buf)
                .map_err(|e| format!("copy {}: {e}", src.display()))?;
            if read == 0 {
                break;
            }
            writer
                .write_all(&buf[..read])
                .map_err(|e| format!("copy {}: {e}", dst.display()))?;
            bytes_done += read as u64;
            if last_emit.elapsed() >= Duration::from_millis(80) || bytes_done >= bytes_total {
                emit_import_progress(
                    app,
                    collection_id,
                    file_index - 1,
                    file_total,
                    file_index,
                    file_total,
                    "copy",
                    file_name,
                    bytes_done,
                    bytes_total,
                    0,
                    0,
                );
                last_emit = Instant::now();
            }
        }
        writer
            .flush()
            .map_err(|e| format!("copy {}: {e}", dst.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(dst);
    } else {
        emit_import_progress(
            app,
            collection_id,
            file_index - 1,
            file_total,
            file_index,
            file_total,
            "copy",
            file_name,
            bytes_total,
            bytes_total,
            0,
            0,
        );
    }
    result
}

/// Предрендерит все страницы PDF в кэш проектора (`pages/<id>/1920/*.jpg`)
/// и сообщает прогресс событиями `import:progress` (phase = `pages`).
#[allow(clippy::too_many_arguments)]
fn prerender_pdf_pages(
    app: &tauri::AppHandle,
    collection_id: &str,
    dir: &Path,
    item: &Item,
    file_index: usize,
    file_total: usize,
    file_name: &str,
    pages: u32,
) {
    emit_import_progress(
        app,
        collection_id,
        file_index - 1,
        file_total,
        file_index,
        file_total,
        "pages",
        file_name,
        0,
        0,
        0,
        pages,
    );
    for page in 1..=pages {
        if let Err(e) = ensure_pdf_page(app, dir, item, page, 1920) {
            eprintln!("[pages] {} page {page}: {e}", item.id);
        }
        emit_import_progress(
            app,
            collection_id,
            file_index - 1,
            file_total,
            file_index,
            file_total,
            "pages",
            file_name,
            0,
            0,
            page,
            pages,
        );
    }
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
    let total = paths.len();
    let mut last_err: Option<String> = None;
    for (idx, source_path) in paths.iter().enumerate() {
        let file_index = idx + 1;
        let src_path = PathBuf::from(source_path);
        let file_name = src_path
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| source_path.clone());
        let kind = classify_ext(source_path);
        let ext = format_ext(source_path);
        let item_id = uuid::Uuid::new_v4().to_string();
        let force_copy = kind == "presentation" || mode != "reference";
        let resolved: PathBuf;
        let source: Source;
        if force_copy {
            let rel = format!("files/{}.{}", item_id, ext);
            resolved = dir.join(&rel);
            if let Err(e) = copy_file_with_progress(
                app,
                collection_id,
                &src_path,
                &resolved,
                file_index,
                total,
                &file_name,
            ) {
                last_err = Some(e);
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
        emit_import_progress(
            app,
            collection_id,
            idx,
            total,
            file_index,
            total,
            "probe",
            &file_name,
            0,
            0,
            0,
            0,
        );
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
            bookmarks: Vec::new(),
            trim_start: None,
            trim_end: None,
        };
        if kind == "presentation" {
            let pages = pdf_page_count(&resolved);
            item.pages = Some(pages);
            prerender_pdf_pages(
                app,
                collection_id,
                &dir,
                &item,
                file_index,
                total,
                &file_name,
                pages,
            );
            emit_import_progress(
                app,
                collection_id,
                idx,
                total,
                file_index,
                total,
                "thumb",
                &file_name,
                0,
                0,
                0,
                0,
            );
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
        } else if matches!(kind.as_str(), "video" | "image" | "audio") {
            emit_import_progress(
                app,
                collection_id,
                idx,
                total,
                file_index,
                total,
                "thumb",
                &file_name,
                0,
                0,
                0,
                0,
            );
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
                    // У аудио часто нет вложенной обложки — это нормально.
                    if kind == "video" {
                        eprintln!("[thumb] {e}");
                    }
                }
            }
        }
        collection.items.push(item);
        emit_import_progress(
            app,
            collection_id,
            idx + 1,
            total,
            file_index,
            total,
            "done",
            &file_name,
            0,
            0,
            0,
            0,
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
