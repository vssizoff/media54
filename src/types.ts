/**
 * Типы данных, разделяемые с Rust backend-ом (camelCase-сериализация).
 * Соответствуют структурам в `src-tauri/src/model.rs`.
 */
export type TrackKind =
  | 'audio'
  | 'video'
  | 'image'
  | 'presentation'
  | 'label'
  | 'other'

export interface Source {
  kind: 'copy' | 'reference'
  path: string
}

export interface MediaMeta {
  duration: number
  videoCodec?: string
  audioCodec?: string
  hasAudio?: boolean
  width?: number
  height?: number
}

export interface Track {
  id: string
  type: TrackKind
  title: string
  source?: Source
  volume?: number
  media?: MediaMeta
  thumb?: string
  waveform?: string
  pages?: number
  /** Закладки на seek-слайдере (секунды от начала трека). */
  bookmarks?: number[]
  /** Начало выбранного фрагмента (секунды). Файл не обрезается физически. */
  trimStart?: number
  /** Конец выбранного фрагмента (секунды). */
  trimEnd?: number
}

export interface Collection {
  version: number
  id: string
  title: string
  createdAt: number
  updatedAt: number
  masterVolume: number
  limiter: boolean
  items: Track[]
}

export interface LoadResult {
  collection: Collection
  dir: string
  missing: string[]
}

export interface CollectionSummary {
  id: string
  title: string
  itemCount: number
  coverThumb?: string | null
  coverThumbs?: string[]
  updatedAt: number
}

export interface MonitorInfo {
  index: number
  name: string
  label: string
  width: number
  height: number
  x: number
  y: number
}

export interface StageState {
  active: boolean
  collectionId?: string | null
  itemId?: string | null
  kind?: TrackKind | null
  title: string
  path?: string | null
  thumbPath?: string | null
  page: number
  pages: number
  pagePath?: string | null
  playing: boolean
  duration: number
  blocked: boolean
  isPresentation?: boolean
}

export interface PlayerState {
  active: boolean
  collectionId?: string | null
  itemId?: string | null
  position: number
  duration: number
  paused: boolean
  playing: boolean
  effectiveVolume: number
}

export interface ImportProgress {
  collectionId: string
  done: number
  total: number
  fileIndex?: number
  fileTotal?: number
  phase?: 'copy' | 'probe' | 'pages' | 'thumb' | 'done' | string
  file?: string
  bytesDone?: number
  bytesTotal?: number
  pageDone?: number
  pageTotal?: number
}

export interface ArchiveProgress {
  collectionId?: string | null
  playlistId?: string | null
  phase: 'export' | 'import' | string
  done: number
  total: number
  file?: string | null
}

export interface CollectionChanged {
  collectionId: string
  sourceWindow?: string | null
}

export interface PlaylistTrack {
  id: string
  title: string
  path: string
  duration: number
  /** Закладки на seek-слайдере (секунды от начала трека). */
  bookmarks?: number[]
}

export interface Playlist {
  version: number
  id: string
  title: string
  createdAt: number
  updatedAt: number
  tracks: PlaylistTrack[]
}

export interface PlaylistSummary {
  id: string
  title: string
  trackCount: number
  totalDuration: number
  updatedAt: number
}

export interface PlaylistState {
  playlistId: string
  active: boolean
  trackId?: string | null
  index?: number | null
  position: number
  duration: number
  paused: boolean
  playing: boolean
}
