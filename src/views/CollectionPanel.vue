<!--
  CollectionPanel — редактор коллекции: список треков, импорт и drag-and-drop,
  мультивыделение, контекстное меню, правая панель (сцена, дисплеи, мастер-
  громкость, VU, Preview, закрытие сцены).
--> 
<script setup lang="ts">
/**
 * CollectionPanel — редактор одной коллекции: список треков, импорт,
 * мультивыделение, drag-and-drop сортировка, контекстное меню и правая
 * панель управления сценой/громкостью/VU.
 *
 * Компонент монтируется на активную вкладку. Все изменения коллекции
 * сохраняются в Rust с debounce 300 мс (`collection_save`), а громкости
 * дополнительно сразу применяются к mpv командами `player_set_*_volume`.
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { open as openDialog, save as saveDialog } from '@tauri-apps/plugin-dialog'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import type { UnlistenFn } from '@tauri-apps/api/event'
import { api, assetForItem, assetUrl } from '../api'
import {
  appState,
  emptyPlayer,
  emptyStage,
  ensureCollectionState,
  loadWaveform,
  playerForItem,
  replaceTrackPlayers,
  waveformCache,
  waveformKey
} from '../state'
import type { ArchiveProgress, Collection, ImportProgress, LoadResult, Track } from '../types'
import Icon from '../components/Icon.vue'
import TrackCard from '../components/TrackCard.vue'
import ImportDialog from '../components/ImportDialog.vue'
import ContextMenu, { type ContextMenuItem } from '../components/ContextMenu.vue'
import ConfirmDialog from '../components/ConfirmDialog.vue'
import VolumeSlider from '../components/VolumeSlider.vue'
import VuMeter from '../components/VuMeter.vue'
import PdfPageThumb from '../components/PdfPageThumb.vue'
import VideoPreview from '../components/VideoPreview.vue'
import VideoPreviewDialog from '../components/VideoPreviewDialog.vue'
import TrimDialog from '../components/TrimDialog.vue'

import audioIcon from '../assets/audio.svg'
import videoIcon from '../assets/video.svg'
import imageIcon from '../assets/image.svg'
import presentationIcon from '../assets/presentation.svg'
import otherIcon from '../assets/other.svg'
import addIcon from '../assets/add.svg'
import labelIcon from '../assets/label.svg'
import playIcon from '../assets/play.svg'
import pauseIcon from '../assets/pause.svg'
import blockIcon from '../assets/block.svg'
import unblockIcon from '../assets/unblock.svg'
import pauseBlockIcon from '../assets/pause-block.svg'
import fadeInIcon from '../assets/fadeIn.svg'
import fadeOutIcon from '../assets/fadeOut.svg'
import fadeOutBlockIcon from '../assets/fadeOutBlock.svg'
import prevIcon from '../assets/prev.svg'
import nextIcon from '../assets/next.svg'
import limiterIcon from '../assets/limiter.svg'
import monitorIcon from '../assets/monitor.svg'
import closeIcon from '../assets/close.svg'
import exportIcon from '../assets/export.svg'

const props = defineProps<{
  collectionId: string
  windowLabel: string
}>()

const emit = defineEmits<{
  (e: 'title-change', title: string): void
}>()

ensureCollectionState(props.collectionId)
const stage = computed(() => appState.stages[props.collectionId] ?? emptyStage(props.collectionId))
const player = computed(() => {
  const itemId = stage.value.itemId
  return itemId ? playerForItem(props.collectionId, itemId) : emptyPlayer(props.collectionId)
})

/** Глубина debounce для сохранения коллекции (мс). */
const SAVE_DEBOUNCE_MS = 300

const collection = ref<Collection | null>(null)
const dir = ref('')
const missing = ref<Set<string>>(new Set())
const loading = ref(true)
const error = ref('')
const notifyMsg = ref('')
let notifyTimer: number | null = null

const selected = ref<Set<string>>(new Set())
const collapsed = ref<Set<string>>(new Set())
let lastClickedId: string | null = null

/* ----------------------------- Сохранение ------------------------------ */
let saveTimer: number | null = null
let savingPromise: Promise<void> | null = null
let dirty = false

function flash(message: string) {
  notifyMsg.value = message
  if (notifyTimer != null) window.clearTimeout(notifyTimer)
  notifyTimer = window.setTimeout(() => (notifyMsg.value = ''), 3600)
}

/** Отложенное сохранение (debounce), используется для ползунков громкости. */
function scheduleSave() {
  dirty = true
  if (saveTimer != null) window.clearTimeout(saveTimer)
  saveTimer = window.setTimeout(() => {
    saveTimer = null
    void flushSave()
  }, SAVE_DEBOUNCE_MS)
}

/** Немедленное сохранение коллекции в backend (атомарная запись JSON). */
async function flushSave() {
  if (!collection.value) return
  if (savingPromise) {
    await savingPromise
  }
  const snapshot: Collection = JSON.parse(JSON.stringify(collection.value))
  dirty = false
  savingPromise = api
    .collectionSave(snapshot, props.windowLabel)
    .catch(e => {
      error.value = `Ошибка сохранения: ${e}`
      flash(`Не удалось сохранить коллекцию: ${e}`)
    })
    .finally(() => {
      savingPromise = null
    })
  await savingPromise
}

/* ------------------------------ Загрузка ------------------------------- */
function applyLoad(res: LoadResult) {
  collection.value = res.collection
  dir.value = res.dir
  missing.value = new Set(res.missing || [])
  emit('title-change', res.collection.title)
}

async function reload() {
  const res = await api.collectionLoad(props.collectionId)
  applyLoad(res)
}

async function initialLoad() {
  loading.value = true
  error.value = ''
  try {
    await reload()
  } catch (e) {
    error.value = `Не удалось загрузить коллекцию: ${e}`
  } finally {
    loading.value = false
  }
}

/** События из других окон: перезагружаем коллекцию, если меняли её. */
function onExternalCollectionChanged(e: Event) {
  const detail = (e as CustomEvent).detail as { collectionId: string; sourceWindow?: string | null }
  if (!detail || detail.collectionId !== props.collectionId) return
  if (detail.sourceWindow === props.windowLabel) return
  void reload().catch(err => console.warn('[collection] reload failed', err))
}

/* ------------------------------ Модалки -------------------------------- */
const importDialog = ref<{ paths: string[]; insertIndex: number | null } | null>(null)
const importBusy = ref(false)
const importProgress = ref<ImportProgress | null>(null)
const archiveProgress = ref<ArchiveProgress | null>(null)
/** Модалка частичного экспорта выбранных треков в `.m54.zip`. */
const exportSelection = ref<{ ids: string[]; includeReferenced: boolean } | null>(null)
/** Диалог обрезки выбранного аудио/видео трека. */
const trimTargetId = ref<string | null>(null)
/** Модальное окно предпросмотра видео. */
const previewTargetId = ref<string | null>(null)
/** Идёт экспорт отдельного медиафайла (исходного или обработанного). */
const mediaExportBusy = ref(false)

function hasTrim(item: Track): boolean {
  const s = item.trimStart
  const e = item.trimEnd
  return (
    s != null &&
    e != null &&
    Number.isFinite(s) &&
    Number.isFinite(e) &&
    e > s + 0.001
  )
}

function itemDuration(item: Track): number {
  return item.media?.duration && item.media.duration > 0 ? item.media.duration : 0
}

const trimTarget = computed<Track | null>(() => {
  if (!trimTargetId.value) return null
  return items.value.find(i => i.id === trimTargetId.value) ?? null
})
const trimPeaks = computed<number[]>(() => {
  const item = trimTarget.value
  if (!item) return []
  return waveformCache[waveformKey(props.collectionId, item.id)] || []
})
const trimPreviewLoader = computed<((sec: number) => Promise<string | null>) | null>(() => {
  const item = trimTarget.value
  if (!item || item.type !== 'video' || missing.value.has(item.id)) return null
  return loadTrimPreview
})
async function loadTrimPreview(sec: number): Promise<string | null> {
  const item = trimTarget.value
  if (!item || item.type !== 'video') return null
  try {
    const path = await api.videoPreviewFrame(props.collectionId, item.id, sec, {
      width: 320,
      live: false
    })
    return assetUrl(path)
  } catch (e) {
    console.warn('[trim-preview] failed', e)
    return null
  }
}
const previewTarget = computed<Track | null>(() => {
  if (!previewTargetId.value) return null
  return items.value.find(i => i.id === previewTargetId.value) ?? null
})
const previewPeaks = computed<number[]>(() => {
  const item = previewTarget.value
  if (!item) return []
  return waveformCache[waveformKey(props.collectionId, item.id)] || []
})
const previewPoster = computed(() => {
  const item = previewTarget.value
  return item?.thumb ? assetForItem(dir.value, item.thumb) : ''
})

