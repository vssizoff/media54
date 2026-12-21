<!--
  LauncherView — стартовый экран коллекций: поиск, создание, открытие,
  открытие в отдельном окне, переименование, удаление, экспорт/импорт .m54.zip.
--> 
<script setup lang="ts">
/**
 * LauncherView — стартовый экран со списком коллекций.
 *
 * Показывается в главном окне (`main`), когда не открыта ни одна вкладка,
 * а также по кнопке «Коллекции». Умеет создавать, открывать (в текущем окне
 * или отдельном), переименовывать, удалять, экспортировать и импортировать
 * коллекции-архивы `.m54.zip`.
 */
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { open as openDialog, save as saveDialog } from '@tauri-apps/plugin-dialog'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import type { UnlistenFn } from '@tauri-apps/api/event'
import { api, assetUrl } from '../api'
import { showToast } from '../toast'
import type { ArchiveProgress, CollectionSummary } from '../types'
import Icon from '../components/Icon.vue'
import ConfirmDialog from '../components/ConfirmDialog.vue'
import ContextMenu, { type ContextMenuItem } from '../components/ContextMenu.vue'

import addIcon from '../assets/add.svg'
import renameIcon from '../assets/rename.svg'
import removeIcon from '../assets/remove.svg'
import exportIcon from '../assets/export.svg'
import newTabIcon from '../assets/newTab.svg'
import closeIcon from '../assets/close.svg'
import playIcon from '../assets/play.svg'

const emit = defineEmits<{
  (e: 'open', collectionId: string, newWindow?: boolean): void
}>()

const collections = ref<CollectionSummary[]>([])
const search = ref('')
const loading = ref(true)
const busy = ref(false)
const error = ref('')
const archiveProgress = ref<{ phase: string; done: number; total: number } | null>(null)

/** Модалка ввода названия: создание или переименование коллекции. */
const titleModal = ref<{ mode: 'create' | 'rename'; id?: string; value: string } | null>(null)
/** Модалка подтверждения удаления. */
const deleteTarget = ref<CollectionSummary | null>(null)
/** Модалка экспорта архива с опцией включения reference-файлов. */
const exportTarget = ref<CollectionSummary | null>(null)
const includeReferenced = ref(false)
/** Контекстное меню карточки коллекции (ПКМ). */
const cardMenu = ref<{ x: number; y: number; col: CollectionSummary } | null>(null)
/** Идёт перетаскивание архивов коллекций из ОС над списком. */
const osDragOver = ref(false)
let osDraggedArchives: string[] = []
let unlistenOsDrop: UnlistenFn | null = null

function isCollectionArchivePath(path: string): boolean {
  return path.toLowerCase().endsWith('.m54.zip')
}

function isPlaylistArchivePath(path: string): boolean {
  return path.toLowerCase().endsWith('.m54a.zip')
}

const filtered = computed(() => {
  const q = search.value.trim().toLowerCase()
  if (!q) return collections.value
  return collections.value.filter(c => c.title.toLowerCase().includes(q))
})

/** До четырёх превью-миниатюр для мозаики на карточке коллекции. */
function coverList(col: CollectionSummary): string[] {
  const list = col.coverThumbs?.length
    ? col.coverThumbs
    : col.coverThumb
      ? [col.coverThumb]
      : []
  return list.slice(0, 4)
}

function onCardClick(event: MouseEvent, id: string) {
  const target = event.target as HTMLElement | null
  if (target?.closest('button, a, input, label')) return
  emit('open', id)
}

function onCardKeydown(event: KeyboardEvent, id: string) {
  if (event.key !== 'Enter' && event.key !== ' ') return
  const target = event.target as HTMLElement | null
  if (target?.closest('button, a, input, label')) return
  event.preventDefault()
  emit('open', id)
}

function openCardMenu(e: MouseEvent, col: CollectionSummary) {
  cardMenu.value = { x: e.clientX, y: e.clientY, col }
}

