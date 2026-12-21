<!--
  PlaylistsView — отдельный от коллекций раздел аудиоплейлистов.
  Слева список плейлистов, справа — состав и плеер. Треки играют по очереди,
  после последнего запускается первый (повтор по кругу).
-->
<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { open as openDialog, save as saveDialog } from '@tauri-apps/plugin-dialog'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import type { UnlistenFn } from '@tauri-apps/api/event'
import { api, onEvent } from '../api'
import { showToast } from '../toast'
import type { ArchiveProgress, Playlist, PlaylistState, PlaylistSummary, PlaylistTrack } from '../types'
import Icon from '../components/Icon.vue'
import ConfirmDialog from '../components/ConfirmDialog.vue'
import ContextMenu, { type ContextMenuItem } from '../components/ContextMenu.vue'

import audioIcon from '../assets/audio.svg'
import playIcon from '../assets/play.svg'
import pauseIcon from '../assets/pause.svg'
import stopIcon from '../assets/stop.svg'
import dragIcon from '../assets/drag.svg'
import fadeOutBlockIcon from '../assets/fadeOutBlock.svg'
import prevIcon from '../assets/prev.svg'
import playlistIcon from '../assets/playlist.svg'
import renameIcon from '../assets/rename.svg'
import removeIcon from '../assets/remove.svg'
import nextIcon from '../assets/next.svg'
import closeIcon from '../assets/close.svg'
import exportIcon from '../assets/export.svg'

const playlists = ref<PlaylistSummary[]>([])
const selectedId = ref<string | null>(null)
const current = ref<Playlist | null>(null)
const playback = ref<PlaylistState>(emptyPlayback())
const search = ref('')
const loading = ref(true)
const busy = ref(false)
const error = ref('')
const archiveProgress = ref<{ phase: string; done: number; total: number } | null>(null)
const seekDraft = ref<number | null>(null)
const seekWrap = ref<HTMLElement | null>(null)
const seekHoverX = ref<number | null>(null)
const seekHoverSec = ref<number | null>(null)
const seekHoverWidth = ref(0)
const BOOKMARK_HIT_PX = 7

const trackArea = ref<HTMLElement | null>(null)
const draggingTrackId = ref<string | null>(null)
const dropTarget = ref<{ index: number; pos: 'before' | 'after' } | null>(null)
const osDragOver = ref(false)
const osDropPlaylistId = ref<string | null>(null)
const osDropSidebar = ref(false)
const playlistSidebar = ref<HTMLElement | null>(null)
/** Архивные файлы, перетаскиваемые из ОС (для подсветки зоны создания). */
let osDraggedArchives: string[] = []
let unlistenOsDrop: UnlistenFn | null = null

const titleModal = ref<{ mode: 'create' | 'rename'; id?: string; value: string } | null>(null)
const deleteTarget = ref<PlaylistSummary | null>(null)
/** Контекстное меню карточки плейлиста (ПКМ). */
const playlistMenu = ref<{ x: number; y: number; pl: PlaylistSummary } | null>(null)
/** Выбранные треки текущего плейлиста для частичного экспорта. */
const selectedTrackIds = ref<Set<string>>(new Set())

function isArchivePath(path: string): boolean {
  const lower = path.toLowerCase()
  return lower.endsWith('.m54.zip') || lower.endsWith('.m54a.zip')
}

function splitIncomingPaths(paths: string[]): { archives: string[]; files: string[] } {
  const archives: string[] = []
  const files: string[] = []
  for (const path of paths) {
    if (isArchivePath(path)) archives.push(path)
    else files.push(path)
  }
  return { archives, files }
}

let unlisteners: Array<() => void> = []

function emptyPlayback(playlistId = ''): PlaylistState {
  return {
    playlistId,
    active: false,
    trackId: null,
    index: null,
    position: 0,
    duration: 0,
    paused: true,
    playing: false
  }
}