/** Является ли путь архивом коллекции/плейлиста Media54. */
function isArchivePath(path: string): boolean {
  const lower = path.toLowerCase()
  return lower.endsWith('.m54.zip') || lower.endsWith('.m54a.zip')
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 Б'
  const units = ['Б', 'КБ', 'МБ', 'ГБ', 'ТБ']
  let value = bytes
  let unit = 0
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024
    unit += 1
  }
  return `${value >= 10 || unit === 0 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`
}

function importPhaseLabel(phase?: string): string {
  switch (phase) {
    case 'copy':
      return 'Копирование'
    case 'pages':
      return 'Разбиение на страницы'
    case 'probe':
      return 'Анализ файла'
    case 'thumb':
      return 'Превью'
    case 'done':
      return 'Готово'
    default:
      return 'Импорт'
  }
}

function importStatusDetail(p: ImportProgress): string {
  const fileTotal = p.fileTotal || p.total || 1
  const fileIndex = p.fileIndex || p.done || 1
  const file = p.file ? `: ${p.file}` : ''
  if (p.phase === 'copy' && p.bytesTotal) {
    const percent = Math.min(100, Math.round(((p.bytesDone || 0) / p.bytesTotal) * 100))
    return `${importPhaseLabel(p.phase)} ${fileIndex}/${fileTotal}${file} — ${percent}% (${formatBytes(
      p.bytesDone || 0
    )} / ${formatBytes(p.bytesTotal)})`
  }
  if (p.phase === 'pages' && p.pageTotal) {
    return `${importPhaseLabel(p.phase)} ${fileIndex}/${fileTotal}${file} — ${p.pageDone || 0}/${
      p.pageTotal
    } стр.`
  }
  if (p.phase === 'done') {
    return `Готово ${fileIndex}/${fileTotal}${file}`
  }
  return `${importPhaseLabel(p.phase)} ${fileIndex}/${fileTotal}${file}`
}

function importOverallPercent(p: ImportProgress): number {
  const fileTotal = p.fileTotal || p.total || 1
  const fileIndex = p.fileIndex || p.done || 1
  let within = 0
  if (p.phase === 'copy' && p.bytesTotal) {
    within = ((p.bytesDone || 0) / p.bytesTotal) * 0.7
  } else if (p.phase === 'probe') {
    within = 0.7
  } else if (p.phase === 'pages' && p.pageTotal) {
    within = 0.7 + ((p.pageDone || 0) / p.pageTotal) * 0.25
  } else if (p.phase === 'thumb') {
    within = 0.95
  } else if (p.phase === 'done') {
    within = 1
  }
  const finished = Math.max(0, fileIndex - 1) + within
  return Math.max(0, Math.min(100, Math.round((finished / fileTotal) * 100)))
}
const deleteConfirm = ref<{ ids: string[] } | null>(null)
const renameTarget = ref<{ id: string; value: string } | null>(null)
/** Контекстное меню: координаты и id трека (null — клик по пустому месту). */
const contextMenu = ref<{ x: number; y: number; itemId: string | null } | null>(null)

const items = computed<Track[]>(() => collection.value?.items ?? [])

/* --------------------------- Мультивыделение --------------------------- */
function setSelected(ids: Iterable<string>) {
  selected.value = new Set(ids)
}
function toggleSelect(id: string) {
  const next = new Set(selected.value)
  if (next.has(id)) next.delete(id)
  else next.add(id)
  selected.value = next
  lastClickedId = id
}
function onTrackSelect(item: Track, e: MouseEvent) {
  const idx = items.value.findIndex(t => t.id === item.id)
  if (idx < 0) return
  if (e.shiftKey && lastClickedId) {
    const prevIdx = items.value.findIndex(t => t.id === lastClickedId)
    if (prevIdx >= 0) {
      const [from, to] = prevIdx < idx ? [prevIdx, idx] : [idx, prevIdx]
      const next = e.ctrlKey || e.metaKey ? new Set(selected.value) : new Set<string>()
      for (let i = from; i <= to; i++) next.add(items.value[i].id)
      selected.value = next
      return
    }
  }
  if (e.ctrlKey || e.metaKey) {
    toggleSelect(item.id)
    return
  }
  setSelected([item.id])
  lastClickedId = item.id
}
function clearSelection() {
  selected.value = new Set()
  lastClickedId = null
}

/** Выбирает метку и все элементы до следующей метки (не включая её). */
function selectLabelGroup(labelId: string) {
  const list = items.value
  const start = list.findIndex(i => i.id === labelId)
  if (start < 0) return
  const ids = new Set<string>()
  for (let i = start; i < list.length; i++) {
    if (i > start && list[i].type === 'label') break
    ids.add(list[i].id)
  }
  selected.value = ids
  lastClickedId = labelId
}

/* --------------------------- Раскрытие карточек ------------------------ */
function toggleExpand(id: string) {
  const next = new Set(collapsed.value)
  if (next.has(id)) next.delete(id)
  else next.add(id)
  collapsed.value = next
}

/* ---------------------------- Переименование --------------------------- */
function onRenameTrack(item: Track, title: string) {
  if (!collection.value) return
  item.title = title
  void flushSave()
}
function onTrackBookmarks(item: Track, bookmarks: number[]) {
  item.bookmarks = bookmarks
  void flushSave()
}

/* ---------------------- Обрезка, предпросмотр, дублирование -------------- */
function openTrim(item: Track) {
  if (item.type !== 'audio' && item.type !== 'video') return
  if (missing.value.has(item.id)) return
  trimTargetId.value = item.id
  void loadWaveform(props.collectionId, item.id)
}

function openPreview(item: Track) {
  if (item.type !== 'video') return
  if (missing.value.has(item.id)) return
  previewTargetId.value = item.id
  void loadWaveform(props.collectionId, item.id)
}

function applyTrim(itemId: string, start?: number, end?: number) {
  if (!collection.value) return
  const item = collection.value.items.find(i => i.id === itemId)
  if (!item) return
  trimTargetId.value = null
  if (start == null || end == null) {
    delete item.trimStart
    delete item.trimEnd
  } else {
    const dur = itemDuration(item)
    const s = Math.max(0, start)
    let e = end
    if (dur > 0) e = Math.min(dur, e)
    if (
      !Number.isFinite(s) ||
      !Number.isFinite(e) ||
      e <= s + 0.001 ||
      (dur > 0 && s <= 0.001 && e >= dur - 0.001)
    ) {
      delete item.trimStart
      delete item.trimEnd
    } else {
      item.trimStart = s
      item.trimEnd = e
    }
  }
  void flushSave()
  flash(hasTrim(item) ? 'Обрезка сохранена' : 'Обрезка снята')
}

function duplicateTrack(item: Track, targetIds?: string[]) {
  if (!collection.value) return
  const ids = new Set(targetIds && targetIds.length ? targetIds : [item.id])
  const list = collection.value.items
  const originals = list.filter(i => ids.has(i.id))
  if (!originals.length) return
  const clones = originals.map(original => {
    const clone: Track = JSON.parse(JSON.stringify(original)) as Track
    clone.id = uuid()
    clone.title = original.title ? `${original.title} (копия)` : 'Копия'
    return clone
  })
  if (originals.length > 1) {
    let lastIndex = -1
    list.forEach((i, idx) => {
      if (ids.has(i.id)) lastIndex = idx
    })
    list.splice(lastIndex + 1, 0, ...clones)
  } else {
    const idx = list.findIndex(i => i.id === originals[0].id)
    if (idx >= 0) list.splice(idx + 1, 0, ...clones)
  }
  void flushSave()
  flash(clones.length > 1 ? `Дублировано треков: ${clones.length}` : 'Трек продублирован')
}

function sourceExtension(item: Track): string {
  const path = item.source?.path ?? ''
  const match = /\.([A-Za-z0-9]+)$/.exec(path)
  if (match) return match[1].toLowerCase()
  if (item.type === 'audio') return 'mp3'
  if (item.type === 'image') return 'png'
  return 'mp4'
}