const cardMenuItems = computed<ContextMenuItem[]>(() => {
  const menu = cardMenu.value
  if (!menu) return []
  const col = menu.col
  return [
    { label: 'Открыть', icon: playIcon, action: () => emit('open', col.id) },
    {
      label: 'Открыть в отдельном окне',
      icon: newTabIcon,
      action: () => emit('open', col.id, true)
    },
    { separator: true, label: '' },
    { label: 'Переименовать', icon: renameIcon, action: () => openRename(col) },
    { label: 'Экспорт архива', icon: exportIcon, action: () => (exportTarget.value = col) },
    { separator: true, label: '' },
    {
      label: 'Удалить коллекцию',
      icon: removeIcon,
      danger: true,
      action: () => (deleteTarget.value = col)
    }
  ]
})

function formatDate(ms: number): string {
  if (!ms) return ''
  try {
    return new Date(ms).toLocaleString('ru-RU', {
      day: '2-digit',
      month: 'short',
      year: 'numeric',
      hour: '2-digit',
      minute: '2-digit'
    })
  } catch {
    return ''
  }
}

async function load() {
  loading.value = true
  try {
    collections.value = await api.collectionsList()
  } catch (e) {
    error.value = `Не удалось загрузить коллекции: ${e}`
  } finally {
    loading.value = false
  }
}

function onCollectionsChanged() {
  void load()
}

function onArchiveProgressEvent(e: Event) {
  const detail = (e as CustomEvent).detail as ArchiveProgress | undefined
  if (!detail) return
  archiveProgress.value = { phase: detail.phase, done: detail.done, total: detail.total }
}

function resetOsDropState() {
  osDragOver.value = false
  osDraggedArchives = []
}

async function setupOsDrop() {
  try {
    unlistenOsDrop = await getCurrentWebview().onDragDropEvent(event => {
      const payload = event.payload
      if (payload.type === 'enter') {
        const paths = (payload.paths || []).filter(Boolean)
        osDraggedArchives = paths.filter(isCollectionArchivePath)
        if (osDraggedArchives.length) osDragOver.value = true
      } else if (payload.type === 'over') {
        osDragOver.value = osDraggedArchives.length > 0
      } else if (payload.type === 'leave') {
        resetOsDropState()
      } else if (payload.type === 'drop') {
        resetOsDropState()
        const paths = (payload.paths || []).filter(Boolean)
        const collectionArchives = paths.filter(isCollectionArchivePath)
        if (collectionArchives.length) {
          void importDroppedArchives(collectionArchives)
          return
        }
        if (paths.some(isPlaylistArchivePath)) {
          error.value = 'Архив плейлиста (.m54a.zip) импортируйте в разделе «Плейлисты»'
        }
      }
    })
  } catch (e) {
    console.warn('[dnd] onDragDropEvent unavailable:', e)
  }
}

/** Импортирует перетащенные в список архивы как новые коллекции. */
async function importDroppedArchives(archives: string[]) {
  if (busy.value) return
  busy.value = true
  error.value = ''
  archiveProgress.value = { phase: 'import', done: 0, total: 0 }
  try {
    let imported = 0
    for (const archivePath of archives) {
      await api.importArchive(archivePath)
      imported += 1
    }
    await load()
    showToast(`Импортировано коллекций: ${imported}`)
  } catch (e) {
    error.value = `Ошибка импорта архива: ${e}`
  } finally {
    busy.value = false
    archiveProgress.value = null
  }
}

onMounted(() => {
  void load()
  void setupOsDrop()
  window.addEventListener('media54:collections-changed', onCollectionsChanged)
  window.addEventListener('media54:archive-progress', onArchiveProgressEvent)
})
onBeforeUnmount(() => {
  unlistenOsDrop?.()
  unlistenOsDrop = null
  resetOsDropState()
  window.removeEventListener('media54:collections-changed', onCollectionsChanged)
  window.removeEventListener('media54:archive-progress', onArchiveProgressEvent)
})

function openCreate() {
  titleModal.value = { mode: 'create', value: 'Новая коллекция' }
}
function openRename(col: CollectionSummary) {
  titleModal.value = { mode: 'rename', id: col.id, value: col.title }
}