function formatTime(sec: number): string {
  if (!Number.isFinite(sec) || sec < 0) return '0:00'
  const total = Math.floor(sec)
  const h = Math.floor(total / 3600)
  const m = Math.floor((total % 3600) / 60)
  const s = total % 60
  if (h > 0) return `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
  return `${m}:${String(s).padStart(2, '0')}`
}

function basename(p: string): string {
  return p.split(/[\\/]/).filter(Boolean).pop() || p
}

const filtered = computed(() => {
  const q = search.value.trim().toLowerCase()
  if (!q) return playlists.value
  return playlists.value.filter(p => p.title.toLowerCase().includes(q))
})

const currentTrack = computed<PlaylistTrack | null>(() => {
  const pl = current.value
  if (!pl) return null
  if (playback.value.trackId) {
    const found = pl.tracks.find(t => t.id === playback.value.trackId)
    if (found) return found
  }
  if (playback.value.index != null) {
    return pl.tracks[playback.value.index] ?? null
  }
  return null
})

const totalDuration = computed(() =>
  current.value ? current.value.tracks.reduce((sum, t) => sum + (t.duration || 0), 0) : 0
)

const displayPosition = computed(() =>
  seekDraft.value != null ? seekDraft.value : playback.value.position
)
const displayDuration = computed(() => playback.value.duration || currentTrack.value?.duration || 0)
const currentBookmarks = computed(() => {
  const dur = displayDuration.value
  return [...(currentTrack.value?.bookmarks ?? [])]
    .filter(b => Number.isFinite(b) && b >= 0 && (!dur || b <= dur + 0.001))
    .sort((a, b) => a - b)
})
const hoveredBookmarkIndex = computed(() => {
  if (seekHoverX.value == null || !seekHoverWidth.value || displayDuration.value <= 0) return -1
  let best = -1
  let bestDist = BOOKMARK_HIT_PX
  for (let i = 0; i < currentBookmarks.value.length; i++) {
    const bx = (currentBookmarks.value[i] / displayDuration.value) * seekHoverWidth.value
    const dist = Math.abs(bx - seekHoverX.value)
    if (dist <= bestDist) {
      best = i
      bestDist = dist
    }
  }
  return best
})

function onSeekPointerMove(e: PointerEvent) {
  const host = seekWrap.value
  if (!host) return
  const rect = host.getBoundingClientRect()
  if (rect.width <= 0 || displayDuration.value <= 0) {
    seekHoverX.value = null
    seekHoverSec.value = null
    return
  }
  const x = Math.max(0, Math.min(rect.width, e.clientX - rect.left))
  seekHoverWidth.value = rect.width
  seekHoverX.value = x
  seekHoverSec.value = (x / rect.width) * displayDuration.value
}

function onSeekPointerLeave() {
  seekHoverX.value = null
  seekHoverSec.value = null
}

function isTextTypingTarget(target: EventTarget | null): boolean {
  const el = target as HTMLElement | null
  if (!el) return false
  if (el.isContentEditable) return true
  if (el.tagName === 'TEXTAREA' || el.tagName === 'SELECT') return true
  if (el.tagName === 'INPUT') {
    const type = (el as HTMLInputElement).type
    return !['range', 'checkbox', 'radio', 'button'].includes(type)
  }
  return false
}

async function saveTrackBookmarks(trackId: string, bookmarks: number[]) {
  const id = selectedId.value
  const pl = current.value
  if (!id || !pl) return
  const track = pl.tracks.find(t => t.id === trackId)
  if (!track) return
  const previous = track.bookmarks ? [...track.bookmarks] : []
  track.bookmarks = bookmarks
  try {
    const updated = await api.playlistSetBookmarks(id, trackId, bookmarks)
    if (selectedId.value !== id) return
    const fresh = updated.tracks.find(t => t.id === trackId)
    const cur = current.value?.tracks.find(t => t.id === trackId)
    if (cur) cur.bookmarks = fresh?.bookmarks ?? bookmarks
  } catch (e) {
    track.bookmarks = previous
    error.value = `Не удалось сохранить закладку: ${e}`
  }
}

function onBookmarkKeydown(e: KeyboardEvent) {
  if (e.repeat || e.ctrlKey || e.metaKey || e.altKey) return
  const isH = e.code === 'KeyH' || e.key.toLowerCase() === 'h'
  if (!isH) return
  if (isTextTypingTarget(e.target)) return
  const track = currentTrack.value
  if (!track || seekHoverX.value == null || seekHoverSec.value == null) return
  if (displayDuration.value <= 0) return
  const idx = hoveredBookmarkIndex.value
  let next: number[]
  if (idx >= 0) {
    const targetSec = currentBookmarks.value[idx]
    next = (track.bookmarks ?? []).filter(b => Math.abs(b - targetSec) > 0.005)
  } else {
    const sec = Math.max(0, Math.min(displayDuration.value, seekHoverSec.value))
    if ((track.bookmarks ?? []).some(b => Math.abs(b - sec) < 0.05)) return
    next = [...(track.bookmarks ?? []), sec].sort((a, b) => a - b)
  }
  e.preventDefault()
  void saveTrackBookmarks(track.id, next)
}

watch(
  () => currentTrack.value?.id,
  () => {
    seekHoverX.value = null
    seekHoverSec.value = null
  }
)

/* --------------------------- Drag-and-drop ----------------------------- */
function setDropIndicatorForInsertIndex(insertIndex: number | null) {
  const list = current.value?.tracks ?? []
  if (insertIndex == null || !list.length) {
    dropTarget.value = null
    return
  }
  if (insertIndex >= list.length) {
    dropTarget.value = { index: list.length - 1, pos: 'after' }
  } else {
    dropTarget.value = { index: Math.max(0, insertIndex), pos: 'before' }
  }
}

/** Вычисляет позицию вставки (0..tracks.length) по координатам в CSS-пикселях. */
function insertIndexAtPoint(clientX: number, clientY: number): number | null {
  const area = trackArea.value
  if (!area) return null
  const areaRect = area.getBoundingClientRect()
  if (
    clientX < areaRect.left ||
    clientX > areaRect.right ||
    clientY < areaRect.top ||
    clientY > areaRect.bottom
  ) {
    return null
  }
  const list = current.value?.tracks ?? []
  if (!list.length) return 0
  const nodes = area.querySelectorAll<HTMLElement>('.pl-track')
  let index = 0
  for (const node of nodes) {
    const rect = node.getBoundingClientRect()
    if (clientY < rect.top + rect.height / 2) return index
    index++
  }
  return Math.min(index, list.length)
}

function playlistCardAtPoint(clientX: number, clientY: number): string | null {
  const el = document.elementFromPoint(clientX, clientY)
  const card = el?.closest<HTMLElement>('[data-playlist-id]')
  return card?.dataset.playlistId ?? null
}

function onTrackDragStart(e: DragEvent, track: PlaylistTrack) {
  draggingTrackId.value = track.id
  dropTarget.value = null
  if (e.dataTransfer) {
    e.dataTransfer.effectAllowed = 'move'
    e.dataTransfer.setData('text/plain', track.id)
    try {
      const row = (e.target as HTMLElement).closest<HTMLElement>('.pl-track')
      if (row) e.dataTransfer.setDragImage(row, 14, 14)
    } catch {
      /* setDragImage может быть недоступен */
    }
  }
}

function onTracksDragOver(e: DragEvent) {
  if (!draggingTrackId.value) return
  e.preventDefault()
  if (e.dataTransfer) e.dataTransfer.dropEffect = 'move'
  const index = insertIndexAtPoint(e.clientX, e.clientY)
  if (index == null) {
    dropTarget.value = null
    return
  }
  setDropIndicatorForInsertIndex(index)
}

function onTracksDragLeave(e: DragEvent) {
  if (!draggingTrackId.value) return
  const area = e.currentTarget as HTMLElement
  const related = e.relatedTarget as Node | null
  if (related && area.contains(related)) return
  dropTarget.value = null
}

function onTracksDrop(e: DragEvent) {
  if (!draggingTrackId.value) return
  e.preventDefault()
  const draggedId = draggingTrackId.value
  const index = insertIndexAtPoint(e.clientX, e.clientY)
  draggingTrackId.value = null
  dropTarget.value = null
  const pl = current.value
  if (!pl || !draggedId || index == null) return
  const list = pl.tracks
  const moving = list.find(t => t.id === draggedId)
  if (!moving) return
  const remaining = list.filter(t => t.id !== draggedId)
  const insertAt = list
    .slice(0, index)
    .filter(t => t.id !== draggedId).length
  const ordered = [...remaining]
  ordered.splice(Math.max(0, Math.min(insertAt, ordered.length)), 0, moving)
  const ids = ordered.map(t => t.id)
  const originalIds = list.map(t => t.id)
  if (ids.join('\u0001') === originalIds.join('\u0001')) return
  void applyReorder(pl.id, ids)
}

function onTrackDragEnd() {
  draggingTrackId.value = null
  dropTarget.value = null
}

async function applyReorder(id: string, ids: string[]) {
  try {
    const updated = await api.playlistReorder(id, ids)
    if (selectedId.value === id) current.value = updated
    await syncPlayback()
    await loadPlaylists()
  } catch (e) {
    error.value = String(e)
  }
}

function resetOsDropState() {
  document.body.classList.remove('drop-active')
  osDragOver.value = false
  osDropPlaylistId.value = null
  osDropSidebar.value = false
  dropTarget.value = null
  osDraggedArchives = []
}

function isPointInSidebar(clientX: number, clientY: number): boolean {
  const sidebar = playlistSidebar.value
  if (!sidebar) return false
  const rect = sidebar.getBoundingClientRect()
  return (
    clientX >= rect.left &&
    clientX <= rect.right &&
    clientY >= rect.top &&
    clientY <= rect.bottom
  )
}

async function setupOsDrop() {
  try {
    unlistenOsDrop = await getCurrentWebview().onDragDropEvent(event => {
      const payload = event.payload
      const dpr = window.devicePixelRatio || 1
      const point = 'position' in payload ? payload.position : null
      const x = point ? point.x / dpr : 0
      const y = point ? point.y / dpr : 0
      if (payload.type === 'enter') {
        const paths = (payload.paths || []).filter(Boolean)
        osDraggedArchives = paths.filter(isArchivePath)
      }
      if (payload.type === 'enter' || payload.type === 'over') {
        document.body.classList.add('drop-active')
        const inSidebar = isPointInSidebar(x, y)
        const draggingArchives = osDraggedArchives.length > 0
        if (inSidebar && draggingArchives) {
          // Архив над списком плейлистов — создадим новый плейлист.
          osDropSidebar.value = true
          osDropPlaylistId.value = null
          osDragOver.value = false
          dropTarget.value = null
        } else {
          osDropSidebar.value = false
          const cardId = playlistCardAtPoint(x, y)
          if (cardId) {
            osDropPlaylistId.value = cardId
            osDragOver.value = false
            dropTarget.value = null
          } else {
            osDropPlaylistId.value = null
            const idx = insertIndexAtPoint(x, y)
            osDragOver.value = idx != null
            setDropIndicatorForInsertIndex(idx)
          }
        }
      } else if (payload.type === 'leave') {
        resetOsDropState()
      } else if (payload.type === 'drop') {
        const inSidebar = isPointInSidebar(x, y)
        const cardId = playlistCardAtPoint(x, y)
        const targetId = cardId || selectedId.value
        const insertIndex = cardId ? null : insertIndexAtPoint(x, y)
        const paths = (payload.paths || []).filter(Boolean)
        const { archives, files } = splitIncomingPaths(paths)
        resetOsDropState()
        if (!paths.length) return
        if (inSidebar && archives.length) {
          void importDroppedPlaylists(archives)
          return
        }
        if (!targetId) {
          if (archives.length) {
            void importDroppedPlaylists(archives)
            return
          }
          error.value = 'Сначала создайте или выберите плейлист'
          return
        }
        void addTracksToPlaylist(targetId, archives.length ? paths : files, insertIndex, !!cardId)
      }
    })
  } catch (e) {
    console.warn('[dnd] onDragDropEvent unavailable:', e)
  }
}

/** Импортирует перетащенные в список архивы как новые плейлисты. */
async function importDroppedPlaylists(archives: string[]) {
  if (busy.value) return
  busy.value = true
  error.value = ''
  archiveProgress.value = { phase: 'import', done: 0, total: 0 }
  try {
    let last: Playlist | null = null
    let imported = 0
    for (const archivePath of archives) {
      last = await api.playlistImportArchive(archivePath)
      imported += 1
    }
    await loadPlaylists()
    if (last) await selectPlaylist(last.id)
    showToast(`Импортировано плейлистов: ${imported}`)
  } catch (e) {
    error.value = `Ошибка импорта: ${e}`
  } finally {
    busy.value = false
    archiveProgress.value = null
  }
}

async function loadPlaylists() {
  try {
    playlists.value = await api.playlistsList()
    if (selectedId.value && !playlists.value.some(p => p.id === selectedId.value)) {
      selectedId.value = null
      current.value = null
      playback.value = emptyPlayback()
    }
    if (!selectedId.value && playlists.value.length) {
      await selectPlaylist(playlists.value[0].id)
    }
  } catch (e) {
    error.value = `Не удалось загрузить плейлисты: ${e}`
  } finally {
    loading.value = false
  }
}

async function selectPlaylist(id: string) {
  if (selectedId.value !== id) selectedTrackIds.value = new Set()
  selectedId.value = id
  error.value = ''
  seekDraft.value = null
  try {
    const [pl, ps] = await Promise.all([api.playlistLoad(id), api.playlistGetState(id)])
    if (selectedId.value !== id) return
    current.value = pl
    pruneTrackSelection(pl)
    playback.value = ps || emptyPlayback(id)
  } catch (e) {
    error.value = `Не удалось открыть плейлист: ${e}`
  }
}

function pruneTrackSelection(pl: Playlist) {
  if (!selectedTrackIds.value.size) return
  const existing = new Set(pl.tracks.map(t => t.id))
  const next = new Set([...selectedTrackIds.value].filter(id => existing.has(id)))
  selectedTrackIds.value = next
}

async function reloadCurrent() {
  const id = selectedId.value
  if (!id) return
  try {
    const pl = await api.playlistLoad(id)
    if (selectedId.value === id) {
      current.value = pl
      pruneTrackSelection(pl)
    }
  } catch {
    /* плейлист мог быть удалён */
  }
}

async function syncPlayback() {
  const id = selectedId.value
  if (!id) return
  try {
    const ps = await api.playlistGetState(id)
    if (selectedId.value === id) playback.value = ps || emptyPlayback(id)
  } catch {
    /* ignore */
  }
}

function openPlaylistMenu(e: MouseEvent, pl: PlaylistSummary) {
  playlistMenu.value = { x: e.clientX, y: e.clientY, pl }
}

const playlistMenuItems = computed<ContextMenuItem[]>(() => {
  const menu = playlistMenu.value
  if (!menu) return []
  const pl = menu.pl
  return [
    { label: 'Открыть', icon: playIcon, action: () => void selectPlaylist(pl.id) },
    { separator: true, label: '' },
    {
      label: 'Переименовать',
      icon: renameIcon,
      action: () => {
        titleModal.value = { mode: 'rename', id: pl.id, value: pl.title }
      }
    },
    { label: 'Экспорт архива', icon: exportIcon, action: () => void exportPlaylist(pl) },
    { separator: true, label: '' },
    { label: 'Удалить плейлист', icon: removeIcon, danger: true, action: () => (deleteTarget.value = pl) }
  ]
})

function onArchiveProgressEvent(e: Event) {
  const detail = (e as CustomEvent).detail as ArchiveProgress | undefined
  if (!detail?.playlistId) return
  if (detail.phase !== 'export' && detail.phase !== 'import') return
  archiveProgress.value = { phase: detail.phase, done: detail.done, total: detail.total }
}

async function exportPlaylist(target: { id: string; title: string }, trackIds?: string[]) {
  error.value = ''
  try {
    const selected = trackIds?.length ? [...new Set(trackIds)] : undefined
    const currentTracks = current.value?.id === target.id ? current.value.tracks.length : null
    const partial =
      !!selected && (currentTracks == null || selected.length < currentTracks)
    const suffix = partial ? ` — выбранные (${selected!.length})` : ''
    const dest = await saveDialog({
      title: partial ? 'Экспорт выбранных треков в архив' : 'Экспорт плейлиста в архив',
      defaultPath: `${target.title.replace(/[\\/:*?"<>|]+/g, '_')}${suffix}.m54a.zip`,
      filters: [{ name: 'Архив плейлиста Media54', extensions: ['m54a.zip', 'zip'] }]
    })
    if (!dest) return
    busy.value = true
    archiveProgress.value = { phase: 'export', done: 0, total: 0 }
    await api.playlistExportArchive(target.id, dest, partial ? selected : undefined)
    showToast(
      partial
        ? `Экспортировано треков: ${selected!.length}`
        : `Плейлист «${target.title}» успешно экспортирован`
    )
  } catch (e) {
    error.value = `Ошибка экспорта: ${e}`
  } finally {
    busy.value = false
    archiveProgress.value = null
  }
}

