/**
 * Тонкая типизированная обёртка над Tauri invoke/listen.
 * Все команды соответствуют `#[tauri::command]` в `src-tauri/src/lib.rs`.
 * `assetUrl`/`assetForItem` превращают абсолютные пути в URL asset-протокола.
 */
import { invoke } from '@tauri-apps/api/core'
import { convertFileSrc } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type {
  ArchiveProgress,
  Collection,
  CollectionChanged,
  CollectionSummary,
  ImportProgress,
  LoadResult,
  MonitorInfo,
  PlayerState,
  Playlist,
  PlaylistState,
  PlaylistSummary,
  StageState
} from './types'

export function assetUrl(path?: string | null): string {
  if (!path) return ''
  if (path.startsWith('http://') || path.startsWith('https://') || path.startsWith('asset:')) return path
  try {
    return convertFileSrc(path)
  } catch {
    return path
  }
}

export function resolveItemPath(dir: string, trackPath: string): string {
  if (trackPath.startsWith('/') || /^[A-Za-z]:[\\/]/.test(trackPath)) return trackPath
  return `${dir}/${trackPath}`
}

export function assetForItem(dir: string, rel?: string | null): string {
  if (!rel) return ''
  if (rel.startsWith('/') || /^[A-Za-z]:[\\/]/.test(rel)) return assetUrl(rel)
  return assetUrl(`${dir}/${rel}`)
}

