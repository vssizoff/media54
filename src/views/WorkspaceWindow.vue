<!--
  WorkspaceWindow — окно с вкладками коллекций и Launcher-экраном.
--> 
<script setup lang="ts">
/**
 * WorkspaceWindow — окно рабочего пространства Media54.
 *
 * Используется и главным окном (`main`), и отдельными окнами коллекций
 * (`workspace-<collectionId>`). Внутри — вкладки открытых коллекций и
 * стартовый экран Launcher. Для `workspace-*` первая вкладка берётся из
 * label окна. Состояние коллекций живёт в Rust, синхронизация между окнами
 * идёт через события `collection:changed` / `collections:changed`.
 */
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { api } from '../api'
import LauncherView from './LauncherView.vue'
import CollectionPanel from './CollectionPanel.vue'
import PlaylistsView from './PlaylistsView.vue'
import Icon from '../components/Icon.vue'

import collectionsIcon from '../assets/collections.svg'
import playlistIcon from '../assets/playlist.svg'
import addIcon from '../assets/add.svg'
import newTabIcon from '../assets/newTab.svg'
import closeIcon from '../assets/close.svg'

interface Tab {
  id: string
  title: string
}

const props = defineProps<{
  windowLabel: string
}>()

const tabs = ref<Tab[]>([])
const activeId = ref<string | null>(null)
const showLauncher = ref(true)
const showPlaylists = ref(false)
const missingTools = ref<string[]>([])
let persistReady = false

interface StoredTabs {
  tabs: Tab[]
  activeId: string | null
  showLauncher: boolean
  showPlaylists: boolean
}

function tabsStorageKey(): string {
  return `media54:tabs:${props.windowLabel}`
}

function restoreTabs(): StoredTabs | null {
  try {
    const raw = localStorage.getItem(tabsStorageKey())
    if (!raw) return null
    const parsed = JSON.parse(raw) as StoredTabs
    if (!parsed || !Array.isArray(parsed.tabs)) return null
    return {
      tabs: parsed.tabs
        .filter(t => t && typeof t.id === 'string' && t.id.length > 0)
        .map(t => ({ id: t.id, title: typeof t.title === 'string' && t.title ? t.title : 'Коллекция' })),
      activeId: typeof parsed.activeId === 'string' ? parsed.activeId : null,
      showLauncher: parsed.showLauncher !== false,
      showPlaylists: parsed.showPlaylists === true
    }
  } catch {
    return null
  }
}

function persistTabs() {
  if (!persistReady) return
  try {
    localStorage.setItem(
      tabsStorageKey(),
      JSON.stringify({
        tabs: tabs.value,
        activeId: activeId.value,
        showLauncher: showLauncher.value,
        showPlaylists: showPlaylists.value
      })
    )
  } catch {
    /* localStorage может быть недоступен */
  }
}

watch([tabs, activeId, showLauncher, showPlaylists], persistTabs, { deep: true })

const isWorkspaceWindow = computed(() => props.windowLabel.startsWith('workspace-'))
const title = computed(() => {
  if (showPlaylists.value) return 'Media54 — Плейлисты'
  if (showLauncher.value) return 'Media54 — Коллекции'
  const tab = tabs.value.find(t => t.id === activeId.value)
  return tab ? `Media54 — ${tab.title}` : 'Media54'
})

/** Обновляет заголовок нативного окна Tauri. */
async function syncWindowTitle() {
  try {
    await getCurrentWindow().setTitle(title.value)
  } catch {
    /* заголовок не критичен */
  }
}

/** Добавляет коллекцию вкладкой (или активирует уже открытую). */
function addTab(id: string, titleText = 'Коллекция') {
  const existing = tabs.value.find(t => t.id === id)
  if (!existing) {
    tabs.value.push({ id, title: titleText })
  }
  activeId.value = id
  showLauncher.value = false
  showPlaylists.value = false
  void syncWindowTitle()
}