async function importPlaylist() {
  error.value = ''
  try {
    const picked = await openDialog({
      title: 'Импорт архива плейлиста',
      multiple: false,
      filters: [{ name: 'Архив плейлиста Media54', extensions: ['m54a.zip', 'zip'] }]
    })
    if (!picked || Array.isArray(picked)) return
    busy.value = true
    archiveProgress.value = { phase: 'import', done: 0, total: 0 }
    const pl = await api.playlistImportArchive(picked)
    showToast(`Плейлист «${pl.title}» успешно импортирован`)
    await loadPlaylists()
    await selectPlaylist(pl.id)
  } catch (e) {
    error.value = `Ошибка импорта: ${e}`
  } finally {
    busy.value = false
    archiveProgress.value = null
  }
}

function openCreate() {
  titleModal.value = { mode: 'create', value: 'Новый плейлист' }
}

function openRename() {
  if (!current.value) return
  titleModal.value = { mode: 'rename', id: current.value.id, value: current.value.title }
}

function openDeleteCurrent() {
  const pl = current.value
  if (!pl) return
  deleteTarget.value =
    playlists.value.find(p => p.id === pl.id) || {
      id: pl.id,
      title: pl.title,
      trackCount: pl.tracks.length,
      totalDuration: totalDuration.value,
      updatedAt: pl.updatedAt
    }
}

