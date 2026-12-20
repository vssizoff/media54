<!--
  PreviewView — маленькое always-on-top окно с превью текущей сцены.
--> 
<script setup lang="ts">
/**
 * PreviewView — содержимое маленького always-on-top окна `preview`.
 *
 * Показывает текущий контент сцены по событиям `stage:state` / `player:state`.
 * Для видео/изображений/аудио используется сжатый thumbnail (без второго
 * декодера и без второго mpv), для PDF — уменьшенная страница, отрендеренная
 * backend-ом через pdftoppm и закэшированная в pages/.
 */
import { computed, ref, watch } from 'vue'
import { api, assetUrl } from '../api'
import Icon from '../components/Icon.vue'
import { appState, emptyPlayer, emptyStage, playerForItem } from '../state'

import audioIcon from '../assets/audio.svg'
import videoIcon from '../assets/video.svg'
import imageIcon from '../assets/image.svg'
import presentationIcon from '../assets/presentation.svg'
import otherIcon from '../assets/other.svg'
import closeIcon from '../assets/close.svg'

const pdfPreview = ref('')
const pinned = ref(true)

async function togglePin() {
  try {
    pinned.value = await api.previewSetAlwaysOnTop(!pinned.value)
  } catch (e) {
    console.warn('[preview] pin toggle failed', e)
  }
}

const previewStage = computed(() => {
  const cid = appState.previewCollectionId
  return cid ? (appState.stages[cid] ?? emptyStage(cid)) : emptyStage()
})

const previewPlayer = computed(() => {
  const cid = previewStage.value.collectionId
  const iid = previewStage.value.itemId
  return cid && iid ? playerForItem(cid, iid) : emptyPlayer(cid, iid)
})

/** Для PDF-презентации подгружаем (или берём из кэша) страницу шириной 640px. */
async function loadPdfPreview() {
  const st = previewStage.value
  if (!st.active || st.kind !== 'presentation' || !st.collectionId || !st.itemId) {
    pdfPreview.value = ''
    return
  }
  try {
    const path = await api.ensurePdfPage(st.collectionId, st.itemId, Math.max(1, st.page || 1), 640)
    pdfPreview.value = assetUrl(path)
  } catch (e) {
    console.warn('[preview] pdf page failed', e)
    pdfPreview.value = ''
  }
}

watch(
  () => [
    previewStage.value.active,
    previewStage.value.kind,
    previewStage.value.collectionId,
    previewStage.value.itemId,
    previewStage.value.page
  ],
  () => void loadPdfPreview(),
  { immediate: true }
)

const imageSrc = computed(() => {
  const st = previewStage.value
  if (!st.active || st.blocked) return ''
  if (st.kind === 'presentation') return pdfPreview.value
  if (st.thumbPath) return assetUrl(st.thumbPath)
  // fallback: если превью не сгенерировалось, для картинки можно показать оригинал
  if (st.kind === 'image' && st.path) return assetUrl(st.path)
  return ''
})