function closeTab(id: string) {
  const idx = tabs.value.findIndex(t => t.id === id)
  if (idx < 0) return
  tabs.value.splice(idx, 1)
  if (activeId.value === id) {
    const next = tabs.value[idx] || tabs.value[idx - 1] || null
    activeId.value = next?.id ?? null
    if (!next) {
      showPlaylists.value = false
      if (!isWorkspaceWindow.value) showLauncher.value = true
      if (isWorkspaceWindow.value) showLauncher.value = true
    }
  }
  void syncWindowTitle()
}

async function detachTab(id: string) {
  try {
    await api.openWorkspaceWindow(id)
    closeTab(id)
  } catch (e) {
    console.error('[workspace] detach failed:', e)
  }
}

function openLauncher() {
  if (document.activeElement instanceof HTMLElement) document.activeElement.blur()
  showLauncher.value = true
  showPlaylists.value = false
  void syncWindowTitle()
}

function openPlaylists() {
  if (document.activeElement instanceof HTMLElement) document.activeElement.blur()
  showPlaylists.value = true
  showLauncher.value = false
  void syncWindowTitle()
}

async function onLauncherOpen(id: string, newWindow = false) {
  if (newWindow && !isWorkspaceWindow.value) {
    try {
      await api.openWorkspaceWindow(id)
      return
    } catch (e) {
      console.error('[workspace] open window failed:', e)
    }
  }
  // Название подтянем из списка коллекций, чтобы вкладка сразу была подписана.
  let titleText = 'Коллекция'
  try {
    const list = await api.collectionsList()
    titleText = list.find(c => c.id === id)?.title ?? titleText
  } catch {
    /* ignore */
  }
  addTab(id, titleText)
}

function onTitleChange(id: string, titleText: string) {
  const tab = tabs.value.find(t => t.id === id)
  if (tab && titleText) {
    tab.title = titleText
    void syncWindowTitle()
  }
}

function onTabClick(id: string) {
  activeId.value = id
  showLauncher.value = false
  showPlaylists.value = false
  void syncWindowTitle()
}

/** Средняя кнопка мыши закрывает вкладку (удобно и привычно). */
function onTabMouseDown(e: MouseEvent, id: string) {
  if (e.button === 1) {
    e.preventDefault()
    closeTab(id)
  }
}

/** Убирает из вкладок удалённые в другом месте коллекции. */
async function onCollectionsChanged() {
  if (!tabs.value.length) return
  try {
    const list = await api.collectionsList()
    const existing = new Set(list.map(c => c.id))
    const before = tabs.value.length
    tabs.value = tabs.value.filter(t => existing.has(t.id))
    if (tabs.value.length !== before) {
      if (activeId.value && !tabs.value.some(t => t.id === activeId.value)) {
        activeId.value = tabs.value[0]?.id ?? null
        if (!activeId.value) {
          showPlaylists.value = false
          showLauncher.value = true
        }
      }
      void syncWindowTitle()
    }
  } catch {
    /* ignore */
  }
}