async function submitTitle() {
  const modal = titleModal.value
  if (!modal) return
  const title = modal.value.trim()
  if (!title) return
  titleModal.value = null
  busy.value = true
  error.value = ''
  try {
    if (modal.mode === 'create') {
      const pl = await api.playlistCreate(title)
      await loadPlaylists()
      await selectPlaylist(pl.id)
    } else if (modal.id) {
      const pl = await api.playlistRename(modal.id, title)
      if (selectedId.value === pl.id) current.value = pl
      await loadPlaylists()
    }
  } catch (e) {
    error.value = String(e)
  } finally {
    busy.value = false
  }
}

async function confirmDelete() {
  const target = deleteTarget.value
  deleteTarget.value = null
  if (!target) return
  busy.value = true
  error.value = ''
  try {
    await api.playlistDelete(target.id)
    if (selectedId.value === target.id) {
      selectedId.value = null
      current.value = null
      playback.value = emptyPlayback()
    }
    await loadPlaylists()
  } catch (e) {
    error.value = String(e)
  } finally {
    busy.value = false
  }
}

async function addTracksToPlaylist(
  id: string,
  paths: string[],
  insertIndex?: number | null,
  selectTarget = false
) {
  busy.value = true
  error.value = ''
  try {
    const { archives, files } = splitIncomingPaths(paths)
    let idx = insertIndex ?? undefined
    let pl: Playlist | null = null
    let addedFromArchives = 0
    for (const archivePath of archives) {
      const before = current.value?.id === id ? current.value.tracks.length : null
      const updated = await api.playlistImportArchiveInto(id, archivePath, idx)
      if (idx != null && before != null) idx += Math.max(0, updated.tracks.length - before)
      pl = updated
      addedFromArchives += 1
    }
    if (files.length) {
      pl = await api.playlistAddTracks(id, files, idx)
    }
    if (!pl) return
    if (selectTarget && selectedId.value !== id) {
      await loadPlaylists()
      await selectPlaylist(id)
    } else {
      if (selectedId.value === id) {
        current.value = pl
        pruneTrackSelection(pl)
      }
      await syncPlayback()
      await loadPlaylists()
    }
    if (addedFromArchives) {
      showToast(`Архивов добавлено в плейлист: ${addedFromArchives}`)
    }
  } catch (e) {
    error.value = `Не удалось добавить аудио: ${e}`
    try {
      await loadPlaylists()
      await reloadCurrent()
    } catch {
      /* ignore */
    }
  } finally {
    busy.value = false
  }
}

async function addTracks() {
  const id = selectedId.value
  if (!id) return
  error.value = ''
  try {
    const picked = await openDialog({
      title: 'Добавить аудио или архив .m54a.zip в плейлист',
      multiple: true,
      filters: [
        {
          name: 'Аудио и архивы Media54',
          extensions: ['mp3', 'wav', 'ogg', 'flac', 'm4a', 'aac', 'opus', 'wma', 'zip']
        }
      ]
    })
    if (!picked) return
    const paths = Array.isArray(picked) ? picked : [picked]
    if (!paths.length) return
    await addTracksToPlaylist(id, paths)
  } catch (e) {
    error.value = `Не удалось добавить аудио: ${e}`
  }
}

/* ----------------------- Выделение и частичный экспорт ----------------- */
function toggleTrackSelection(trackId: string) {
  const next = new Set(selectedTrackIds.value)
  if (next.has(trackId)) next.delete(trackId)
  else next.add(trackId)
  selectedTrackIds.value = next
}

function toggleSelectAllTracks() {
  const tracks = current.value?.tracks ?? []
  if (!tracks.length) return
  if (selectedTrackIds.value.size === tracks.length) {
    selectedTrackIds.value = new Set()
  } else {
    selectedTrackIds.value = new Set(tracks.map(t => t.id))
  }
}

function clearTrackSelection() {
  selectedTrackIds.value = new Set()
}