async function submitTitle() {
  const modal = titleModal.value
  if (!modal) return
  const title = modal.value.trim() || 'Без названия'
  titleModal.value = null
  busy.value = true
  error.value = ''
  try {
    if (modal.mode === 'create') {
      const res = await api.collectionCreate(title)
      emit('open', res.collection.id)
    } else if (modal.id) {
      await api.collectionRename(modal.id, title)
      await load()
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
    await api.collectionDelete(target.id)
    await load()
  } catch (e) {
    error.value = String(e)
  } finally {
    busy.value = false
  }
}

async function confirmExport() {
  const target = exportTarget.value
  if (!target) return
  const include = includeReferenced.value
  exportTarget.value = null
  error.value = ''
  try {
    const dest = await saveDialog({
      title: 'Экспорт коллекции в архив',
      defaultPath: `${target.title.replace(/[\\/:*?"<>|]+/g, '_')}.m54.zip`,
      filters: [{ name: 'Архив Media54', extensions: ['m54.zip', 'zip'] }]
    })
    if (!dest) return
    busy.value = true
    archiveProgress.value = { phase: 'export', done: 0, total: 0 }
    await api.exportArchive(target.id, dest, include)
    showToast(`Коллекция «${target.title}» успешно экспортирована`)
  } catch (e) {
    error.value = `Ошибка экспорта: ${e}`
  } finally {
    busy.value = false
    archiveProgress.value = null
  }
}

async function importArchive() {
  error.value = ''
  try {
    const picked = await openDialog({
      title: 'Импорт архива коллекции',
      multiple: false,
      filters: [{ name: 'Архив Media54', extensions: ['zip'] }]
    })
    if (!picked || Array.isArray(picked)) return
    busy.value = true
    archiveProgress.value = { phase: 'import', done: 0, total: 0 }
    const res = await api.importArchive(picked)
    showToast(`Коллекция «${res.collection.title}» успешно импортирована`)
    await load()
    emit('open', res.collection.id)
  } catch (e) {
    error.value = `Ошибка импорта архива: ${e}`
  } finally {
    busy.value = false
    archiveProgress.value = null
  }
}
</script>

<template>
  <div class="launcher">
    <header class="launcher-head">
      <div class="brand">
        <div class="logo">M54</div>
        <div>
          <h1>Media54</h1>
          <p class="muted">Коллекции для показа на проекторе</p>
        </div>
      </div>
      <div class="head-actions">
        <input
          v-model="search"
          type="search"
          class="search"
          placeholder="Поиск по коллекциям…"
          aria-label="Поиск коллекций"
        />
        <button class="btn" :disabled="busy" @click="importArchive">Импорт архива</button>
        <button class="btn primary" :disabled="busy" @click="openCreate">
          <Icon class="btn-icon" :src="addIcon" /> Новая коллекция
        </button>
      </div>
    </header>

    <div v-if="archiveProgress" class="archive-progress">
      {{ archiveProgress.phase === 'export' ? 'Экспорт архива' : 'Импорт архива' }}:
      {{ archiveProgress.done }} / {{ archiveProgress.total || '…' }}
    </div>

    <div v-if="error" class="error-banner">
      <span>{{ error }}</span>
      <button class="icon-btn" aria-label="Закрыть" @click="error = ''">
        <Icon :src="closeIcon" />
      </button>
    </div>

    <main class="launcher-body" :class="{ 'os-drop': osDragOver }">
      <div v-if="loading" class="empty muted">Загрузка…</div>
      <div v-else-if="!filtered.length" class="empty">
        <p class="empty-title">{{ collections.length ? 'Ничего не найдено' : 'Коллекций пока нет' }}</p>
        <p class="muted">
          {{
            collections.length
              ? 'Попробуйте изменить запрос.'
              : 'Создайте первую коллекцию или импортируйте архив .m54.zip.'
          }}
        </p>
        <button v-if="!collections.length" class="btn primary" @click="openCreate">
          <Icon class="btn-icon" :src="addIcon" /> Новая коллекция
        </button>
      </div>
      <div v-else class="collection-grid">
        <article
          v-for="col in filtered"
          :key="col.id"
          class="collection-card"
          role="button"
          tabindex="0"
          @click="onCardClick($event, col.id)"
          @keydown="onCardKeydown($event, col.id)"
          @contextmenu.prevent.stop="openCardMenu($event, col)"
        >
          <div class="card-cover">
            <div
              v-if="coverList(col).length"
              class="cover-collage"
              :class="`count-${coverList(col).length}`"
            >
              <img
                v-for="(thumb, i) in coverList(col)"
                :key="i"
                :src="assetUrl(thumb)"
                alt=""
                draggable="false"
              />
            </div>
            <span v-else class="cover-placeholder">M54</span>
          </div>
          <div class="card-info">
            <h3 :title="col.title">{{ col.title }}</h3>
            <p class="muted">
              Треков: {{ col.itemCount }}
              <template v-if="col.updatedAt"> · {{ formatDate(col.updatedAt) }}</template>
            </p>
          </div>
        </article>
      </div>
    </main>

    <!-- Создание / переименование -->
    <Teleport to="body">
      <div v-if="titleModal" class="modal-backdrop" @click.self="titleModal = null">
        <div class="modal title-modal">
          <header class="modal-head">
            <h2>{{ titleModal.mode === 'create' ? 'Новая коллекция' : 'Переименовать коллекцию' }}</h2>
            <button class="icon-btn" aria-label="Закрыть" @click="titleModal = null">
              <Icon :src="closeIcon" />
            </button>
          </header>
          <div class="modal-body">
            <input
              v-model="titleModal.value"
              class="title-input"
              type="text"
              placeholder="Название коллекции"
              autofocus
              @keydown.enter="submitTitle"
              @keydown.esc="titleModal = null"
            />
          </div>
          <footer class="modal-foot">
            <button class="btn ghost" @click="titleModal = null">Отмена</button>
            <button class="btn primary" @click="submitTitle">Сохранить</button>
          </footer>
        </div>
      </div>

      <!-- Экспорт -->
      <div v-if="exportTarget" class="modal-backdrop" @click.self="exportTarget = null">
        <div class="modal title-modal">
          <header class="modal-head">
            <h2>Экспорт «{{ exportTarget.title }}»</h2>
            <button class="icon-btn" aria-label="Закрыть" @click="exportTarget = null">
              <Icon :src="closeIcon" />
            </button>
          </header>
          <div class="modal-body">
            <p class="muted">
              Будет создан архив <code>.m54.zip</code> с манифестом коллекции, скопированными
              файлами, превью и waveform.
            </p>
            <label class="check-row">
              <input v-model="includeReferenced" type="checkbox" />
              <span>Включить в архив файлы, хранящиеся по ссылке (reference)</span>
            </label>
            <p class="hint muted">
              Если файлы по ссылке не включить, на другом компьютере такие треки потребуют
              повторного указания файлов.
            </p>
          </div>
          <footer class="modal-foot">
            <button class="btn ghost" @click="exportTarget = null">Отмена</button>
            <button class="btn primary" @click="confirmExport">Выбрать файл и экспортировать</button>
          </footer>
        </div>
      </div>
    </Teleport>

    <ContextMenu
      v-if="cardMenu"
      :x="cardMenu.x"
      :y="cardMenu.y"
      :items="cardMenuItems"
      @close="cardMenu = null"
    />

    <ConfirmDialog
      :open="!!deleteTarget"
      title="Удалить коллекцию?"
      :message="`Коллекция «${deleteTarget?.title ?? ''}» и её скопированные файлы будут удалены безвозвратно.`"
      confirm-label="Удалить"
      danger
      @confirm="confirmDelete"
      @cancel="deleteTarget = null"
    />
  </div>
</template>

<style scoped>
.archive-progress {
  padding: 7px 28px;
  font-size: 12px;
  color: var(--accent);
  background: rgba(111, 227, 161, 0.08);
  border-bottom: 1px solid var(--border);
}
.launcher {
  height: 100%;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  background:
    radial-gradient(900px 420px at 15% -10%, rgba(111, 227, 161, 0.09), transparent 60%),
    var(--bg);
}
.launcher-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 18px;
  flex-wrap: wrap;
  padding: 22px 28px 18px;
  border-bottom: 1px solid var(--border);
}
.brand {
  display: flex;
  align-items: center;
  gap: 12px;
}
.logo {
  width: 44px;
  height: 44px;
  border-radius: 12px;
  display: flex;
  align-items: center;
  justify-content: center;
  font-weight: 800;
  font-size: 14px;
  letter-spacing: 0.04em;
  color: var(--accent-ink);
  background: linear-gradient(135deg, #a9f0c4, #3fc97e);
  box-shadow: 0 8px 24px rgba(63, 201, 126, 0.28);
}
.brand h1 {
  margin: 0;
  font-size: 19px;
  font-weight: 700;
  letter-spacing: 0.01em;
}
.brand p {
  margin: 2px 0 0;
  font-size: 12px;
}
.head-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.search {
  width: 220px;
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
}
.launcher-body {
  flex: 1;
  overflow: auto;
  padding: 24px 28px 32px;
  border-radius: 12px;
  transition: outline-color 0.15s, background 0.15s;
}
.launcher-body.os-drop {
  outline: 2px dashed var(--accent);
  outline-offset: -10px;
  background: rgba(111, 227, 161, 0.04);
}
.empty {
  height: 100%;
  min-height: 300px;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 10px;
  text-align: center;
}
.empty-title {
  margin: 0;
  font-size: 18px;
  font-weight: 600;
}
.empty p {
  margin: 0;
}
.collection-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(290px, 1fr));
  gap: 16px;
}
.collection-card {
  background: var(--panel);
  border: 1px solid var(--border);
  border-radius: 14px;
  overflow: hidden;
  display: flex;
  flex-direction: column;
  cursor: pointer;
  transition: border-color 0.15s, transform 0.15s, box-shadow 0.15s;
}
.collection-card:focus-visible {
  outline: 2px solid var(--accent);
  outline-offset: 2px;
}
.collection-card:hover {
  border-color: rgba(111, 227, 161, 0.45);
  transform: translateY(-2px);
  box-shadow: 0 12px 30px rgba(0, 0, 0, 0.35);
}