onMounted(async () => {
  window.addEventListener('media54:collections-changed', onCollectionsChanged)
  void api
    .checkRuntime()
    .then(list => {
      missingTools.value = list || []
    })
    .catch(() => {
      /* диагностика не критична */
    })

  const stored = restoreTabs()
  if (
    stored &&
    !stored.tabs.length &&
    stored.showPlaylists &&
    !isWorkspaceWindow.value
  ) {
    showPlaylists.value = true
    showLauncher.value = false
  }
  if (stored && stored.tabs.length) {
    let existing: Set<string> | null = null
    try {
      const list = await api.collectionsList()
      existing = new Set(list.map(c => c.id))
    } catch {
      /* оставляем сохранённые вкладки */
    }
    tabs.value = existing
      ? stored.tabs.filter(t => existing!.has(t.id))
      : stored.tabs
    if (tabs.value.length) {
      activeId.value = tabs.value.some(t => t.id === stored.activeId)
        ? stored.activeId
        : tabs.value[0].id
      showLauncher.value = stored.showLauncher
      showPlaylists.value = !isWorkspaceWindow.value && stored.showPlaylists
      if (!showLauncher.value && !showPlaylists.value && !activeId.value) {
        showLauncher.value = true
      }
    }
  }

  if (isWorkspaceWindow.value) {
    showPlaylists.value = false
    const id = props.windowLabel.slice('workspace-'.length)
    if (id) {
      if (!tabs.value.some(t => t.id === id)) {
        let titleText = 'Коллекция'
        try {
          const res = await api.collectionLoad(id)
          titleText = res.collection.title
        } catch {
          /* коллекция могла быть удалена */
        }
        addTab(id, titleText)
      } else if (!tabs.value.some(t => t.id === activeId.value)) {
        activeId.value = id
      }
      showLauncher.value = false
      persistReady = true
      persistTabs()
      void syncWindowTitle()
      return
    }
  }
  if (!tabs.value.length && !showPlaylists.value) {
    // Главное окно без сохранённых вкладок стартует с экрана коллекций.
    showLauncher.value = true
  }
  persistReady = true
  persistTabs()
  void syncWindowTitle()
})

onBeforeUnmount(() => {
  window.removeEventListener('media54:collections-changed', onCollectionsChanged)
  persistTabs()
})
</script>

<template>
  <div class="workspace">
    <nav class="tab-bar" aria-label="Вкладки коллекций">
      <button
        class="brand-btn"
        :class="{ active: showLauncher }"
        title="Коллекции"
        @click="openLauncher"
      >
        <span class="brand-mark"><Icon :src="collectionsIcon" /></span>
        <span class="brand-label">Коллекции</span>
      </button>
      <button
        class="nav-btn"
        :class="{ active: showPlaylists }"
        title="Плейлисты"
        @click="openPlaylists"
      >
        <Icon :src="playlistIcon" class="nav-icon" /> Плейлисты
      </button>
      <div class="tabs-scroll">
        <div
          v-for="tab in tabs"
          :key="tab.id"
          class="tab"
          :class="{ active: !showLauncher && !showPlaylists && activeId === tab.id }"
          :title="tab.title"
          @click="onTabClick(tab.id)"
          @mousedown="onTabMouseDown($event, tab.id)"
        >
          <span class="tab-title">{{ tab.title }}</span>
          <button
            class="tab-btn"
            title="Открыть в отдельном окне"
            aria-label="Открыть в отдельном окне"
            @click.stop="detachTab(tab.id)"
          >
            <Icon :src="newTabIcon" />
          </button>
          <button
            class="tab-btn close"
            title="Закрыть вкладку"
            aria-label="Закрыть вкладку"
            @click.stop="closeTab(tab.id)"
          >
            <Icon :src="closeIcon" />
          </button>
        </div>
      </div>
      <button class="new-tab-btn" title="Открыть коллекцию" @click="openLauncher">
        <Icon :src="addIcon" />
      </button>
    </nav>

    <div v-if="missingTools.length" class="runtime-warning" role="status">
      Не найдены внешние компоненты: <strong>{{ missingTools.join(', ') }}</strong>. Установите их
      (см. README) или проверьте PATH/ресурсы приложения — часть функций может не работать.
    </div>

    <div class="workspace-body">
      <PlaylistsView v-if="showPlaylists" />
      <LauncherView v-else-if="showLauncher" @open="onLauncherOpen" />
      <CollectionPanel
        v-else-if="activeId"
        :key="activeId"
        :collection-id="activeId"
        :window-label="windowLabel"
        @title-change="titleText => onTitleChange(activeId!, titleText)"
      />
      <div v-else class="no-tab muted">
        <p>Нет открытых коллекций.</p>
        <button class="btn primary" @click="openLauncher">Открыть список коллекций</button>
      </div>
    </div>
  </div>
</template>