async function removeTrack(track: PlaylistTrack) {
  const id = selectedId.value
  if (!id) return
  error.value = ''
  try {
    const pl = await api.playlistRemoveTrack(id, track.id)
    if (selectedId.value === id) {
      current.value = pl
      pruneTrackSelection(pl)
    }
    await syncPlayback()
    await loadPlaylists()
  } catch (e) {
    error.value = String(e)
  }
}

async function moveTrack(index: number, delta: number) {
  const id = selectedId.value
  const pl = current.value
  if (!id || !pl) return
  const target = index + delta
  if (target < 0 || target >= pl.tracks.length) return
  const ids = pl.tracks.map(t => t.id)
  const [moved] = ids.splice(index, 1)
  ids.splice(target, 0, moved)
  await applyReorder(id, ids)
}

async function playTrack(track: PlaylistTrack) {
  const id = selectedId.value
  if (!id) return
  error.value = ''
  try {
    await api.playlistPlay(id, track.id)
    await syncPlayback()
  } catch (e) {
    error.value = `Не удалось воспроизвести: ${e}`
  }
}

async function togglePlay() {
  const id = selectedId.value
  if (!id) return
  if (!current.value?.tracks.length) return
  error.value = ''
  try {
    if (playback.value.active && playback.value.playing) {
      await api.playlistPause(id)
    } else {
      await api.playlistPlay(id)
    }
    await syncPlayback()
  } catch (e) {
    error.value = `Не удалось воспроизвести: ${e}`
  }
}

async function stopPlayback() {
  const id = selectedId.value
  if (!id) return
  try {
    await api.playlistStop(id)
    await syncPlayback()
  } catch (e) {
    error.value = String(e)
  }
}

async function nextTrack() {
  const id = selectedId.value
  if (!id || !current.value?.tracks.length) return
  try {
    await api.playlistNext(id)
    await syncPlayback()
  } catch (e) {
    error.value = String(e)
  }
}

async function prevTrack() {
  const id = selectedId.value
  if (!id || !current.value?.tracks.length) return
  try {
    await api.playlistPrev(id)
    await syncPlayback()
  } catch (e) {
    error.value = String(e)
  }
}

async function fadeOutPause() {
  const id = selectedId.value
  if (!id || !playback.value.playing) return
  error.value = ''
  try {
    await api.playlistFadeOutPause(id)
    await syncPlayback()
  } catch (e) {
    error.value = String(e)
  }
}

function onSeekInput(e: Event) {
  seekDraft.value = Number((e.target as HTMLInputElement).value)
}

async function onSeekChange(e: Event) {
  const id = selectedId.value
  const sec = Number((e.target as HTMLInputElement).value)
  seekDraft.value = null
  if (!id) return
  try {
    await api.playlistSeek(id, sec)
    await syncPlayback()
  } catch (e) {
    error.value = String(e)
  }
}

onMounted(async () => {
  const offs = await Promise.all([
    onEvent<PlaylistState>('playlist:state', payload => {
      if (payload.playlistId && payload.playlistId === selectedId.value) {
        playback.value = payload
      }
    }),
    onEvent('playlists:changed', () => {
      void loadPlaylists()
    }),
    onEvent<{ playlistId?: string }>('playlist:changed', payload => {
      if (payload?.playlistId && payload.playlistId === selectedId.value) {
        void reloadCurrent()
      }
    }),
    onEvent<{ playlistId?: string }>('playlist:deleted', payload => {
      if (payload?.playlistId && payload.playlistId === selectedId.value) {
        selectedId.value = null
        current.value = null
        playback.value = emptyPlayback()
      }
    })
  ])
  unlisteners = offs
  window.addEventListener('media54:archive-progress', onArchiveProgressEvent)
  window.addEventListener('keydown', onBookmarkKeydown)
  await setupOsDrop()
  await loadPlaylists()
})

onBeforeUnmount(() => {
  window.removeEventListener('media54:archive-progress', onArchiveProgressEvent)
  window.removeEventListener('keydown', onBookmarkKeydown)
  document.body.classList.remove('drop-active')
  unlistenOsDrop?.()
  unlistenOsDrop = null
  for (const off of unlisteners) {
    try {
      off()
    } catch {
      /* ignore */
    }
  }
  unlisteners = []
})
</script>