const fallbackIcon = computed(() => {
  switch (previewStage.value.kind) {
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

const playerActiveHere = computed(
  () =>
    previewPlayer.value.active &&
    previewPlayer.value.collectionId === previewStage.value.collectionId &&
    previewPlayer.value.itemId === previewStage.value.itemId
)

const progress = computed(() => {
  if (!playerActiveHere.value || !previewPlayer.value.duration) return 0
  return Math.max(0, Math.min(1, previewPlayer.value.position / previewPlayer.value.duration))
})

const positionText = computed(() => {
  const p = previewPlayer.value.position || 0
  const m = Math.floor(p / 60)
  const s = Math.floor(p % 60)
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
})

const statusText = computed(() => {
  const st = previewStage.value
  if (!st.active) return 'Сцена пуста'
  if (st.blocked) return 'Заглушено'
  if (st.kind === 'presentation') return `Страница ${Math.max(1, st.page)} из ${Math.max(1, st.pages)}`
  if (playerActiveHere.value) {
    return `${previewPlayer.value.playing ? '▶' : '⏸'} ${positionText.value}`
  }
  return 'На проекторе'
})

async function hidePreview() {
  try {
    await api.previewToggle()
  } catch {
    /* ignore */
  }
}
</script>

<template>
  <div class="preview-window" :class="{ empty: !previewStage.active }">
    <div class="preview-media">
      <div v-if="previewStage.active && previewStage.blocked" class="preview-blocked">
        <span>Заглушено</span>
      </div>
      <img v-else-if="imageSrc" :src="imageSrc" alt="" draggable="false" />
      <Icon v-else-if="previewStage.active" :src="fallbackIcon" class="fallback-icon" />
      <div v-else class="preview-empty">
        <span class="empty-mark">M54</span>
        <span class="muted">Нет активной сцены</span>
      </div>
    </div>
    <footer class="preview-foot">
      <span class="preview-title" :title="previewStage.title">
        {{ previewStage.active ? previewStage.title : 'Media54 Preview' }}
      </span>
      <span class="preview-status">{{ statusText }}</span>
      <button
        class="preview-hide preview-pin"
        :class="{ active: pinned }"
        :title="pinned ? 'Снять закрепление поверх окон' : 'Закрепить поверх всех окон'"
        @click="togglePin"
      >
        📌
      </button>
      <button class="preview-hide" title="Скрыть окно Preview" aria-label="Скрыть окно Preview" @click="hidePreview">
        <Icon :src="closeIcon" />
      </button>
    </footer>
    <div v-if="playerActiveHere" class="preview-progress">
      <div class="preview-progress-fill" :style="{ width: (progress * 100).toFixed(1) + '%' }"></div>
    </div>
  </div>
</template>

<style scoped>
.preview-window {
  position: relative;
  height: 100%;
  width: 100%;
  display: flex;
  flex-direction: column;
  background: #05080e;
  overflow: hidden;
}
.preview-media {
  position: relative;
  flex: 1;
  min-height: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  background: #000;
}
.preview-media img {
  width: 100%;
  height: 100%;
  object-fit: contain;
  display: block;
}
.preview-media .fallback-icon {
  width: 40px;
  height: 40px;
  opacity: 0.55;
}
.preview-blocked {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 100%;
  height: 100%;
  background: #000;
  color: var(--muted);
  font-size: 12px;
  letter-spacing: 0.08em;
  text-transform: uppercase;
}
.preview-empty {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 4px;
  font-size: 11px;
}
.empty-mark {
  font-size: 20px;
  font-weight: 800;
  letter-spacing: 0.08em;
  color: rgba(111, 227, 161, 0.4);
}
.preview-foot {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 4px 8px;
  background: rgba(7, 14, 10, 0.94);
  border-top: 1px solid rgba(255, 255, 255, 0.08);
  font-size: 11px;
  min-height: 26px;
}
.preview-title {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-weight: 600;
}
.preview-status {
  color: var(--muted);
  white-space: nowrap;
  font-variant-numeric: tabular-nums;
}
.preview-hide {
  border: none;
  background: transparent;
  color: var(--muted);
  width: 18px;
  height: 18px;
  border-radius: 4px;
  cursor: pointer;
  font-size: 10px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  padding: 0;
}
.preview-hide:hover {
  background: rgba(255, 255, 255, 0.12);
  color: var(--text);
}
.preview-hide .app-icon {
  width: 13px;
  height: 13px;
}
.preview-pin {
  font-size: 9px;
  opacity: 0.45;
  filter: grayscale(1);
}
.preview-pin.active {
  opacity: 1;
  filter: none;
}
.preview-progress {
  position: absolute;
  left: 0;
  right: 0;
  bottom: 0;
  height: 2px;
  background: rgba(255, 255, 255, 0.12);
}
.preview-progress-fill {
  height: 100%;
  background: var(--accent);
}
</style>
