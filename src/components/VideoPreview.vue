<!--
  Живой предпросмотр проектора для видео в правой панели.
  Кадры извлекаются backend-ом через ffmpeg и показываются как JPEG-картинки
  (<img>). Это сознательно не <video>/GStreamer и не встроенный libmpv:
  никаких новых нативных зависимостей, поэтому упаковка AppImage не страдает.
-->
<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { api, assetUrl } from '../api'
import { appState, emptyPlayer, emptyStage, ensureCollectionState } from '../state'

const props = withDefaults(
  defineProps<{
    collectionId: string
    itemId: string
    poster?: string | null
    mirrorBlocked?: boolean
  }>(),
  { mirrorBlocked: false }
)

ensureCollectionState(props.collectionId)
const stage = computed(() => appState.stages[props.collectionId] ?? emptyStage(props.collectionId))
const player = computed(() => appState.players[props.collectionId] ?? emptyPlayer(props.collectionId))
const active = computed(() => stage.value.active && stage.value.itemId === props.itemId)
const playerActive = computed(() => player.value.active && player.value.itemId === props.itemId)
const blocked = computed(() => props.mirrorBlocked && active.value && stage.value.blocked)
const posterUrl = computed(() => assetUrl(props.poster || ''))

const frameUrl = ref('')
const frameLoading = ref(false)
let timer: number | null = null
let inFlight = false
let frameSeq = 0
let lastPreviewPos = -1

function clearTimer() {
  if (timer != null) {
    window.clearInterval(timer)
    timer = null
  }
}

function preloadImage(url: string): Promise<boolean> {
  return new Promise(resolve => {
    const img = new Image()
    img.onload = () => resolve(true)
    img.onerror = () => resolve(false)
    img.src = url
  })
}

async function fetchFrame() {
  if (!active.value || blocked.value || !props.itemId) return
  if (inFlight) return
  inFlight = true
  const seq = ++frameSeq
  const itemId = props.itemId
  const pos = Math.max(0, playerActive.value ? player.value.position : 0)
  lastPreviewPos = pos
  frameLoading.value = true
  try {
    const path = await api.videoPreviewFrame(props.collectionId, itemId, pos, {
      width: 480,
      live: true
    })
    const url = assetUrl(path)
    const loaded = await preloadImage(url)
    if (
      loaded &&
      seq === frameSeq &&
      active.value &&
      !blocked.value &&
      props.itemId === itemId
    ) {
      frameUrl.value = url
    }
  } catch {
    /* оставляем предыдущий кадр/постер */
  } finally {
    frameLoading.value = false
    inFlight = false
    // Если за время запроса позиция изменилась на паузе (seek), догоняем кадр.
    if (active.value && !blocked.value && !player.value.playing) {
      const current = playerActive.value ? player.value.position : 0
      if (Math.abs(current - lastPreviewPos) > 0.15) void fetchFrame()
    }
  }
}

function restartTimer() {
  clearTimer()
  frameSeq++
  if (!active.value || blocked.value) {
    frameUrl.value = ''
    return
  }
  void fetchFrame()
  timer = window.setInterval(() => {
    if (active.value && !blocked.value && player.value.playing) void fetchFrame()
  }, 200)
}

watch(
  [active, blocked, () => props.itemId, () => props.collectionId],
  () => {
    frameUrl.value = ''
    lastPreviewPos = -1
    restartTimer()
  },
  { immediate: true }
)

watch(
  () => player.value.position,
  pos => {
    if (
      active.value &&
      !blocked.value &&
      !player.value.playing &&
      Math.abs(pos - lastPreviewPos) > 0.15
    ) {
      void fetchFrame()
    }
  }
)

watch(
  () => player.value.playing,
  playing => {
    if (!playing && active.value && !blocked.value) void fetchFrame()
  }
)

onBeforeUnmount(() => {
  clearTimer()
  frameSeq++
})

const displayUrl = computed(() => {
  if (blocked.value) return ''
  return frameUrl.value || posterUrl.value
})
</script>

<template>
  <div class="video-preview" title="Предпросмотр проектора">
    <img
      v-if="displayUrl"
      class="video-poster"
      :class="{ 'is-live': !!frameUrl && !blocked }"
      :src="displayUrl"
      alt=""
      draggable="false"
    />
    <div v-else class="video-placeholder">Видео</div>
    <div v-if="blocked" class="blocked-overlay">Заглушено</div>
    <div
      v-if="frameLoading && !blocked && !frameUrl"
      class="preview-loading"
      aria-hidden="true"
    ></div>
  </div>
</template>

<style scoped>
.video-preview {
  position: relative;
  width: 100%;
  height: 100%;
  min-height: 0;
  overflow: hidden;
  display: flex;
  align-items: center;
  justify-content: center;
  background: #000;
}
.video-poster {
  width: 100%;
  height: 100%;
  object-fit: contain;
  display: block;
}
.video-placeholder {
  color: var(--muted);
  font-size: 12px;
}
.blocked-overlay {
  position: absolute;
  inset: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  background: #000;
  color: var(--muted);
  font-size: 12px;
  text-transform: uppercase;
  z-index: 2;
}
.preview-loading {
  position: absolute;
  left: 0;
  top: 0;
  right: 0;
  height: 2px;
  background: linear-gradient(90deg, transparent, var(--accent), transparent);
  opacity: 0.7;
  animation: preview-scan 1.1s linear infinite;
}
@keyframes preview-scan {
  0% {
    transform: translateY(0);
    opacity: 0.75;
  }
  100% {
    transform: translateY(0);
    opacity: 0.25;
  }
}
</style>