<template>
  <div class="playlists-view">
    <header class="pl-head">
      <div class="pl-brand">
        <div class="pl-logo"><Icon :src="playlistIcon" /></div>
        <div>
          <h1>Плейлисты</h1>
          <p class="muted">Аудиотреки по очереди, по кругу — отдельно от коллекций</p>
        </div>
      </div>
      <div class="pl-head-actions">
        <input
          v-model="search"
          type="search"
          class="search"
          placeholder="Поиск по плейлистам…"
          aria-label="Поиск плейлистов"
        />
        <button class="btn" :disabled="busy" @click="importPlaylist">
          Импорт архива
        </button>
        <button class="btn primary" :disabled="busy" @click="openCreate">
          + Новый плейлист
        </button>
      </div>
    </header>

    <div v-if="archiveProgress" class="archive-progress">
      {{ archiveProgress.phase === 'export' ? 'Экспорт плейлиста' : 'Импорт плейлиста' }}:
      {{ archiveProgress.done }} / {{ archiveProgress.total || '…' }}
    </div>

    <div v-if="error" class="error-banner">
      <span>{{ error }}</span>
      <button class="icon-btn" aria-label="Закрыть" @click="error = ''">
        <Icon :src="closeIcon" />
      </button>
    </div>

    <main class="pl-body">
      <aside
        ref="playlistSidebar"
        class="pl-sidebar"
        :class="{ 'archive-drop': osDropSidebar }"
      >
        <div v-if="loading" class="pl-empty muted">Загрузка…</div>
        <div v-else-if="!filtered.length" class="pl-empty muted">
          {{ playlists.length ? 'Ничего не найдено' : 'Плейлистов пока нет' }}
        </div>
        <div v-else class="pl-list">
          <article
            v-for="pl in filtered"
            :key="pl.id"
            class="pl-card"
            :class="{
              active: selectedId === pl.id,
              'drop-target': osDropPlaylistId === pl.id
            }"
            :data-playlist-id="pl.id"
            @click="selectPlaylist(pl.id)"
            @contextmenu.prevent.stop="openPlaylistMenu($event, pl)"
          >
            <div class="pl-card-icon"><Icon :src="playlistIcon" /></div>
            <div class="pl-card-info">
              <h3 :title="pl.title">{{ pl.title }}</h3>
              <p class="muted">
                Треков: {{ pl.trackCount }}
                <template v-if="pl.totalDuration">
                  · {{ formatTime(pl.totalDuration) }}
                </template>
              </p>
            </div>
          </article>
        </div>
      </aside>

      <section class="pl-main">
        <template v-if="current">
          <div class="pl-detail-head">
            <div class="pl-detail-title">
              <h2 :title="current.title">{{ current.title }}</h2>
              <p class="muted">
                Треков: {{ current.tracks.length }}
                <template v-if="totalDuration"> · {{ formatTime(totalDuration) }}</template>
                · <span class="loop-badge">повтор по кругу</span>
              </p>
            </div>
            <div class="pl-detail-actions">
              <button class="btn small" :disabled="busy" @click="addTracks">
                + Добавить аудио или архив
              </button>
              <template v-if="current.tracks.length">
                <button
                  v-if="selectedTrackIds.size"
                  class="btn small"
                  :disabled="busy"
                  @click="exportPlaylist(current, [...selectedTrackIds])"
                >
                  <Icon class="btn-icon" :src="exportIcon" /> Экспорт выбранных ({{
                    selectedTrackIds.size
                  }})
                </button>
                <button
                  class="btn small ghost"
                  :disabled="busy"
                  @click="toggleSelectAllTracks"
                >
                  {{
                    selectedTrackIds.size === current.tracks.length
                      ? 'Снять выделение'
                      : 'Выбрать все'
                  }}
                </button>
              </template>
              <button
                class="btn small ghost icon"
                data-tip="Переименовать"
                aria-label="Переименовать"
                @click="openRename"
              >
                <Icon :src="renameIcon" />
              </button>
              <button
                class="btn small ghost icon"
                data-tip="Экспорт всего плейлиста в архив"
                aria-label="Экспорт архива"
                :disabled="busy"
                @click="exportPlaylist(current)"
              >
                <Icon :src="exportIcon" />
              </button>
              <button
                class="btn small ghost icon danger-icon"
                data-tip="Удалить плейлист"
                aria-label="Удалить плейлист"
                @click="openDeleteCurrent"
              >
                <Icon :src="removeIcon" />
              </button>
            </div>
          </div>

          <div class="player-panel">
            <div class="player-now">
              <Icon class="player-track-icon" :src="audioIcon" />
              <div class="player-now-info">
                <div class="player-now-title">
                  {{
                    currentTrack
                      ? currentTrack.title
                      : current.tracks.length
                        ? 'Выберите трек или нажмите «Играть»'
                        : 'Плейлист пуст'
                  }}
                </div>
                <div class="player-now-sub muted">
                  <template v-if="playback.active">
                    {{ playback.paused ? 'Пауза' : 'Играет' }}
                    <template v-if="playback.index != null">
                      · трек {{ playback.index + 1 }} из {{ current.tracks.length }}
                    </template>
                  </template>
                  <template v-else-if="current.tracks.length">
                    Готов к воспроизведению
                  </template>
                </div>
              </div>
            </div>

            <div class="player-controls">
              <button
                class="btn small ghost icon"
                data-tip="Предыдущий трек"
                aria-label="Предыдущий трек"
                :disabled="!current.tracks.length"
                @click="prevTrack"
              >
                <Icon :src="prevIcon" />
              </button>
              <button
                class="btn primary player-play-btn"
                :data-tip="playback.playing ? 'Пауза' : 'Играть'"
                :aria-label="playback.playing ? 'Пауза' : 'Играть'"
                :disabled="!current.tracks.length"
                @click="togglePlay"
              >
                <Icon :src="playback.playing ? pauseIcon : playIcon" />
              </button>
              <button
                class="btn small ghost icon"
                data-tip="Следующий трек"
                aria-label="Следующий трек"
                :disabled="!current.tracks.length"
                @click="nextTrack"
              >
                <Icon :src="nextIcon" />
              </button>
              <button
                class="btn small ghost"
                data-tip="Стоп"
                aria-label="Стоп"
                :disabled="!playback.active"
                @click="stopPlayback"
              >
                <Icon :src="stopIcon" />
              </button>
              <button
                class="btn small ghost"
                data-tip="Плавно погасить звук и поставить на паузу"
                aria-label="Fade out пауза"
                :disabled="!playback.playing"
                @click="fadeOutPause"
              >
                <Icon :src="fadeOutBlockIcon" />
              </button>
            </div>

            <div class="player-progress">
              <span class="player-time">{{ formatTime(displayPosition) }}</span>
              <div
                ref="seekWrap"
                class="player-seek-wrap"
                @pointermove="onSeekPointerMove"
                @pointerleave="onSeekPointerLeave"
              >
                <input
                  class="player-range"
                  type="range"
                  min="0"
                  :max="Math.max(displayDuration, 0.001)"
                  step="0.1"
                  :value="displayPosition"
                  :disabled="!playback.active"
                  title="Наведите на точку и нажмите H, чтобы поставить или убрать закладку"
                  @input="onSeekInput"
                  @change="onSeekChange"
                />
                <div v-if="currentBookmarks.length" class="player-bookmarks" aria-hidden="true">
                  <span
                    v-for="(b, i) in currentBookmarks"
                    :key="`${i}-${b}`"
                    class="player-bookmark"
                    :class="{ hovered: i === hoveredBookmarkIndex }"
                    :style="{
                      left: `${Math.min(
                        100,
                        Math.max(0, (b / Math.max(displayDuration, 0.001)) * 100)
                      )}%`
                    }"
                  />
                </div>
              </div>
              <span class="player-time">{{ formatTime(displayDuration) }}</span>
            </div>
          </div>

          <div
            ref="trackArea"
            class="pl-tracks"
            :class="{ 'os-drop': osDragOver }"
            @dragover="onTracksDragOver"
            @dragleave="onTracksDragLeave"
            @drop="onTracksDrop"
          >
            <div v-if="!current.tracks.length" class="pl-empty muted">
              <p>В плейлисте пока нет аудиотреков.</p>
              <button class="btn primary" :disabled="busy" @click="addTracks">
                + Добавить аудио или архив
              </button>
            </div>
            <div v-else class="pl-track-list">
              <div
                v-for="(track, index) in current.tracks"
                :key="track.id"
                class="pl-track"
                :class="{
                  active: playback.trackId === track.id,
                  playing: playback.trackId === track.id && playback.playing,
                  dragging: draggingTrackId === track.id,
                  selected: selectedTrackIds.has(track.id),
                  'drop-before':
                    dropTarget && dropTarget.index === index && dropTarget.pos === 'before',
                  'drop-after':
                    dropTarget && dropTarget.index === index && dropTarget.pos === 'after'
                }"
                :title="track.path"
                @click="playTrack(track)"
              >
                <input
                  class="pl-track-check"
                  type="checkbox"
                  :checked="selectedTrackIds.has(track.id)"
                  :aria-label="`Выбрать трек «${track.title}»`"
                  @click.stop
                  @change="toggleTrackSelection(track.id)"
                />
                <Icon
                  class="pl-drag-handle no-select"
                  :src="dragIcon"
                  data-tip="Перетащить"
                  draggable="true"
                  @click.stop
                  @dragstart.stop="onTrackDragStart($event, track)"
                  @dragend.stop="onTrackDragEnd"
                />
                <span class="pl-track-index">
                  <template v-if="playback.trackId === track.id && playback.playing">
                    ▶
                  </template>
                  <template v-else>{{ index + 1 }}</template>
                </span>
                <Icon class="pl-track-icon" :src="audioIcon" />
                <div class="pl-track-info">
                  <div class="pl-track-title">{{ track.title }}</div>
                  <div class="pl-track-path muted">{{ basename(track.path) }}</div>
                </div>
                <span class="pl-track-time muted">{{ formatTime(track.duration) }}</span>
                <div class="pl-track-actions" @click.stop>
                  <button
                    class="btn small ghost"
                    title="Выше"
                    :disabled="index === 0"
                    @click="moveTrack(index, -1)"
                  >
                    ↑
                  </button>
                  <button
                    class="btn small ghost"
                    title="Ниже"
                    :disabled="index === current.tracks.length - 1"
                    @click="moveTrack(index, 1)"
                  >
                    ↓
                  </button>
                  <button
                    class="btn small ghost icon danger-icon"
                    data-tip="Убрать из плейлиста"
                    aria-label="Убрать из плейлиста"
                    @click="removeTrack(track)"
                  >
                    <Icon :src="closeIcon" />
                  </button>
                </div>
              </div>
            </div>
          </div>
        </template>

        <div v-else class="pl-empty big muted">
          <p class="empty-title">Плейлист не выбран</p>
          <p>Создайте новый плейлист или выберите существующий слева.</p>
          <button class="btn primary" :disabled="busy" @click="openCreate">
            + Новый плейлист
          </button>
        </div>
      </section>
    </main>

    <Teleport to="body">
      <div v-if="titleModal" class="modal-backdrop" @click.self="titleModal = null">
        <div class="modal title-modal">
          <header class="modal-head">
            <h2>
              {{ titleModal.mode === 'create' ? 'Новый плейлист' : 'Переименовать плейлист' }}
            </h2>
            <button class="icon-btn" aria-label="Закрыть" @click="titleModal = null">
              <Icon :src="closeIcon" />
            </button>
          </header>
          <div class="modal-body">
            <input
              v-model="titleModal.value"
              class="title-input"
              type="text"
              placeholder="Название плейлиста"
              autofocus
              @keydown.enter="submitTitle"
              @keydown.esc="titleModal = null"
            />
          </div>
          <footer class="modal-foot">
            <button class="btn ghost" @click="titleModal = null">Отмена</button>
            <button class="btn primary" :disabled="busy" @click="submitTitle">Сохранить</button>
          </footer>
        </div>
      </div>
    </Teleport>

    <ContextMenu
      v-if="playlistMenu"
      :x="playlistMenu.x"
      :y="playlistMenu.y"
      :items="playlistMenuItems"
      @close="playlistMenu = null"
    />

    <ConfirmDialog
      :open="!!deleteTarget"
      title="Удалить плейлист?"
      :message="`Плейлист «${deleteTarget?.title ?? ''}» будет удалён. Внешние аудиофайлы останутся на диске, скопированные из архива — удалятся.`"
      confirm-label="Удалить"
      danger
      @confirm="confirmDelete"
      @cancel="deleteTarget = null"
    />
  </div>
