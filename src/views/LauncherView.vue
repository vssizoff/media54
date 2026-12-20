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
import { api, assetUrl } from '../api'
import type { ArchiveProgress, CollectionSummary } from '../types'
import Icon from '../components/Icon.vue'
import ConfirmDialog from '../components/ConfirmDialog.vue'

import addIcon from '../assets/add.svg'
import renameIcon from '../assets/rename.svg'
import removeIcon from '../assets/remove.svg'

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

const filtered = computed(() => {
  const q = search.value.trim().toLowerCase()
  if (!q) return collections.value
  return collections.value.filter(c => c.title.toLowerCase().includes(q))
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

onMounted(() => {
  void load()
  window.addEventListener('media54:collections-changed', onCollectionsChanged)
  window.addEventListener('media54:archive-progress', onArchiveProgressEvent)
})
onBeforeUnmount(() => {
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
      <button class="icon-btn" @click="error = ''">✕</button>
    </div>

    <main class="launcher-body">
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
          @dblclick="emit('open', col.id)"
        >
          <div class="card-cover" @click="emit('open', col.id)">
            <img v-if="col.coverThumb" :src="assetUrl(col.coverThumb)" alt="" draggable="false" />
            <span v-else class="cover-placeholder">M54</span>
          </div>
          <div class="card-info">
            <h3 :title="col.title">{{ col.title }}</h3>
            <p class="muted">
              Треков: {{ col.itemCount }}
              <template v-if="col.updatedAt"> · {{ formatDate(col.updatedAt) }}</template>
            </p>
          </div>
          <div class="card-actions">
            <button class="btn small primary" @click="emit('open', col.id)">Открыть</button>
            <button
              class="btn small ghost"
              title="Открыть в отдельном окне"
              @click="emit('open', col.id, true)"
            >
              Отдельно
            </button>
            <span class="spacer"></span>
            <button
              class="btn small ghost icon"
              data-tip="Переименовать"
              aria-label="Переименовать"
              @click="openRename(col)"
            >
              <Icon :src="renameIcon" />
            </button>
            <button class="btn small ghost" title="Экспорт архива" @click="exportTarget = col">
              ⇩
            </button>
            <button
              class="btn small ghost icon danger-icon"
              data-tip="Удалить коллекцию"
              aria-label="Удалить коллекцию"
              @click="deleteTarget = col"
            >
              <Icon :src="removeIcon" />
            </button>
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
            <button class="icon-btn" @click="titleModal = null">✕</button>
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
            <button class="icon-btn" @click="exportTarget = null">✕</button>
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
  grid-template-columns: repeat(auto-fill, minmax(250px, 1fr));
  gap: 16px;
}
.collection-card {
  background: var(--panel);
  border: 1px solid var(--border);
  border-radius: 14px;
  overflow: hidden;
  display: flex;
  flex-direction: column;
  transition: border-color 0.15s, transform 0.15s, box-shadow 0.15s;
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
  cursor: pointer;
  overflow: hidden;
}
.card-cover img {
  width: 100%;
  height: 100%;
  object-fit: cover;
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
.card-actions {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 10px 12px 12px;
}
.spacer {
  flex: 1;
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
