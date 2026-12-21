//! Схемы данных Media54 и DTO для событий/команд Tauri.
//!
//! Формат `collection.json` версии 2: коллекция содержит `items` (треки),
//! у каждого медиа-трека есть `source` (`kind: "copy"` — относительный путь
//! внутри папки коллекции, `kind: "reference"` — абсолютный путь к оригиналу).

use serde::{Deserialize, Serialize};

pub const CURRENT_VERSION: u32 = 2;

fn default_version() -> u32 {
    CURRENT_VERSION
}
fn default_volume() -> f64 {
    1.0
}
fn default_master_volume() -> f64 {
    1.0
}
fn default_limiter() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    /// "copy" (path relative to collection dir) or "reference" (absolute path)
    pub kind: String,
    pub path: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaMeta {
    pub duration: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_codec: Option<String>,
    #[serde(default)]
    pub has_audio: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    #[serde(default = "default_volume")]
    pub volume: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<MediaMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waveform: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pages: Option<u32>,
    /// Закладки на seek-слайдере (секунды от начала трека).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bookmarks: Vec<f64>,
    /// Начало выбранного фрагмента (секунды исходного файла). Исходный
    /// файл не изменяется: диапазон применяется при экспорте обработанной
    /// версии.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim_start: Option<f64>,
    /// Конец выбранного фрагмента (секунды исходного файла).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim_end: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Collection {
    #[serde(default = "default_version")]
    pub version: u32,
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default = "default_master_volume")]
    pub master_volume: f64,
    #[serde(default = "default_limiter")]
    pub limiter: bool,
    #[serde(default)]
    pub items: Vec<Item>,
}

impl Collection {
    pub fn new(title: String) -> Self {
        let now = now_ms();
        Self {
            version: CURRENT_VERSION,
            id: uuid::Uuid::new_v4().to_string(),
            title,
            created_at: now,
            updated_at: now,
            master_volume: 1.0,
            limiter: true,
            items: Vec::new(),
        }
    }
    pub fn item(&self, id: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id)
    }
    pub fn item_mut(&mut self, id: &str) -> Option<&mut Item> {
        self.items.iter_mut().find(|i| i.id == id)
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadResult {
    pub collection: Collection,
    pub dir: String,
    #[serde(default)]
    pub missing: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionSummary {
    pub id: String,
    pub title: String,
    pub item_count: usize,
    pub cover_thumb: Option<String>,
    #[serde(default)]
    pub cover_thumbs: Vec<String>,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorInfo {
    pub index: usize,
    pub name: String,
    pub label: String,
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageState {
    pub active: bool,
    pub collection_id: Option<String>,
    pub item_id: Option<String>,
    pub kind: Option<String>,
    pub title: String,
    /// absolute path to current media file
    pub path: Option<String>,
    /// absolute path to compressed thumbnail
    pub thumb_path: Option<String>,
    pub page: u32,
    pub pages: u32,
    /// absolute path to rendered PDF page / raster page
    pub page_path: Option<String>,
    pub playing: bool,
    pub duration: f64,
    /// Проекторы затемнены/заглушены; воспроизведение при этом может продолжаться.
    #[serde(default)]
    pub blocked: bool,
}

impl Default for StageState {
    fn default() -> Self {
        Self {
            active: false,
            collection_id: None,
            item_id: None,
            kind: None,
            title: String::new(),
            path: None,
            thumb_path: None,
            page: 0,
            pages: 0,
            page_path: None,
            playing: false,
            duration: 0.0,
            blocked: false,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerState {
    pub active: bool,
    pub collection_id: Option<String>,
    pub item_id: Option<String>,
    pub position: f64,
    pub duration: f64,
    pub paused: bool,
    pub playing: bool,
    pub effective_volume: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageEventPayload {
    #[serde(flatten)]
    pub stage: StageState,
    pub is_presentation: bool,
}

fn default_playlist_version() -> u32 {
    1
}

/// Аудиотрек внутри плейлиста (отдельная сущность, не зависящая от коллекций).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistTrack {
    pub id: String,
    pub title: String,
    /// Абсолютный путь к аудиофайлу.
    pub path: String,
    #[serde(default)]
    pub duration: f64,
    /// Закладки на seek-слайдере (секунды от начала трека).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bookmarks: Vec<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Playlist {
    #[serde(default = "default_playlist_version")]
    pub version: u32,
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub tracks: Vec<PlaylistTrack>,
}

impl Playlist {
    pub fn new(title: String) -> Self {
        let now = now_ms();
        Self {
            version: default_playlist_version(),
            id: uuid::Uuid::new_v4().to_string(),
            title,
            created_at: now,
            updated_at: now,
            tracks: Vec::new(),
        }
    }

    pub fn track(&self, id: &str) -> Option<&PlaylistTrack> {
        self.tracks.iter().find(|t| t.id == id)
    }

    pub fn track_index(&self, id: &str) -> Option<usize> {
        self.tracks.iter().position(|t| t.id == id)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistSummary {
    pub id: String,
    pub title: String,
    pub track_count: usize,
    pub total_duration: f64,
    pub updated_at: u64,
}

/// Текущее состояние воспроизведения плейлиста (для UI).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistState {
    pub playlist_id: String,
    pub active: bool,
    pub track_id: Option<String>,
    pub index: Option<usize>,
    pub position: f64,
    pub duration: f64,
    pub paused: bool,
    pub playing: bool,
}