</template>

<style scoped>
.playlists-view {
  height: 100%;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  background:
    radial-gradient(900px 420px at 15% -10%, rgba(111, 227, 161, 0.09), transparent 60%),
    var(--bg);
}
.pl-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 18px;
  flex-wrap: wrap;
  padding: 22px 28px 18px;
  border-bottom: 1px solid var(--border);
  flex: none;
}
.pl-brand {
  display: flex;
  align-items: center;
  gap: 12px;
}
.pl-logo {
  width: 44px;
  height: 44px;
  border-radius: 12px;
  display: flex;
  align-items: center;
  justify-content: center;
  font-weight: 800;
  font-size: 20px;
  color: var(--accent-ink);
  background: linear-gradient(135deg, #a9f0c4, #3fc97e);
  box-shadow: 0 8px 24px rgba(63, 201, 126, 0.28);
}
.pl-logo .app-icon {
  width: 24px;
  height: 24px;
}
.pl-brand h1 {
  margin: 0;
  font-size: 19px;
  font-weight: 700;
}
.pl-brand p {
  margin: 2px 0 0;
  font-size: 12px;
}
.pl-head-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.search {
  width: 220px;
}
.archive-progress {
  padding: 7px 28px;
  font-size: 12px;
  color: var(--accent);
  background: rgba(111, 227, 161, 0.08);
  border-bottom: 1px solid var(--border);
  flex: none;
}
.error-banner {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  margin: 12px 28px 0;
  padding: 8px 12px;
  border-radius: 9px;
  background: rgba(255, 100, 100, 0.12);
  border: 1px solid rgba(255, 120, 120, 0.35);
  color: #ffb4b4;
  font-size: 13px;
  flex: none;
}
.pl-body {
  flex: 1;
  min-height: 0;
  display: flex;
  gap: 0;
  overflow: hidden;
}
.pl-sidebar {
  width: 290px;
  flex: none;
  border-right: 1px solid var(--border);
  overflow: auto;
  padding: 16px;
  transition: outline-color 0.15s, background 0.15s;
  outline: 2px dashed transparent;
  outline-offset: -6px;
}
.pl-sidebar.archive-drop {
  outline-color: var(--accent);
  background: rgba(111, 227, 161, 0.06);
}
.pl-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.pl-card {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 10px;
  border: 1px solid var(--border);
  border-radius: 11px;
  background: rgba(255, 255, 255, 0.025);
  cursor: pointer;
  transition: border-color 0.12s, background 0.12s;
}
.pl-card:hover {
  background: rgba(255, 255, 255, 0.06);
}
.pl-card.active {
  border-color: var(--accent);
  background: rgba(111, 227, 161, 0.1);
}
.pl-card.drop-target {
  border-color: var(--accent);
  background: rgba(111, 227, 161, 0.16);
  box-shadow: 0 0 0 2px rgba(111, 227, 161, 0.35);
}
.pl-card-icon {
  width: 32px;
  height: 32px;
  flex: none;
  border-radius: 8px;
  display: flex;
  align-items: center;
  justify-content: center;
  color: var(--accent);
  background: rgba(111, 227, 161, 0.1);
  font-size: 15px;
}
.pl-card-icon .app-icon {
  width: 18px;
  height: 18px;
}
.pl-card-info {
  flex: 1;
  min-width: 0;
}
.pl-card-info h3 {
  margin: 0;
  font-size: 13.5px;
  font-weight: 650;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.pl-card-info p {
  margin: 2px 0 0;
  font-size: 11px;
}
.pl-main {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  padding: 18px 24px 24px;
  gap: 14px;
}
.pl-detail-head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 14px;
  flex-wrap: wrap;
  flex: none;
}
.pl-detail-title {
  min-width: 0;
}
.pl-detail-title h2 {
  margin: 0;
  font-size: 18px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.pl-detail-title p {
  margin: 4px 0 0;
  font-size: 12px;
}
.loop-badge {
  color: var(--accent);
}
.pl-detail-actions {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-wrap: wrap;
}
.player-panel {
  flex: none;
  display: flex;
  flex-direction: column;
  gap: 12px;
  padding: 14px 16px;
  border: 1px solid var(--border);
  border-radius: 13px;
  background: var(--panel);
}
.player-now {
  display: flex;
  align-items: center;
  gap: 11px;
  min-width: 0;
}
.player-track-icon {
  width: 20px;
  height: 20px;
  flex: none;
  opacity: 0.8;
}
.player-now-info {
  min-width: 0;
}
.player-now-title {
  font-size: 14px;
  font-weight: 650;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.player-now-sub {
  margin-top: 2px;
  font-size: 11.5px;
}
.player-controls {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.player-play-btn {
  min-width: 58px;
  justify-content: center;
}
.player-progress {
  display: flex;
  align-items: center;
  gap: 10px;
}
.player-time {
  flex: none;
  width: 46px;
  font-size: 11px;
  color: var(--muted);
  font-variant-numeric: tabular-nums;
  text-align: center;
}
.player-seek-wrap {
  position: relative;
  flex: 1;
  min-width: 0;
  display: flex;
  align-items: center;
}
.player-range {
  flex: 1;
  width: 100%;
  min-width: 0;
  accent-color: var(--accent);
}
.player-bookmarks {
  position: absolute;
  inset: 0;
  pointer-events: none;
}
.player-bookmark {
  position: absolute;
  top: 50%;
  width: 2px;
  height: 18px;
  transform: translate(-50%, -50%);
  border-radius: 2px;
  background: rgba(255, 214, 138, 0.95);
  box-shadow: 0 0 5px rgba(255, 214, 138, 0.45);
}
.player-bookmark.hovered {
  width: 4px;
  background: #ff6969;
  box-shadow: 0 0 7px rgba(255, 105, 105, 0.85);
}
.pl-tracks {
  flex: 1;
  min-height: 0;
  overflow: auto;
  border-radius: 10px;
}
.pl-tracks.os-drop {
  outline: 2px dashed var(--accent);
  outline-offset: -4px;
  background: rgba(111, 227, 161, 0.04);
}
.pl-track-list {
  display: flex;
  flex-direction: column;
  gap: 5px;
}
.pl-track {
  position: relative;
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 8px 10px;
  border: 1px solid var(--border);
  border-radius: 9px;
  background: rgba(255, 255, 255, 0.025);
  cursor: pointer;
  transition: background 0.12s, border-color 0.12s;
}
.pl-track.drop-before::before,
.pl-track.drop-after::after {
  content: '';
  position: absolute;
  left: 4px;
  right: 4px;
  height: 3px;
  border-radius: 3px;
  background: var(--accent);
  box-shadow: 0 0 10px rgba(111, 227, 161, 0.8);
  z-index: 5;
  pointer-events: none;
}
.pl-track.drop-before::before {
  top: -4px;
}
.pl-track.drop-after::after {
  bottom: -4px;
}
.pl-track.dragging {
  opacity: 0.45;
}
.pl-track-check {
  width: 15px;
  height: 15px;
  flex: none;
  margin: 0;
  accent-color: var(--accent);
  cursor: pointer;
}
.pl-track.selected {
  border-color: rgba(111, 227, 161, 0.45);
  background: rgba(111, 227, 161, 0.07);
}
.pl-drag-handle {
  width: 12px;
  height: 12px;
  flex: none;
  opacity: 0.5;
  cursor: grab;
}
.pl-drag-handle:hover {
  opacity: 0.95;
}
.pl-track:hover {
  background: rgba(255, 255, 255, 0.07);
}
.pl-track.active {
  border-color: rgba(111, 227, 161, 0.5);
  background: rgba(111, 227, 161, 0.09);
}
.pl-track.playing .pl-track-title {
  color: var(--accent);
}
.pl-track-index {
  width: 22px;
  flex: none;
  text-align: center;
  font-size: 11px;
  color: var(--muted);
  font-variant-numeric: tabular-nums;
}
.pl-track.playing .pl-track-index {
  color: var(--accent);
}
.pl-track-icon {
  width: 15px;
  height: 15px;
  flex: none;
  opacity: 0.75;
}
.pl-track-info {
  flex: 1;
  min-width: 0;
}
.pl-track-title {
  font-size: 13px;
  font-weight: 600;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.pl-track-path {
  margin-top: 1px;
  font-size: 11px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.pl-track-time {
  flex: none;
  font-size: 11px;
  font-variant-numeric: tabular-nums;
}
.pl-track-actions {
  display: flex;
  align-items: center;
  gap: 3px;
  flex: none;
}
.pl-empty {
  padding: 14px;
  font-size: 13px;
  text-align: center;
}
.pl-empty.big {
  flex: 1;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 9px;
}
.pl-empty .empty-title {
  margin: 0;
  font-size: 16px;
  color: var(--text);
}
.pl-empty p {
  margin: 0;
}
.danger-icon:hover {
  color: #ff9c9c;
  border-color: rgba(255, 120, 120, 0.4);
}
.title-modal {
  width: min(440px, 92vw);
}
.title-input {
  width: 100%;
  font-size: 15px;
  padding: 9px 12px;
}
@media (max-width: 820px) {
  .pl-body {
    flex-direction: column;
    overflow: auto;
  }
  .pl-sidebar {
    width: auto;
    border-right: none;
    border-bottom: 1px solid var(--border);
    max-height: 200px;
  }
  .pl-main {
    overflow: visible;
  }
}
</style>