function sanitizeFilename(name: string): string {
  const cleaned = name.replace(/[\\/:*?"<>|]+/g, '_').trim()
  return cleaned || 'трек'
}

async function exportItemMedia(item: Track, processed: boolean) {
  if (item.type !== 'audio' && item.type !== 'video' && item.type !== 'image') return
  if (mediaExportBusy.value) return
  if (!item.source || missing.value.has(item.id)) {
    flash('Исходный файл трека не найден')
    return
  }
  try {
    await flushSave()
    const trimmed = hasTrim(item)
    const ext = sourceExtension(item)
    const suffix = processed ? ' (обработанное)' : trimmed ? ' (исходное)' : ''
    const kindLabel =
      item.type === 'video' ? 'Видео' : item.type === 'image' ? 'Изображение' : 'Аудио'
    const dest = await saveDialog({
      title: processed
        ? 'Экспорт обработанного файла'
        : trimmed
          ? 'Экспорт исходного файла'
          : 'Экспорт файла',
      defaultPath: `${sanitizeFilename(item.title)}${suffix}.${ext}`,
      filters: [
        {
          name: kindLabel,
          extensions: [ext]
        }
      ]
    })
    if (!dest) return
    const destPath = Array.isArray(dest) ? dest[0] : dest
    if (!destPath) return
    mediaExportBusy.value = true
    await api.exportItemMedia(props.collectionId, item.id, destPath, processed && trimmed)
    flash(
      processed && trimmed
        ? `Экспортировано обработанное: ${item.title}`
        : `Экспортировано: ${item.title}`
    )
  } catch (e) {
    error.value = `Ошибка экспорта: ${e}`
    flash(`Ошибка экспорта: ${e}`)
  } finally {
    mediaExportBusy.value = false
  }
}
function applyRenameModal() {
  const target = renameTarget.value
  renameTarget.value = null
  if (!target || !collection.value) return
  const item = collection.value.items.find(i => i.id === target.id)
  if (!item) return
  const title = target.value.trim()
  if (!title || title === item.title) return
  item.title = title
  void flushSave()
}

/* ------------------------------- Удаление ------------------------------ */
function requestDelete(ids: string[]) {
  if (!ids.length) return
  deleteConfirm.value = { ids: [...new Set(ids)] }
}
async function confirmDelete() {
  const req = deleteConfirm.value
  deleteConfirm.value = null
  if (!req || !collection.value) return
  const ids = new Set(req.ids)
  // Если удаляемый трек показан на проекторе — сначала закрываем сцену.
  if (
    stage.value.active &&
    stage.value.collectionId === props.collectionId &&
    stage.value.itemId &&
    ids.has(stage.value.itemId)
  ) {
    try {
      await api.stageClose(props.collectionId)
    } catch {
      /* сцена могла уже закрыться */
    }
  }
  collection.value.items = collection.value.items.filter(i => !ids.has(i.id))
  const nextSelected = new Set(selected.value)
  for (const id of ids) {
    nextSelected.delete(id)
    collapsed.value.delete(id)
  }
  selected.value = new Set(nextSelected)
  await flushSave()
  flash(`Удалено треков: ${ids.size}`)
}

/* ------------------------------ Добавление ----------------------------- */
const uuid = () =>
  typeof crypto !== 'undefined' && 'randomUUID' in crypto
    ? crypto.randomUUID()
    : `id-${Date.now()}-${Math.random().toString(16).slice(2)}`

/** Делит входящие пути на архивы Media54 и обычные медиафайлы. */
function splitIncomingPaths(paths: string[]): { archives: string[]; files: string[] } {
  const archives: string[] = []
  const files: string[] = []
  for (const path of paths) {
    if (isArchivePath(path)) archives.push(path)
    else files.push(path)
  }
  return { archives, files }
}

/**
 * Точка входа для файлов из диалога «Добавить файлы» и drag-and-drop из ОС:
 * архивы `.m54.zip` / `.m54a.zip` добавляются в текущую коллекцию как новые
 * треки, остальные файлы проходят обычный импорт через ImportDialog.
 */
async function handleIncomingPaths(paths: string[], insertIndex: number | null) {
  if (!collection.value || !paths.length || importBusy.value) return
  const { archives, files } = splitIncomingPaths(paths)
  if (archives.length) await runArchiveImport(archives, insertIndex)
  if (files.length) importDialog.value = { paths: files, insertIndex }
}

async function pickFiles(insertIndex: number | null = 0) {
  if (!collection.value || importBusy.value) return
  try {
    const picked = await openDialog({
      title: 'Добавить файлы или архив .m54.zip в коллекцию',
      multiple: true
    })
    if (!picked) return
    const paths = Array.isArray(picked) ? picked : [picked]
    if (!paths.length) return
    await handleIncomingPaths(paths, insertIndex)
  } catch (e) {
    flash(`Не удалось открыть диалог выбора файлов: ${e}`)
  }
}

/** Переносит только что добавленные элементы в позицию insertIndex. */
async function placeNewItems(beforeIds: Set<string>, insertIndex: number | null) {
  if (!collection.value || insertIndex == null) return
  const col = collection.value
  const added = col.items.filter(i => !beforeIds.has(i.id))
  if (!added.length) return
  col.items = col.items.filter(i => beforeIds.has(i.id))
  const at = Math.max(0, Math.min(insertIndex, col.items.length))
  col.items.splice(at, 0, ...added)
  await flushSave()
}

/**
 * Импорт файлов через backend. Новые элементы переносятся в указанную
 * позицию коллекции (начало, место drag-and-drop или «после трека» из
 * контекстного меню) и коллекция сохраняется ещё раз.
 */
async function runImport(
  paths: string[],
  mode: 'copy' | 'reference',
  insertIndex: number | null
) {
  if (!collection.value) return
  importBusy.value = true
  importProgress.value = {
    collectionId: props.collectionId,
    done: 0,
    total: paths.length,
    fileIndex: 1,
    fileTotal: paths.length,
    phase: 'copy',
    bytesDone: 0,
    bytesTotal: 0
  }
  const beforeIds = new Set(collection.value.items.map(i => i.id))
  try {
    await api.importFiles(props.collectionId, paths, mode, props.windowLabel)
    await reload()
    await placeNewItems(beforeIds, insertIndex)
    void refreshSummaries()
    flash(`Импортировано файлов: ${paths.length}`)
  } catch (e) {
    error.value = `Ошибка импорта: ${e}`
    flash(`Ошибка импорта: ${e}`)
    // часть файлов могла успеть импортироваться — синхронизируемся с диском
    try {
      await reload()
    } catch {
      /* ignore */
    }
  } finally {
    importBusy.value = false
    importProgress.value = null
  }
}

/** Импорт архивов Media54 как новых треков в существующую коллекцию. */
async function runArchiveImport(archives: string[], insertIndex: number | null) {
  if (!collection.value) return
  importBusy.value = true
  archiveProgress.value = {
    collectionId: props.collectionId,
    phase: 'import',
    done: 0,
    total: 0
  }
  const beforeIds = new Set(collection.value.items.map(i => i.id))
  let added = 0
  try {
    for (const zipPath of archives) {
      added += await api.importArchiveIntoCollection(props.collectionId, zipPath)
    }
    await reload()
    await placeNewItems(beforeIds, insertIndex)
    void refreshSummaries()
    flash(added ? `Добавлено треков из архива: ${added}` : 'В архиве нет треков')
  } catch (e) {
    error.value = `Ошибка импорта архива: ${e}`
    flash(`Ошибка импорта архива: ${e}`)
    try {
      await reload()
    } catch {
      /* ignore */
    }
  } finally {
    importBusy.value = false
    archiveProgress.value = null
  }
}

async function onImportConfirm(mode: 'copy' | 'reference') {
  const dialog = importDialog.value
  importDialog.value = null
  if (!dialog) return
  await runImport(dialog.paths, mode, dialog.insertIndex)
}

/* --------------------------- Экспорт выбранных ------------------------- */
function requestExportSelected(ids: string[]) {
  if (!ids.length) return
  exportSelection.value = { ids: [...new Set(ids)], includeReferenced: true }
}

async function confirmExportSelected() {
  const req = exportSelection.value
  exportSelection.value = null
  if (!req || !collection.value) return
  const base = collection.value.title.replace(/[\\/:*?"<>|]+/g, '_')
  const allSelected = req.ids.length === collection.value.items.length
  const suffix = allSelected ? '' : ` — выбранные (${req.ids.length})`
  try {
    const dest = await saveDialog({
      title: 'Экспорт выбранных треков в архив',
      defaultPath: `${base}${suffix}.m54.zip`,
      filters: [{ name: 'Архив Media54', extensions: ['m54.zip', 'zip'] }]
    })
    if (!dest) return
    importBusy.value = true
    archiveProgress.value = {
      collectionId: props.collectionId,
      phase: 'export',
      done: 0,
      total: 0
    }
    await api.exportArchive(props.collectionId, dest, req.includeReferenced, req.ids)
    flash(`Экспортировано треков: ${req.ids.length}`)
  } catch (e) {
    error.value = `Ошибка экспорта: ${e}`
    flash(`Ошибка экспорта: ${e}`)
  } finally {
    importBusy.value = false
    archiveProgress.value = null
  }
}

async function refreshSummaries() {
  // backend уже эмитит collections:changed после импорта; здесь подстраховка
  // для случая, когда launcher и workspace находятся в одном окне.
  window.dispatchEvent(new CustomEvent('media54:collections-changed'))
}

async function addLabelAt(insertIndex: number) {
  if (!collection.value) return
  const item: Track = {
    id: uuid(),
    type: 'label',
    title: 'Метка',
    volume: 1
  }
  const at = Math.max(0, Math.min(insertIndex, collection.value.items.length))
  collection.value.items.splice(at, 0, item)
  await flushSave()
  // Сразу открываем редактирование названия созданной метки.
  renameTarget.value = { id: item.id, value: item.title }
}

/* ------------------------- Контекстное меню ---------------------------- */
function openContextMenu(e: MouseEvent, item: Track | null) {
  if (item) {
    if (!selected.value.has(item.id)) {
      setSelected([item.id])
      lastClickedId = item.id
    }
  } else {
    clearSelection()
  }
  contextMenu.value = { x: e.clientX, y: e.clientY, itemId: item?.id ?? null }
}

function onListContextMenu(e: MouseEvent) {
  const target = e.target as HTMLElement
  if (target.closest('.track-wrap')) return
  openContextMenu(e, null)
}

const contextItems = computed<ContextMenuItem[]>(() => {
  const ctx = contextMenu.value
  if (!ctx) return []
  const idx = ctx.itemId ? items.value.findIndex(i => i.id === ctx.itemId) : items.value.length - 1
  const item = ctx.itemId ? items.value.find(i => i.id === ctx.itemId) : null
  const targets = item && selected.value.has(item.id) && selected.value.size > 1
    ? [...selected.value]
    : item
      ? [item.id]
      : []
  const singleMedia =
    !!item &&
    targets.length === 1 &&
    (item.type === 'audio' || item.type === 'video' || item.type === 'image')
  const trimmed = !!item && hasTrim(item)
  const mediaBlocked =
    !item ||
    !item.source ||
    missing.value.has(item.id) ||
    mediaExportBusy.value

  const mediaItems: ContextMenuItem[] = []
  if (singleMedia && item) {
    if (item.type === 'audio' || item.type === 'video') {
      mediaItems.push({
        label: 'Обрезка',
        disabled: missing.value.has(item.id),
        action: () => openTrim(item)
      })
    }
    if (item.type === 'video') {
      mediaItems.push({
        label: 'Предпросмотр',
        icon: videoIcon,
        disabled: missing.value.has(item.id),
        action: () => openPreview(item)
      })
    }
    if (trimmed) {
      mediaItems.push({
        label: 'Экспортировать исходное',
        icon: exportIcon,
        disabled: mediaBlocked,
        action: () => void exportItemMedia(item, false)
      })
      mediaItems.push({
        label: 'Экспортировать обработанное',
        icon: exportIcon,
        disabled: mediaBlocked,
        action: () => void exportItemMedia(item, true)
      })
    } else {
      mediaItems.push({
        label: 'Экспортировать',
        icon: exportIcon,
        disabled: mediaBlocked,
        action: () => void exportItemMedia(item, false)
      })
    }
  }

  return [
    { label: 'Добавить файл ниже', action: () => void pickFiles(idx + 1) },
    { label: 'Добавить метку ниже', action: () => void addLabelAt(idx + 1) },
    ...(item?.type === 'label'
      ? [
          {
            label: 'Выбрать группу',
            action: () => selectLabelGroup(item.id)
          }
        ]
      : []),
    { separator: true, label: '' },
    {
      label: 'Переименовать',
      disabled: !item,
      action: () => {
        if (item) renameTarget.value = { id: item.id, value: item.title }
      }
    },
    {
      label: 'Дублировать',
      disabled: !targets.length,
      action: () => {
        if (item) duplicateTrack(item, targets)
      }
    },
    ...(mediaItems.length ? [{ separator: true, label: '' }, ...mediaItems] : []),
    { separator: true, label: '' },
    {
      label: targets.length > 1 ? `Экспорт выбранных (${targets.length})` : 'Экспорт трека в архив',
      icon: exportIcon,
      disabled: !targets.length || importBusy.value,
      action: () => requestExportSelected(targets)
    },
    { separator: true, label: '' },
    {
      label: targets.length > 1 ? `Удалить выбранные (${targets.length})` : 'Удалить',
      danger: true,
      disabled: !targets.length,
      action: () => requestDelete(targets)
    }
  ]
})

/* --------------------------- Drag-and-drop ----------------------------- */
const draggingIds = ref<string[]>([])
const dropTarget = ref<{ index: number; pos: 'before' | 'after' } | null>(null)
const tracksArea = ref<HTMLElement | null>(null)
const osDragOver = ref(false)

function setDropIndicatorForInsertIndex(insertIndex: number | null) {
  const list = collection.value?.items ?? []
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

/** Вычисляет позицию вставки (0..items.length) по координатам в CSS-пикселях. */
function insertIndexAtPoint(clientX: number, clientY: number): number | null {
  const area = tracksArea.value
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
  const list = collection.value?.items ?? []
  if (!list.length) return 0
  const nodes = area.querySelectorAll<HTMLElement>('.track-wrap')
  let index = 0
  for (const node of nodes) {
    const rect = node.getBoundingClientRect()
    if (clientY < rect.top + rect.height / 2) return index
    index++
  }
  return Math.min(index, list.length)
}

function insertIndexFromPhysical(position: { x: number; y: number } | undefined): number | null {
  if (!position) return null
  const dpr = window.devicePixelRatio || 1
  return insertIndexAtPoint(position.x / dpr, position.y / dpr)
}

function onDragStart(e: DragEvent, item: Track, _idx: number) {
  // Если перетаскиваемый трек входит в множественное выделение — двигаем
  // всю группу, иначе только его.
  const ids =
    selected.value.has(item.id) && selected.value.size > 1
      ? items.value.filter(i => selected.value.has(i.id)).map(i => i.id)
      : [item.id]
  draggingIds.value = ids
  dropTarget.value = null
  if (e.dataTransfer) {
    e.dataTransfer.effectAllowed = 'move'
    e.dataTransfer.setData('text/plain', item.id)
    try {
      e.dataTransfer.setDragImage(
        (e.target as HTMLElement).parentElement || (e.target as HTMLElement),
        12,
        12
      )
    } catch {
      /* setDragImage может быть недоступен */
    }
  }
}

function onTracksDragOver(e: DragEvent) {
  if (!draggingIds.value.length) return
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
  if (!draggingIds.value.length) return
  const area = e.currentTarget as HTMLElement
  const related = e.relatedTarget as Node | null
  if (related && area.contains(related)) return
  dropTarget.value = null
}

function onTracksDrop(e: DragEvent) {
  if (!draggingIds.value.length) return
  e.preventDefault()
  const dragged = new Set(draggingIds.value)
  const index = insertIndexAtPoint(e.clientX, e.clientY)
  draggingIds.value = []
  dropTarget.value = null
  if (!collection.value || !dragged.size || index == null) return

  const list = collection.value.items
  const moving = list.filter(i => dragged.has(i.id))
  const remaining = list.filter(i => !dragged.has(i.id))
  // Сколько НЕперетаскиваемых элементов стояло до точки вставки — это и есть
  // позиция вставки в списке без перетаскиваемых элементов.
  const insertAt = list
    .slice(0, index)
    .filter(i => !dragged.has(i.id)).length
  remaining.splice(Math.max(0, Math.min(insertAt, remaining.length)), 0, ...moving)
  collection.value.items = remaining
  void flushSave()
}

function onDragEnd() {
  draggingIds.value = []
  dropTarget.value = null
}

/* ---------------------- Drag-and-drop файлов из ОС --------------------- */
let unlistenDragDrop: UnlistenFn | null = null

async function setupOsDrop() {
  try {
    unlistenDragDrop = await getCurrentWebview().onDragDropEvent(event => {
      const payload = event.payload
      if (payload.type === 'enter' || payload.type === 'over') {
        document.body.classList.add('drop-active')
        osDragOver.value = true
        const index = insertIndexFromPhysical(payload.position)
        setDropIndicatorForInsertIndex(index)
      } else if (payload.type === 'leave') {
        document.body.classList.remove('drop-active')
        osDragOver.value = false
        dropTarget.value = null
      } else if (payload.type === 'drop') {
        const index = insertIndexFromPhysical(payload.position)
        document.body.classList.remove('drop-active')
        osDragOver.value = false
        dropTarget.value = null
        const paths = (payload.paths || []).filter(Boolean)
        if (paths.length) {
          // Если отпустить вне списка треков — импортируем в начало/конец
          // безопасно: в конец, как раньше; внутри списка — в точное место.
          void handleIncomingPaths(paths, index ?? items.value.length)
        }
      }
    })
  } catch (e) {
    console.warn('[dnd] onDragDropEvent unavailable:', e)
  }
}

/* ------------------------- Громкость и playback ------------------------ */
function onTrackVolume(item: Track, value: number) {
  item.volume = value
  scheduleSave()
  api.setTrackVolume(props.collectionId, item.id, value).catch(e => {
    console.warn('[volume] track failed', e)
  })
}

function onMasterVolume(value: number) {
  if (!collection.value) return
  collection.value.masterVolume = value
  scheduleSave()
  api.setMasterVolume(props.collectionId, value).catch(e => {
    console.warn('[volume] master failed', e)
  })
}

function onToggleLimiter() {
  if (!collection.value) return
  const enabled = collection.value.limiter === false
  collection.value.limiter = enabled
  scheduleSave()
  api.setLimiter(props.collectionId, enabled).catch(e => {
    flash(`Не удалось переключить limiter: ${e}`)
  })
}

async function onFade(direction: 'in' | 'out') {
  try {
    if (direction === 'out') {
      // Обычный Fade out: плавное затухание и пауза, без заглушения.
      if (activeHere.value) {
        await api.playerFade(props.collectionId, 'out', true, false)
      } else if (activeTrack.value && (activeTrack.value.type === 'audio' || activeTrack.value.type === 'video')) {
        await api.stageShowItem(props.collectionId, activeTrack.value.id, { autoplay: true, reveal: true })
        await api.playerFade(props.collectionId, 'out', true, false)
      } else {
        flash('Fade недоступен: сцена пуста')
      }
    } else {
      if (!activeHere.value) return
      if (stage.value.blocked) await api.stageSetBlocked(props.collectionId, false)
      await api.playerFade(props.collectionId, 'in', false, false)
    }
  } catch (e) {
    flash(`Fade недоступен: ${e}`)
  }
}

async function onFadeOutPauseBlock() {
  try {
    // Новая кнопка: Fade out + пауза + заглушение сцены одним действием.
    if (activeHere.value) {
      await api.playerFadePauseBlock(props.collectionId)
    } else if (activeTrack.value && (activeTrack.value.type === 'audio' || activeTrack.value.type === 'video')) {
      await api.stageShowItem(props.collectionId, activeTrack.value.id, { autoplay: true, reveal: true })
      await api.playerFadePauseBlock(props.collectionId)
    } else {
      flash('Fade out + пауза + заглушить недоступен: сцена пуста')
    }
  } catch (e) {
    flash(`Fade недоступен: ${e}`)
  }
}

async function closeStage() {
  try {
    await api.stageClose(props.collectionId)
  } catch (e) {
    flash(String(e))
  }
}

async function setPage(page: number) {
  try {
    await api.stageSetPage(props.collectionId, page)
  } catch (e) {
    flash(String(e))
  }
}

async function openProjector(index: number) {
  try {
    await api.openProjectorWindow(props.collectionId, index)
  } catch (e) {
    flash(`Не удалось открыть окно проектора: ${e}`)
  }
}

/* ------------------------------ Правая панель -------------------------- */
const activeHere = computed(
  () => stage.value.active && stage.value.collectionId === props.collectionId
)
const activePlayerHere = computed(
  () =>
    player.value.active &&
    player.value.collectionId === props.collectionId &&
    player.value.itemId === stage.value.itemId
)
const activeVideoHere = computed(
  () => activeHere.value && stage.value.kind === 'video' && !!stage.value.itemId
)
const activeTrack = computed<Track | null>(() => {
  if (!collection.value || !stage.value.itemId) return null
  return collection.value.items.find(i => i.id === stage.value.itemId) ?? null
})
const activePeaks = computed<number[]>(() => {
  if (!activeTrack.value) return []
  return waveformCache[waveformKey(props.collectionId, activeTrack.value.id)] || []
})

// Подгружаем waveform для активного трека, чтобы работал VU-метр.
watch(
  () => [stage.value.active, stage.value.collectionId, stage.value.itemId, props.collectionId],
  () => {
    if (activeHere.value && activeTrack.value && (activeTrack.value.type === 'audio' || activeTrack.value.type === 'video')) {
      void loadWaveform(props.collectionId, activeTrack.value.id)
    }
  },
  { immediate: true }
)

const stageIcon = computed(() => {
  switch (stage.value.kind) {
    case 'audio':
      return audioIcon
    case 'video':
      return videoIcon
    case 'image':
      return imageIcon
    case 'presentation':
      return presentationIcon
    default:
      return otherIcon
  }
})

const isPresentationActive = computed(
  () => activeHere.value && stage.value.kind === 'presentation'
)
const pagesCount = computed(() => Math.max(1, stage.value.pages || 1))
const stagePage = computed(() => Math.max(1, stage.value.page || 1))

async function togglePause() {
  if (!activePlayerHere.value) return
  try {
    if (player.value.playing && !stage.value.blocked) {
      await api.stagePause(props.collectionId)
    } else {
      // «Пауза/Продолжить» поверх заглушённой сцены — это «Показать» и
      // продолжить: отдельная команда атомарно снимает заглушение и resume.
      await api.stageResumeReveal(props.collectionId)
    }
  } catch (e) {
    flash(String(e))
  }
}

async function toggleBlocked() {
  if (!activeHere.value) return
  try {
    await api.stageSetBlocked(props.collectionId, !stage.value.blocked)
  } catch (e) {
    flash(String(e))
  }
}

async function pauseAndBlock() {
  if (!activeHere.value) return
  try {
    await api.stagePauseAndBlock(props.collectionId)
  } catch (e) {
    flash(String(e))
  }
}

async function syncPlaybackState() {
  try {
    const [st, states] = await Promise.all([
      api.stageGet(props.collectionId),
      api.playersGetStates(props.collectionId)
    ])
    if (st) appState.stages[props.collectionId] = st
    replaceTrackPlayers(props.collectionId, states || [])
  } catch (e) {
    console.warn('[stage] initial state failed', e)
  }
}

/* -------------------- Список включённых треков ------------------------- */
const panelRoot = ref<HTMLElement | null>(null)
const highlightedId = ref<string | null>(null)
let highlightTimer: number | null = null

const enabledTracks = computed(() => {
  const map = appState.trackPlayers[props.collectionId] || {}
  return items.value
    .filter(
      item =>
        (item.type === 'audio' || item.type === 'video') &&
        map[item.id]?.active === true
    )
    .map(item => {
      const ps = map[item.id]
      return {
        item,
        playing: !!ps.playing,
        paused: !!ps.paused,
        position: ps.position || 0,
        duration: ps.duration || item.media?.duration || 0,
        onStage:
          activeHere.value &&
          stage.value.itemId === item.id &&
          (stage.value.kind === 'video' || stage.value.kind === 'audio')
      }
    })
})

function focusTrack(itemId: string) {
  highlightedId.value = itemId
  if (highlightTimer != null) window.clearTimeout(highlightTimer)
  highlightTimer = window.setTimeout(() => {
    highlightedId.value = null
    highlightTimer = null
  }, 1800)
  void nextTick(() => {
    const el = panelRoot.value?.querySelector<HTMLElement>(
      `[data-track-id="${itemId}"]`
    )
    el?.scrollIntoView({ behavior: 'smooth', block: 'center' })
  })
}

function formatTime(sec: number): string {
  if (!Number.isFinite(sec) || sec < 0) sec = 0
  const m = Math.floor(sec / 60)
  const s = Math.floor(sec % 60)
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
}

/* ------------------------------- Клавиатура ---------------------------- */
function isTypingTarget(target: EventTarget | null): boolean {
  const el = target as HTMLElement | null
  if (!el) return false
  const tag = el.tagName
  return tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || el.isContentEditable
}

function onKeydown(e: KeyboardEvent) {
  if (isTypingTarget(e.target)) return
  if (e.key === 'Escape') {
    if (contextMenu.value) contextMenu.value = null
    else if (selected.value.size) clearSelection()
    return
  }
  if (e.key === 'PageDown' && isPresentationActive.value) {
    e.preventDefault()
    if (stagePage.value < pagesCount.value) void setPage(Math.min(pagesCount.value, stagePage.value + 1))
    return
  }
  if (e.key === 'PageUp' && isPresentationActive.value) {
    e.preventDefault()
    if (stagePage.value > 1) void setPage(Math.max(1, stagePage.value - 1))
    return
  }
  if (e.key === 'Home' && isPresentationActive.value) {
    e.preventDefault()
    void setPage(1)
    return
  }
  if (e.key === 'End' && isPresentationActive.value) {
    e.preventDefault()
    void setPage(pagesCount.value)
    return
  }
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'a') {
    e.preventDefault()
    setSelected(items.value.map(i => i.id))
  }
}

/* ---------------------------- Жизненный цикл --------------------------- */
function onBeforeUnload() {
  if (saveTimer != null) {
    window.clearTimeout(saveTimer)
    saveTimer = null
    void flushSave()
  }
}

function onImportProgressEvent(e: Event) {
  const detail = (e as CustomEvent).detail as ImportProgress
  if (detail?.collectionId === props.collectionId) {
    importProgress.value = detail
  }
}

function onArchiveProgressEvent(e: Event) {
  const detail = (e as CustomEvent).detail as ArchiveProgress | undefined
  if (detail?.collectionId !== props.collectionId) return
  archiveProgress.value = detail
}

onMounted(async () => {
  window.addEventListener('media54:collection-changed', onExternalCollectionChanged)
  window.addEventListener('media54:import-progress', onImportProgressEvent)
  window.addEventListener('media54:archive-progress', onArchiveProgressEvent)
  window.addEventListener('keydown', onKeydown)
  window.addEventListener('beforeunload', onBeforeUnload)
  void setupOsDrop()
  void syncPlaybackState()
  await initialLoad()
  void refreshSummaries()
})

onBeforeUnmount(() => {
  window.removeEventListener('media54:collection-changed', onExternalCollectionChanged)
  window.removeEventListener('media54:import-progress', onImportProgressEvent)
  window.removeEventListener('media54:archive-progress', onArchiveProgressEvent)
  window.removeEventListener('keydown', onKeydown)
  window.removeEventListener('beforeunload', onBeforeUnload)
  document.body.classList.remove('drop-active')
  osDragOver.value = false
  unlistenDragDrop?.()
  if (notifyTimer != null) window.clearTimeout(notifyTimer)
  if (highlightTimer != null) window.clearTimeout(highlightTimer)
  if (saveTimer != null) {
    window.clearTimeout(saveTimer)
    saveTimer = null
  }
  if (dirty) void flushSave()
})
</script>

<template>
  <div ref="panelRoot" class="collection-panel">
    <div v-if="loading" class="panel-state muted">Загрузка коллекции…</div>
    <div v-else-if="error && !collection" class="panel-state error-text">
      <p>{{ error }}</p>
      <button class="btn" @click="initialLoad">Повторить</button>
    </div>

    <template v-else-if="collection">
      <!-- Верхняя панель коллекции -->
      <header class="collection-toolbar">
        <div class="collection-heading">
          <h2 :title="collection.title">{{ collection.title }}</h2>
          <span class="muted item-count">Треков: {{ collection.items.length }}</span>
        </div>
        <div class="toolbar-actions">
          <div v-if="importBusy" class="import-status">
            <div class="import-status-row">
              <span class="import-status-text">
                {{
                  importProgress
                    ? importStatusDetail(importProgress)
                    : archiveProgress
                      ? `${archiveProgress.phase === 'export' ? 'Экспорт архива' : 'Импорт архива'}: ${
                          archiveProgress.done
                        } / ${archiveProgress.total || '…'}`
                      : 'Импорт…'
                }}
              </span>
              <span v-if="importProgress" class="import-status-percent">
                {{ importOverallPercent(importProgress) }}%
              </span>
            </div>
            <div class="import-progress-bar">
              <div
                class="import-progress-fill"
                :style="{
                  width: `${
                    importProgress
                      ? importOverallPercent(importProgress)
                      : archiveProgress && archiveProgress.total
                        ? Math.round((archiveProgress.done / archiveProgress.total) * 100)
                        : 0
                  }%`
                }"
              />
            </div>
          </div>
          <button
            v-if="selected.size"
            class="btn small"
            :disabled="importBusy"
            @click="requestExportSelected([...selected])"
          >
            <Icon class="btn-icon" :src="exportIcon" /> Экспорт выбранных ({{ selected.size }})
          </button>
          <button
            v-if="selected.size"
            class="btn small danger"
            @click="requestDelete([...selected])"
          >
            Удалить выбранные ({{ selected.size }})
          </button>
          <button v-if="selected.size" class="btn small ghost" @click="clearSelection">
            Снять выделение
          </button>
          <button class="btn small" :disabled="importBusy" @click="pickFiles(0)">
            <Icon class="btn-icon" :src="addIcon" /> Добавить файлы
          </button>
          <button class="btn small" :disabled="importBusy" @click="addLabelAt(0)">
            <Icon class="btn-icon" :src="labelIcon" /> Добавить метку
          </button>
        </div>
      </header>

      <div class="panel-columns">
        <!-- Список треков -->
        <main
          ref="tracksArea"
          class="tracks-area"
          @contextmenu.prevent="onListContextMenu"
          @dragover="onTracksDragOver"
          @dragleave="onTracksDragLeave"
          @drop="onTracksDrop"
        >
          <div
            v-if="!items.length"
            class="tracks-empty"
            :class="{ 'drop-target': osDragOver }"
          >
            <p class="empty-title">Коллекция пуста</p>
            <p class="muted">
              Нажмите «Добавить файлы» или перетащите аудио, видео, изображения и PDF прямо в окно.
            </p>
            <button class="btn primary" @click="pickFiles(0)">
              <Icon class="btn-icon" :src="addIcon" /> Добавить файлы
            </button>
          </div>

          <TransitionGroup v-else name="track-list" tag="div" class="track-list">
            <div
              v-for="(item, index) in items"
              :key="item.id"
              class="track-wrap"
              :data-track-id="item.id"
              :class="{
                'drop-before': dropTarget && dropTarget.index === index && dropTarget.pos === 'before',
                'drop-after': dropTarget && dropTarget.index === index && dropTarget.pos === 'after',
                dragging: draggingIds.includes(item.id)
              }"
            >
              <TrackCard
                :item="item"
                :collection-id="collectionId"
                :dir="dir"
                :selected="selected.has(item.id)"
                :expanded="!collapsed.has(item.id)"
                :missing="missing.has(item.id)"
                :highlighted="highlightedId === item.id"
                @toggle-expand="toggleExpand(item.id)"
                @select="e => onTrackSelect(item, e)"
                @toggle-select="toggleSelect(item.id)"
                @dragstart="e => onDragStart(e, item, index)"
                @dragend="onDragEnd"
                @rename="title => onRenameTrack(item, title)"
                @bookmarks="value => onTrackBookmarks(item, value)"
                @volume="value => onTrackVolume(item, value)"
                @delete="requestDelete([item.id])"
                @contextmenu="e => openContextMenu(e, item)"
                @error="flash"
              />
            </div>
          </TransitionGroup>
        </main>

        <!-- Правая панель: сцена, дисплеи, мастер-громкость -->
        <aside class="side-panel">
          <section class="side-section">
            <h3>Сцена</h3>
            <div class="stage-preview" :class="{ active: activeHere, blocked: activeHere && stage.blocked }">
              <template v-if="activeHere">
                <PdfPageThumb
                  v-if="stage.kind === 'presentation' && !stage.blocked && stage.collectionId && stage.itemId"
                  :collection-id="stage.collectionId"
                  :item-id="stage.itemId"
                  :page="stagePage"
                  :width="480"
                />
                <VideoPreview
                  v-else-if="activeVideoHere && stage.itemId"
                  :collection-id="collectionId"
                  :item-id="stage.itemId"
                  :poster="stage.thumbPath"
                  mirror-blocked
                />
                <div v-else-if="stage.blocked" class="stage-blocked">
                  <span>Заглушено</span>
                </div>
                <img
                  v-else-if="stage.kind === 'image' && stage.path"
                  :src="assetUrl(stage.path)"
                  alt=""
                />
                <img v-else-if="stage.thumbPath" :src="assetUrl(stage.thumbPath)" alt="" />
                <Icon v-else :src="stageIcon" class="stage-fallback-icon" />
              </template>
              <div v-else class="stage-empty">
                <span class="muted">Сцена пуста</span>
              </div>
            </div>
            <template v-if="activeHere">
              <p class="stage-title" :title="stage.title">{{ stage.title }}</p>
              <p class="muted stage-meta">
                {{ stage.kind }}
                <template v-if="activePlayerHere">
                  · {{ stage.blocked ? 'заглушено' : player.playing ? 'играет' : 'пауза' }}
                  · {{ formatTime(player.position) }} / {{ formatTime(player.duration) }}
                </template>
                <template v-else-if="stage.blocked"> · заглушено</template>
              </p>
              <div v-if="isPresentationActive" class="presentation-nav">
                <button
                  class="btn small icon"
                  :disabled="stagePage <= 1"
                  data-tip="Предыдущая страница"
                  aria-label="Предыдущая страница"
                  @click="setPage(stagePage - 1)"
                >
                  <Icon :src="prevIcon" />
                </button>
                <span class="page-indicator">{{ stagePage }} / {{ pagesCount }}</span>
                <button
                  class="btn small icon"
                  :disabled="stagePage >= pagesCount"
                  data-tip="Следующая страница"
                  aria-label="Следующая страница"
                  @click="setPage(stagePage + 1)"
                >
                  <Icon :src="nextIcon" />
                </button>
              </div>
            </template>
            <div class="stage-controls">
              <button
                class="btn small icon"
                :disabled="!activePlayerHere"
                :class="{ primary: activePlayerHere && (!player.playing || stage.blocked) }"
                :data-tip="activePlayerHere && player.playing && !stage.blocked ? 'Пауза' : 'Продолжить'"
                :aria-label="activePlayerHere && (!player.playing || stage.blocked) ? 'Продолжить' : 'Пауза'"
                @click="togglePause"
              >
                <Icon
                  :src="activePlayerHere && (!player.playing || stage.blocked) ? playIcon : pauseIcon"
                />
              </button>
              <button
                class="btn small icon danger"
                :class="{ primary: activeHere && stage.blocked }"
                :disabled="!activeHere"
                :data-tip="stage.blocked ? 'Показать (вернуть сцену)' : 'Заглушить (затемнить сцену)'"
                :aria-label="stage.blocked ? 'Показать' : 'Заглушить'"
                @click="toggleBlocked"
              >
                <Icon :src="stage.blocked ? unblockIcon : blockIcon" />
              </button>
              <button
                class="btn small icon"
                :disabled="!activeHere"
                data-tip="Пауза + заглушить"
                aria-label="Пауза + заглушить"
                @click="pauseAndBlock"
              >
                <Icon :src="pauseBlockIcon" />
              </button>
            </div>
          </section>

          <section class="side-section">
            <h3>Включённые треки</h3>
            <div v-if="enabledTracks.length" class="active-tracks">
              <button
                v-for="entry in enabledTracks"
                :key="entry.item.id"
                class="active-track-btn"
                :class="{ playing: entry.playing, onstage: entry.onStage }"
                :title="`Показать трек «${entry.item.title}» в списке`"
                @click="focusTrack(entry.item.id)"
              >
                <Icon
                  class="active-track-icon"
                  :src="entry.item.type === 'video' ? videoIcon : audioIcon"
                />
                <span class="active-track-title">{{ entry.item.title }}</span>
                <span v-if="entry.onStage" class="active-track-badge">сцена</span>
                <span class="active-track-time">
                  {{ entry.paused ? 'пауза' : formatTime(entry.position) }}
                </span>
              </button>
            </div>
            <p v-else class="muted small-note">Нет включённых треков.</p>
            <p class="muted small-note">
              Треки играют одновременно; на проектор выводится только один видео-трек,
              остальные видео и аудио звучат параллельно.
            </p>
          </section>

          <section class="side-section">
            <h3>Открыть экран проектора</h3>
            <div class="display-list">
              <button
                v-for="m in appState.monitors"
                :key="m.index"
                class="display-btn"
                :title="`${m.width}×${m.height} @ ${m.x},${m.y}`"
                @click="openProjector(m.index)"
              >
                <Icon :src="monitorIcon" class="display-icon" />
                <span class="display-name">{{ m.label }}</span>
                <span class="display-res">{{ m.width }}×{{ m.height }}</span>
              </button>
              <p v-if="!appState.monitors.length" class="muted small-note">
                Дисплеи не обнаружены.
              </p>
            </div>
          </section>

          <section class="side-section">
            <h3>Мастер-громкость коллекции</h3>
            <div class="master-volume-row">
              <VolumeSlider
                :model-value="collection.masterVolume ?? 1"
                label="Мастер"
                @update:model-value="onMasterVolume"
              />
            </div>
            <div class="vu-row">
              <VuMeter
                :peaks="activePeaks"
                :position="activePlayerHere ? player.position : 0"
                :duration="activePlayerHere ? player.duration : 0"
                :playing="activePlayerHere && player.playing"
                :active="activeHere && activePlayerHere"
                :volume="player.effectiveVolume"
              />
              <button
                class="limiter-badge"
                :class="{ off: collection.limiter === false }"
                :data-tip="
                  collection.limiter === false
                    ? 'Включить soft-limiter alimiter'
                    : 'Выключить soft-limiter alimiter'
                "
                :aria-label="collection.limiter === false ? 'Limiter выключен' : 'Limiter включён'"
                @click="onToggleLimiter"
              >
                <Icon :src="limiterIcon" />
              </button>
            </div>
            <div class="fade-row">
              <button
                class="btn small ghost icon"
                :data-tip="stage.blocked ? 'Показать и плавно появиться' : 'Плавно появиться'"
                aria-label="Fade in"
                @click="onFade('in')"
              >
                <Icon :src="fadeInIcon" />
              </button>
              <button
                class="btn small ghost icon"
                data-tip="Плавно погасить и поставить на паузу"
                aria-label="Fade out"
                @click="onFade('out')"
              >
                <Icon :src="fadeOutIcon" />
              </button>
              <button
                class="btn small ghost icon"
                data-tip="Плавно погасить, поставить на паузу и заглушить сцену"
                aria-label="Fade out (пауза + заглушить)"
                @click="onFadeOutPauseBlock"
              >
                <Icon :src="fadeOutBlockIcon" />
              </button>
            </div>
            <p class="muted small-note">
              Итоговая громкость: {{ Math.round((player.effectiveVolume || 0) * 100) }}%
              (трек × мастер, ограничение 200%)
            </p>
          </section>

        </aside>
      </div>
    </template>

    <!-- Диалог импорта -->
    <ImportDialog
      v-if="importDialog"
      :paths="importDialog.paths"
      :loading="importBusy"
      @confirm="onImportConfirm"
      @cancel="importDialog = null"
    />

    <!-- Контекстное меню -->
    <ContextMenu
      v-if="contextMenu"
      :x="contextMenu.x"
      :y="contextMenu.y"
      :items="contextItems"
      @close="contextMenu = null"
    />

    <!-- Подтверждение удаления -->
    <ConfirmDialog
      :open="!!deleteConfirm"
      title="Удалить треки?"
      :message="`Будет удалено треков: ${deleteConfirm?.ids.length ?? 0}. Скопированные в коллекцию файлы удаляются вместе с коллекцией, ссылки (reference) остаются на диске.`"
      confirm-label="Удалить"
      danger
      @confirm="confirmDelete"
      @cancel="deleteConfirm = null"
    />

    <!-- Экспорт выбранных треков -->
    <Teleport to="body">
      <div v-if="exportSelection" class="modal-backdrop" @click.self="exportSelection = null">
        <div class="modal export-modal">
          <header class="modal-head">
            <h2>Экспорт выбранных ({{ exportSelection.ids.length }})</h2>
            <button class="icon-btn" aria-label="Закрыть" @click="exportSelection = null">
              <Icon :src="closeIcon" />
            </button>
          </header>
          <div class="modal-body">
            <p class="muted">
              Выбранные треки будут сохранены в отдельный архив <code>.m54.zip</code> с
              манифестом, файлами, превью и waveform.
            </p>
            <label class="export-check-row">
              <input v-model="exportSelection.includeReferenced" type="checkbox" />
              <span>Включить в архив файлы, хранящиеся по ссылке (reference)</span>
            </label>
          </div>
          <footer class="modal-foot">
            <button class="btn ghost" @click="exportSelection = null">Отмена</button>
            <button class="btn primary" @click="confirmExportSelected">
              Выбрать файл и экспортировать
            </button>
          </footer>
        </div>
      </div>
    </Teleport>

    <!-- Переименование трека/метки из контекстного меню -->
    <Teleport to="body">
      <div v-if="renameTarget" class="modal-backdrop" @click.self="renameTarget = null">
        <div class="modal rename-modal">
          <header class="modal-head">
            <h2>Переименовать</h2>
            <button class="icon-btn" aria-label="Закрыть" @click="renameTarget = null">
              <Icon :src="closeIcon" />
            </button>
          </header>
          <div class="modal-body">
            <input
              v-model="renameTarget.value"
              class="rename-input"
              type="text"
              autofocus
              @keydown.enter="applyRenameModal"
              @keydown.esc="renameTarget = null"
            />
          </div>
          <footer class="modal-foot">
            <button class="btn ghost" @click="renameTarget = null">Отмена</button>
            <button class="btn primary" @click="applyRenameModal">Сохранить</button>
          </footer>
        </div>
      </div>
    </Teleport>

    <!-- Обрезка аудио/видео -->
    <TrimDialog
      v-if="trimTarget"
      :key="trimTarget.id"
      :title="trimTarget.title"
      :kind="trimTarget.type === 'video' ? 'video' : 'audio'"
      :duration="itemDuration(trimTarget)"
      :peaks="trimPeaks"
      :bookmarks="trimTarget.bookmarks"
      :initial-start="trimTarget.trimStart"
      :initial-end="trimTarget.trimEnd"
      :preview-loader="trimPreviewLoader"
      @close="trimTargetId = null"
      @save="(start, end) => trimTarget && applyTrim(trimTarget.id, start, end)"
      @clear="() => trimTarget && applyTrim(trimTarget.id)"
      @update:bookmarks="value => trimTarget && onTrackBookmarks(trimTarget, value)"
    />

    <!-- Предпросмотр видео из контекстного меню -->
    <VideoPreviewDialog
      v-if="previewTarget"
      :key="previewTarget.id"
      :collection-id="collectionId"
      :item-id="previewTarget.id"
      :title="previewTarget.title"
      :duration="itemDuration(previewTarget)"
      :bookmarks="previewTarget.bookmarks"
      :trim-start="previewTarget.trimStart"
      :trim-end="previewTarget.trimEnd"
      :peaks="previewPeaks"
      :poster="previewPoster"
      @close="previewTargetId = null"
      @bookmarks="value => previewTarget && onTrackBookmarks(previewTarget, value)"
    />

    <!-- Тост-уведомление -->
    <Transition name="toast">
      <div v-if="notifyMsg" class="toast">{{ notifyMsg }}</div>
    </Transition>
  </div>
</template>

<style scoped>
.collection-panel {
  position: relative;
  height: 100%;
  min-height: 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
}
.panel-state {
  flex: 1;
  display: flex;
  flex-direction: column;
  gap: 12px;
  align-items: center;
  justify-content: center;
}
.error-text {
  color: #ffadad;
}
.collection-toolbar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
  padding: 10px 18px;
  border-bottom: 1px solid var(--border);
  background: rgba(255, 255, 255, 0.015);
}
.collection-heading {
  display: flex;
  align-items: baseline;
  gap: 10px;
  min-width: 0;
}
.collection-heading h2 {
  margin: 0;
  font-size: 17px;
  font-weight: 650;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  max-width: 46vw;
}
.item-count {
  font-size: 12px;
  white-space: nowrap;
}
.toolbar-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.import-status {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-width: 220px;
  max-width: 420px;
  font-size: 12px;
  color: var(--accent);
  font-variant-numeric: tabular-nums;
}
.import-status-row {
  display: flex;
  align-items: baseline;
  gap: 8px;
  min-width: 0;
}
.import-status-text {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  flex: 1;
  min-width: 0;
}
.import-status-percent {
  flex: none;
  font-size: 11px;
  color: var(--muted);
}
.import-progress-bar {
  height: 4px;
  border-radius: 999px;
  background: rgba(255, 255, 255, 0.1);
  overflow: hidden;
}
.import-progress-fill {
  height: 100%;
  border-radius: 999px;
  background: var(--accent);
  transition: width 0.12s linear;
}
.panel-columns {
  flex: 1;
  min-height: 0;
  display: grid;
  grid-template-columns: minmax(0, 1fr) 330px;
}
.tracks-area {
  overflow: auto;
  padding: 14px 16px 24px;
  min-height: 0;
}
.tracks-empty {
  height: 100%;
  min-height: 260px;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  text-align: center;
  gap: 8px;
  border: 1px dashed var(--border-strong);
  border-radius: 14px;
  padding: 30px;
}
.empty-title {
  margin: 0;
  font-size: 17px;
  font-weight: 600;
}
.tracks-empty p {
  margin: 0;
  max-width: 420px;
}
.tracks-empty.drop-target {
  border-color: var(--accent);
  background: rgba(111, 227, 161, 0.06);
}
.track-list {
  position: relative;
  display: flex;
  flex-direction: column;
  gap: 8px;
  min-height: 80px;
}
.track-wrap {
  position: relative;
}
.track-wrap.drop-before::before,
.track-wrap.drop-after::after {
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
.track-wrap.drop-before::before {
  top: -6px;
}
.track-wrap.drop-after::after {
  bottom: -6px;
}
.track-wrap.dragging {
  opacity: 0.45;
}
.track-list-move {
  transition: transform 0.16s ease;
}
/* Правая панель */
.side-panel {
  border-left: 1px solid var(--border);
  background: var(--panel-soft);
  overflow: auto;
  padding: 14px 14px 24px;
  display: flex;
  flex-direction: column;
  gap: 16px;
  min-height: 0;
}
.side-section {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding-bottom: 14px;
  border-bottom: 1px solid var(--border);
}
.side-section:last-child {
  border-bottom: none;
  padding-bottom: 0;
}
.side-section h3 {
  margin: 0;
  font-size: 11px;
  font-weight: 650;
  text-transform: uppercase;
  letter-spacing: 0.08em;
  color: var(--muted);
}
.stage-preview {
  aspect-ratio: 16 / 9;
  border-radius: 10px;
  overflow: hidden;
  background: #05080e;
  border: 1px solid var(--border);
  display: flex;
  align-items: center;
  justify-content: center;
}
.stage-preview.active {
  border-color: rgba(111, 227, 161, 0.5);
}
.stage-preview img {
  width: 100%;
  height: 100%;
  object-fit: contain;
}
.stage-preview :deep(.pdf-thumb) {
  aspect-ratio: auto;
  width: 100%;
  height: 100%;
  background: #05080e;
  border-radius: 0;
}
.stage-preview :deep(.video-preview) {
  border-radius: 0;
}
.stage-blocked {
  width: 100%;
  height: 100%;
  display: flex;
  align-items: center;
  justify-content: center;
  background: #000;
  color: var(--muted);
  font-size: 12px;
  letter-spacing: 0.05em;
  text-transform: uppercase;
}
.stage-preview :deep(.pdf-thumb img) {
  object-fit: contain;
}
.stage-fallback-icon {
  width: 42px !important;
  height: 42px !important;
  opacity: 0.6;
}
.stage-empty {
  font-size: 12px;
}
.stage-title {
  margin: 0;
  font-size: 13px;
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
}
.stage-meta {
  margin: -4px 0 0;
  font-size: 12px;
}
.presentation-nav {
  display: flex;
  align-items: center;
  gap: 8px;
}
.page-indicator {
  font-size: 12px;
  font-variant-numeric: tabular-nums;
  color: var(--muted);
}
.stage-controls {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  margin-top: 2px;
}
.active-tracks {
  display: flex;
  flex-direction: column;
  gap: 5px;
}
.active-track-btn {
  display: flex;
  align-items: center;
  gap: 7px;
  width: 100%;
  padding: 6px 8px;
  border-radius: 8px;
  border: 1px solid var(--border);
  background: rgba(255, 255, 255, 0.03);
  color: var(--text);
  cursor: pointer;
  font-size: 12px;
  text-align: left;
}
.active-track-btn:hover {
  background: rgba(255, 255, 255, 0.08);
}
.active-track-btn.playing {
  border-color: rgba(111, 227, 161, 0.35);
}
.active-track-btn.onstage {
  border-color: var(--accent);
  background: rgba(111, 227, 161, 0.1);
}
.active-track-icon {
  width: 13px;
  height: 13px;
  flex: none;
  opacity: 0.8;
}
.active-track-title {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.active-track-btn.playing .active-track-title {
  color: var(--accent);
}
.active-track-badge {
  flex: none;
  font-size: 9px;
  text-transform: uppercase;
  letter-spacing: 0.05em;
  color: var(--accent);
  border: 1px solid rgba(111, 227, 161, 0.4);
  border-radius: 999px;
  padding: 1px 5px;
}
.active-track-time {
  flex: none;
  font-size: 10px;
  color: var(--muted);
  font-variant-numeric: tabular-nums;
}
.display-list {
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.display-btn {
  display: flex;
  align-items: center;
  justify-content: flex-start;
  gap: 8px;
  padding: 7px 10px;
  border-radius: 8px;
  border: 1px solid var(--border);
  background: rgba(255, 255, 255, 0.03);
  color: var(--text);
  cursor: pointer;
  font-size: 12px;
  text-align: left;
}
.display-btn:hover {
  background: rgba(255, 255, 255, 0.08);
}
.display-btn.active {
  border-color: var(--accent);
  background: rgba(111, 227, 161, 0.12);
  color: var(--accent);
}
.display-icon {
  width: 14px;
  height: 14px;
  flex: none;
  opacity: 0.75;
}
.display-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.display-res {
  color: var(--muted);
  font-size: 11px;
  white-space: nowrap;
}
.master-volume-row {
  display: flex;
  align-items: center;
}
.vu-row {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.limiter-badge {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 34px;
  height: 34px;
  flex: none;
  color: var(--ok);
  border: 1px solid rgba(124, 227, 167, 0.35);
  border-radius: 999px;
  padding: 0;
  background: transparent;
  cursor: pointer;
  font-family: inherit;
}
.limiter-badge .app-icon {
  width: 18px;
  height: 18px;
}
.limiter-badge:hover {
  background: rgba(124, 227, 167, 0.12);
}
.limiter-badge.off {
  color: var(--muted);
  border-color: var(--border);
}
.fade-row {
  display: flex;
  gap: 6px;
}
.small-note {
  margin: 0;
  font-size: 11px;
  line-height: 1.4;
}
.toast {
  position: fixed;
  right: 18px;
  bottom: 18px;
  z-index: 2500;
  max-width: 420px;
  padding: 10px 14px;
  border-radius: 10px;
  background: #17251d;
  border: 1px solid var(--border-strong);
  box-shadow: var(--shadow);
  font-size: 13px;
}
.toast-enter-active,
.toast-leave-active {
  transition: opacity 0.18s, transform 0.18s;
}
.toast-enter-from,
.toast-leave-to {
  opacity: 0;
  transform: translateY(8px);
}
.rename-modal {
  width: min(440px, 92vw);
}
.rename-input {
  width: 100%;
  font-size: 15px;
  padding: 9px 12px;
}
.export-modal {
  width: min(520px, 92vw);
}
.export-modal code {
  background: rgba(255, 255, 255, 0.08);
  padding: 1px 5px;
  border-radius: 4px;
  font-size: 12px;
}
.export-check-row {
  display: flex;
  align-items: flex-start;
  gap: 9px;
  margin: 14px 0 0;
  font-size: 13px;
  cursor: pointer;
}
.export-check-row input {
  margin-top: 2px;
}
@media (max-width: 920px) {
  .panel-columns {
    grid-template-columns: minmax(0, 1fr) 280px;
  }
}
</style>