<style scoped>
.workspace {
  height: 100%;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  background: var(--bg);
}
.tab-bar {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 6px 10px;
  background: #08100b;
  border-bottom: 1px solid var(--border);
  flex: none;
  min-height: 42px;
}
.brand-btn {
  display: flex;
  align-items: center;
  gap: 7px;
  padding: 4px 9px 4px 5px;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: rgba(255, 255, 255, 0.03);
  color: var(--text);
  cursor: pointer;
  flex: none;
}
.brand-btn:hover {
  background: rgba(255, 255, 255, 0.08);
}
.brand-btn.active {
  border-color: var(--accent);
  background: rgba(111, 227, 161, 0.1);
}
.nav-btn {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 6px 10px;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: rgba(255, 255, 255, 0.03);
  color: var(--text);
  cursor: pointer;
  font-size: 12px;
  font-weight: 600;
  flex: none;
}
.nav-btn:hover {
  background: rgba(255, 255, 255, 0.08);
}
.nav-btn.active {
  border-color: var(--accent);
  background: rgba(111, 227, 161, 0.1);
  color: var(--accent);
}
.brand-mark {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 26px;
  height: 22px;
  border-radius: 5px;
  font-size: 10px;
  font-weight: 800;
  color: var(--accent-ink);
  background: linear-gradient(135deg, #a9f0c4, #3fc97e);
}
.brand-mark .app-icon {
  width: 15px;
  height: 15px;
}
.brand-label {
  font-size: 12px;
  font-weight: 600;
}
.nav-icon {
  width: 15px;
  height: 15px;
}
.tabs-scroll {
  display: flex;
  align-items: center;
  gap: 4px;
  overflow-x: auto;
  overflow-y: hidden;
  flex: 1;
  min-width: 0;
  scrollbar-width: none;
}
.tabs-scroll::-webkit-scrollbar {
  height: 0;
}
.tab {
  display: flex;
  align-items: center;
  gap: 4px;
  max-width: 230px;
  min-width: 110px;
  padding: 4px 5px 4px 11px;
  border: 1px solid transparent;
  border-radius: 8px;
  background: rgba(255, 255, 255, 0.035);
  color: var(--muted);
  cursor: pointer;
  flex: none;
  transition: background 0.12s, color 0.12s, border-color 0.12s;
}
.tab:hover {
  background: rgba(255, 255, 255, 0.075);
  color: var(--text);
}
.tab.active {
  background: var(--panel);
  border-color: var(--border-strong);
  color: var(--text);
}
.tab-title {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 12.5px;
}
.tab-btn {
  border: none;
  background: transparent;
  color: inherit;
  width: 21px;
  height: 21px;
  border-radius: 5px;
  cursor: pointer;
  font-size: 11px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  opacity: 0.65;
  flex: none;
}
.tab-btn:hover {
  background: rgba(255, 255, 255, 0.12);
  opacity: 1;
}
.tab-btn .app-icon {
  width: 13px;
  height: 13px;
}
.tab-btn.close:hover {
  background: rgba(255, 100, 100, 0.22);
  color: #ffb3b3;
}
.new-tab-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  border: 1px solid var(--border);
  background: transparent;
  color: var(--muted);
  width: 28px;
  height: 28px;
  border-radius: 7px;
  cursor: pointer;
  font-size: 16px;
  line-height: 1;
  flex: none;
}
.new-tab-btn:hover {
  background: rgba(255, 255, 255, 0.08);
  color: var(--text);
}
.runtime-warning {
  padding: 7px 14px;
  font-size: 12px;
  line-height: 1.4;
  color: #ffe0a6;
  background: rgba(255, 190, 90, 0.12);
  border-bottom: 1px solid rgba(255, 190, 90, 0.35);
  flex: none;
}
.workspace-body {
  flex: 1;
  min-height: 0;
  overflow: hidden;
}
.no-tab {
  height: 100%;
  display: flex;
  flex-direction: column;
  gap: 12px;
  align-items: center;
  justify-content: center;
}
</style>