.card-cover {
  aspect-ratio: 16 / 9;
  background: linear-gradient(140deg, #14211a, #0b120e);
  display: flex;
  align-items: center;
  justify-content: center;
  overflow: hidden;
}
.card-cover img {
  width: 100%;
  height: 100%;
  object-fit: cover;
  min-width: 0;
  min-height: 0;
}
.cover-collage {
  width: 100%;
  height: 100%;
  display: grid;
  gap: 2px;
  background: #08100b;
}
.cover-collage.count-1 {
  grid-template-columns: 1fr;
}
.cover-collage.count-2 {
  grid-template-columns: 1fr 1fr;
}
.cover-collage.count-3 {
  grid-template-columns: 1fr 1fr;
  grid-template-rows: 1fr 1fr;
}
.cover-collage.count-3 img:first-child {
  grid-row: 1 / span 2;
}
.cover-collage.count-4 {
  grid-template-columns: 1fr 1fr;
  grid-template-rows: 1fr 1fr;
}
.cover-placeholder {
  font-size: 26px;
  font-weight: 800;
  letter-spacing: 0.08em;
  color: rgba(111, 227, 161, 0.35);
}
.card-info {
  padding: 12px 14px 6px;
  min-width: 0;
}
.card-info h3 {
  margin: 0;
  font-size: 15px;
  font-weight: 650;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.card-info p {
  margin: 3px 0 0;
  font-size: 12px;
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
.check-row {
  display: flex;
  align-items: flex-start;
  gap: 9px;
  margin: 14px 0 6px;
  font-size: 13px;
  cursor: pointer;
}
.check-row input {
  margin-top: 2px;
}
.hint {
  margin: 0;
  font-size: 12px;
}
code {
  background: rgba(255, 255, 255, 0.08);
  padding: 1px 5px;
  border-radius: 4px;
  font-size: 12px;
}
</style>