export const api = {
  collectionsList: () => invoke<CollectionSummary[]>('collections_list'),
  collectionCreate: (title?: string) => invoke<LoadResult>('collection_create', { title }),
  collectionLoad: (id: string) => invoke<LoadResult>('collection_load', { id }),
  collectionSave: (collection: Collection, sourceWindow?: string) =>
    invoke<void>('collection_save', { collection, sourceWindow }),
  collectionRename: (id: string, title: string, sourceWindow?: string) =>
    invoke<void>('collection_rename', { id, title, sourceWindow }),
  collectionDelete: (id: string) => invoke<void>('collection_delete', { id }),
  importFiles: (collectionId: string, paths: string[], mode: 'copy' | 'reference', sourceWindow?: string) =>
    invoke<void>('import_files', { collectionId, paths, mode, sourceWindow }),
  ensureWaveform: (collectionId: string, itemId: string) =>
    invoke<number[]>('ensure_waveform', { collectionId, itemId }),
  ensurePdfPage: (collectionId: string, itemId: string, page: number, width = 1920) =>
    invoke<string>('ensure_pdf_page', { collectionId, itemId, page, width }),
  videoPreviewFrame: (
    collectionId: string,
    itemId: string,
    sec: number,
    options?: { width?: number; live?: boolean }
  ) =>
    invoke<string>('video_preview_frame', {
      collectionId,
      itemId,
      sec,
      width: options?.width,
      live: options?.live
    }),
  videoPreviewAudioStart: (
    collectionId: string,
    itemId: string,
    sec: number,
    playing: boolean
  ) =>
    invoke<void>('video_preview_audio_start', { collectionId, itemId, sec, playing }),
  videoPreviewAudioSetPaused: (itemId: string, paused: boolean) =>
    invoke<void>('video_preview_audio_set_paused', { itemId, paused }),
  videoPreviewAudioSeek: (itemId: string, sec: number) =>
    invoke<void>('video_preview_audio_seek', { itemId, sec }),
  videoPreviewAudioStop: (itemId: string) =>
    invoke<void>('video_preview_audio_stop', { itemId }),
  exportItemMedia: (
    collectionId: string,
    itemId: string,
    dest: string,
    processed: boolean
  ) =>
    invoke<string>('export_item_media', {
      collectionId,
      itemId,
      dest,
      processed
    }),
  exportArchive: (
    collectionId: string,
    dest: string,
    includeReferenced: boolean,
    itemIds?: string[]
  ) =>
    invoke<string>('collection_export_archive', {
      collectionId,
      dest,
      includeReferenced,
      itemIds
    }),
  importArchive: (zipPath: string) =>
    invoke<LoadResult>('collection_import_archive', { zipPath }),
  importArchiveIntoCollection: (collectionId: string, zipPath: string) =>
    invoke<number>('collection_import_archive_into', { collectionId, zipPath }),

  listMonitors: () => invoke<MonitorInfo[]>('list_monitors'),
  stageGet: (collectionId?: string) =>
    invoke<StageState>('stage_get', collectionId ? { collectionId } : {}),
  playerGetState: (collectionId?: string, itemId?: string) =>
    invoke<PlayerState>('player_get_state', {
      collectionId,
      itemId
    }),
  playersGetStates: (collectionId: string) =>
    invoke<PlayerState[]>('players_get_states', { collectionId }),
  stageShowItem: (
    collectionId: string,
    itemId: string,
    options?: { autoplay?: boolean; start?: number; page?: number; reveal?: boolean }
  ) =>
    invoke<void>('stage_show_item', {
      collectionId,
      itemId,
      autoplay: options?.autoplay,
      start: options?.start,
      page: options?.page,
      reveal: options?.reveal
    }),
  stageSetPage: (collectionId: string, page: number) =>
    invoke<void>('stage_set_page', { collectionId, page }),
  stagePause: (collectionId: string) => invoke<void>('stage_pause', { collectionId }),
  stageResume: (collectionId: string) => invoke<void>('stage_resume', { collectionId }),
  stageResumeReveal: (collectionId: string) =>
    invoke<void>('stage_resume_reveal', { collectionId }),
  stageSeek: (collectionId: string, sec: number) =>
    invoke<void>('stage_seek', { collectionId, sec }),
  stageSetBlocked: (collectionId: string, blocked: boolean) =>
    invoke<void>('stage_set_blocked', { collectionId, blocked }),
  stagePauseAndBlock: (collectionId: string) =>
    invoke<void>('stage_pause_and_block', { collectionId }),
  stageClose: (collectionId: string) => invoke<void>('stage_close', { collectionId }),

  playerPlayItem: (
    collectionId: string,
    itemId: string,
    options?: { start?: number; reveal?: boolean }
  ) =>
    invoke<void>('player_play_item', {
      collectionId,
      itemId,
      start: options?.start,
      reveal: options?.reveal
    }),
  playerPauseItem: (collectionId: string, itemId: string) =>
    invoke<void>('player_pause_item', { collectionId, itemId }),
  playerResumeItem: (collectionId: string, itemId: string, reveal = false) =>
    invoke<void>('player_resume_item', { collectionId, itemId, reveal }),
  playerSeekItem: (collectionId: string, itemId: string, sec: number) =>
    invoke<void>('player_seek_item', { collectionId, itemId, sec }),
  playerStopItem: (collectionId: string, itemId: string) =>
    invoke<void>('player_stop_item', { collectionId, itemId }),

  setTrackVolume: (collectionId: string, itemId: string, volume: number) =>
    invoke<number>('player_set_track_volume', { collectionId, itemId, volume }),
  setMasterVolume: (collectionId: string, volume: number) =>
    invoke<number>('player_set_master_volume', { collectionId, volume }),
  setLimiter: (collectionId: string, enabled: boolean) =>
    invoke<void>('player_set_limiter', { collectionId, enabled }),
  playerFade: (
    collectionId: string,
    direction: 'in' | 'out',
    pauseAfter: boolean,
    blockAfter = false,
    itemId?: string
  ) =>
    invoke<void>('player_fade', {
      collectionId,
      direction,
      pauseAfter,
      blockAfter,
      itemId
    }),
  playerFadePauseBlock: (collectionId: string, itemId?: string) =>
    invoke<void>('player_fade_pause_block', { collectionId, itemId }),

  playlistsList: () => invoke<PlaylistSummary[]>('playlists_list'),
  playlistCreate: (title?: string) => invoke<Playlist>('playlist_create', { title }),
  playlistLoad: (id: string) => invoke<Playlist>('playlist_load', { id }),
  playlistRename: (id: string, title: string) =>
    invoke<Playlist>('playlist_rename', { id, title }),
  playlistDelete: (id: string) => invoke<void>('playlist_delete', { id }),
  playlistAddTracks: (playlistId: string, paths: string[], insertIndex?: number) =>
    invoke<Playlist>('playlist_add_tracks', { playlistId, paths, insertIndex }),
  playlistRemoveTrack: (playlistId: string, trackId: string) =>
    invoke<Playlist>('playlist_remove_track', { playlistId, trackId }),
  playlistReorder: (playlistId: string, trackIds: string[]) =>
    invoke<Playlist>('playlist_reorder', { playlistId, trackIds }),
  playlistGetState: (playlistId: string) =>
    invoke<PlaylistState>('playlist_get_state', { playlistId }),
  playlistGetStates: () => invoke<PlaylistState[]>('playlist_get_states'),
  playlistPlay: (playlistId: string, trackId?: string) =>
    invoke<void>('playlist_play', { playlistId, trackId }),
  playlistPause: (playlistId: string) =>
    invoke<void>('playlist_pause', { playlistId }),
  playlistStop: (playlistId: string) => invoke<void>('playlist_stop', { playlistId }),
  playlistNext: (playlistId: string) => invoke<void>('playlist_next', { playlistId }),
  playlistPrev: (playlistId: string) => invoke<void>('playlist_prev', { playlistId }),
  playlistFadeOutPause: (playlistId: string) =>
    invoke<void>('playlist_fade_out_pause', { playlistId }),
  playlistSetBookmarks: (playlistId: string, trackId: string, bookmarks: number[]) =>
    invoke<Playlist>('playlist_set_bookmarks', { playlistId, trackId, bookmarks }),
  playlistSeek: (playlistId: string, sec: number) =>
    invoke<void>('playlist_seek', { playlistId, sec }),
  playlistExportArchive: (playlistId: string, dest: string, trackIds?: string[]) =>
    invoke<string>('playlist_export_archive', { playlistId, dest, trackIds }),
  playlistImportArchive: (zipPath: string) =>
    invoke<Playlist>('playlist_import_archive', { zipPath }),
  playlistImportArchiveInto: (playlistId: string, zipPath: string, insertIndex?: number) =>
    invoke<Playlist>('playlist_import_archive_into', { playlistId, zipPath, insertIndex }),

  openWorkspaceWindow: (collectionId: string) =>
    invoke<void>('open_workspace_window', { collectionId }),
  openProjectorWindow: (collectionId: string, index: number) =>
    invoke<void>('open_projector_window', { collectionId, index }),
  previewToggle: () => invoke<boolean>('preview_toggle'),
  previewSetAlwaysOnTop: (enabled: boolean) =>
    invoke<boolean>('preview_set_always_on_top', { enabled }),
  checkRuntime: () => invoke<string[]>('check_runtime')
}

export function onEvent<T>(name: string, handler: (payload: T) => void): Promise<UnlistenFn> {
  return listen<T>(name, event => handler(event.payload))
}

export type {
  ArchiveProgress,
  Collection,
  CollectionChanged,
  CollectionSummary,
  ImportProgress,
  LoadResult,
  MonitorInfo,
  PlayerState,
  Playlist,
  PlaylistState,
  PlaylistSummary,
  StageState
}
