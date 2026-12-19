<!--
  VideoPreview — небольшое превью видео-трека в главном окне.
  Показывает постер (thumb), а при необходимости лениво запрашивает у backend
  сжатый proxy `previews/<itemId>.mp4` и проигрывает его без звука. Если трек
  сейчас активен на сцене — синхронизируется с master-плеером по позиции и
  play/pause (без запуска отдельного mpv/аудио).
-->
<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import { api, assetUrl } from '../api'
import { appState, emptyPlayer, emptyStage, ensureCollectionState } from '../state'
import playIcon from '../assets/play.svg'
import pauseIcon from '../assets/pause.svg'

const props = withDefaults(
  defineProps<{
    collectionId: string
    itemId: string
    poster?: string | null
    /** Синхронизировать воспроизведение с master-плеером, когда трек активен. */
    syncPlayer?: boolean
    /** Показывать чёрный экран/надпись, когда сцена коллекции заглушена. */
    mirrorBlocked?: boolean
    /** Сразу загружать proxy (например, в правой панели активной сцены). */
    autoload?: boolean
  }>(),
  { syncPlayer: true, mirrorBlocked: false, autoload: false }
)

ensureCollectionState(props.collectionId)
const stage = computed(() => appState.stages[props.collectionId] ?? emptyStage(props.collectionId))
const player = computed(() => appState.players[props.collectionId] ?? emptyPlayer(props.collectionId))

const isActive = computed(() => stage.value.active && stage.value.itemId === props.itemId)
const playerActive = computed(
  () => player.value.active && player.value.itemId === props.itemId
)
const playing = computed(() => isActive.value && playerActive.value && player.value.playing)
const blocked = computed(() => props.mirrorBlocked && isActive.value && stage.value.blocked)

const videoEl = ref<HTMLVideoElement | null>(null)
const previewSrc = ref('')
const loading = ref(false)
const error = ref('')
const localPlaying = ref(false)
const wantedPlay = ref(false)
let requestToken = 0

const posterUrl = computed(() => assetUrl(props.poster || ''))
const previewPlaying = computed(() => {
  if (isActive.value && playerActive.value) return playing.value
  return localPlaying.value
})

async function loadPreview(playAfterLoad = false) {
  if (playAfterLoad) wantedPlay.value = true
  if (previewSrc.value || loading.value) return
  const token = ++requestToken
  loading.value = true
  error.value = ''
  try {
    const path = await api.ensureVideoPreview(props.collectionId, props.itemId)
    if (token !== requestToken) return
    previewSrc.value = assetUrl(path)
  } catch (e) {
    if (token !== requestToken) return
    error.value = String(e)
  } finally {
    if (token === requestToken) loading.value = false
  }
}

function pauseElement() {
  const v = videoEl.value
  if (v && !v.paused) v.pause()
}

function applyPlayerSync(forceSeek = false) {
  if (!props.syncPlayer) return
  const v = videoEl.value
  if (!v || !previewSrc.value) return
  if (!isActive.value || !playerActive.value) {
    if (!isActive.value) {
      pauseElement()
      localPlaying.value = false
    }
    return
  }
  if (blocked.value) {
    pauseElement()
    return
  }
  const pos = Math.max(0, player.value.position || 0)
  const videoDuration = Number.isFinite(v.duration) && v.duration > 0 ? v.duration : pos
  const target = Math.min(pos, Math.max(0, videoDuration - 0.05))
  if (forceSeek || Math.abs(v.currentTime - target) > 0.6) {
    try {
      v.currentTime = target
    } catch {
      /* metadata ещё не готова */
    }
  }
  if (player.value.playing) {
    if (v.paused) void v.play().catch(() => {})
  } else if (!v.paused) {
    v.pause()
  }
}

async function onLoadedMetadata() {
  await nextTick()
  if (isActive.value && playerActive.value && props.syncPlayer) {
    applyPlayerSync(true)
    return
  }
  if (wantedPlay.value && videoEl.value) {
    wantedPlay.value = false
    try {
      await videoEl.value.play()
      localPlaying.value = true
    } catch {
      localPlaying.value = false
    }
  }
}

async function toggleLocal() {
  if (blocked.value) return
  if (isActive.value) {
    // Активная сцена: управляем тем же master-плеером, а не вторым декодером.
    try {
      if (!playerActive.value) {
        if (stage.value.blocked) {
          await api.stageSetBlocked(props.collectionId, false)
          await api.stageShowItem(props.collectionId, props.itemId, {
            autoplay: true,
            reveal: true
          })
        } else {
          await api.stageShowItem(props.collectionId, props.itemId, {
            autoplay: true,
            reveal: false
          })
        }
      } else if (player.value.playing && !stage.value.blocked) {
        await api.stagePause(props.collectionId)
      } else {
        await api.stageResumeReveal(props.collectionId)
      }
    } catch (e) {
      console.warn('[video-preview] stage toggle failed', e)
    }
    return
  }
  if (!previewSrc.value) {
    void loadPreview(true)
    return
  }
  const v = videoEl.value
  if (!v) return
  if (v.paused) {
    if (v.ended || (v.duration && v.currentTime >= v.duration - 0.05)) {
      try {
        v.currentTime = 0
      } catch {
        /* ignore */
      }
    }
    try {
      await v.play()
      localPlaying.value = true
    } catch {
      localPlaying.value = false
    }
  } else {
    v.pause()
    localPlaying.value = false
  }
}

watch(
  () => [props.collectionId, props.itemId] as const,
  () => {
    requestToken++
    previewSrc.value = ''
    error.value = ''
    loading.value = false
    localPlaying.value = false
    wantedPlay.value = false
    if (props.autoload) void loadPreview()
  }
)

watch(
  () => [props.autoload, isActive.value] as const,
  ([autoload, active]) => {
    if (autoload || active) void loadPreview()
  },
  { immediate: true }
)

watch(
  () => [
    isActive.value,
    playerActive.value,
    playing.value,
    blocked.value,
    player.value.position
  ] as const,
  () => {
    if (props.syncPlayer) applyPlayerSync()
  }
)

watch(
  () => [previewSrc.value, blocked.value] as const,
  () => {
    if (!previewSrc.value) return
    void nextTick(() => {
      if (isActive.value && playerActive.value && props.syncPlayer) {
        applyPlayerSync(true)
      } else if (blocked.value) {
        pauseElement()
      }
    })
  }
)

function onVideoEnded() {
  localPlaying.value = false
  if (isActive.value && playerActive.value && props.syncPlayer) {
    // master сам сообщит о конце; просто держим последний кадр proxy
    return
  }
}

function onVideoPlay() {
  if (!isActive.value) localPlaying.value = true
}

function onVideoPause() {
  if (!isActive.value || !props.syncPlayer) localPlaying.value = false
}
</script>

<template>
  <div
    class="video-preview"
    :class="{ blocked, ready: !!previewSrc }"
    :title="error || 'Превью видео'"
    @click="toggleLocal"
  >
    <video
      v-if="previewSrc"
      :key="previewSrc"
      ref="videoEl"
      :src="previewSrc"
      :poster="posterUrl || undefined"
      muted
      playsinline
      preload="metadata"
      @loadedmetadata="onLoadedMetadata"
      @play="onVideoPlay"
      @pause="onVideoPause"
      @ended="onVideoEnded"
    ></video>
    <img v-else-if="posterUrl" class="video-poster" :src="posterUrl" alt="" draggable="false" />
    <div v-else class="video-placeholder">Видео</div>

    <div v-if="blocked" class="blocked-overlay">
      <span>Заглушено</span>
    </div>
    <template v-else>
      <div v-if="loading" class="preview-status">Готовим превью…</div>
      <div v-else-if="error && !previewSrc" class="preview-status error" :title="error">
        Превью недоступно
      </div>
      <button
        v-else
        class="preview-play-btn"
        type="button"
        :title="previewPlaying ? 'Пауза' : 'Воспроизвести превью'"
        @click.stop="toggleLocal"
      >
        <img :src="previewPlaying ? pauseIcon : playIcon" alt="" />
      </button>
    </template>
  </div>
</template>

<style scoped>
.video-preview {
  position: relative;
  width: 100%;
  height: 100%;
  min-height: 0;
  background: #000;
  overflow: hidden;
  cursor: pointer;
  display: flex;
  align-items: center;
  justify-content: center;
}
.video-preview video,
.video-poster {
  width: 100%;
  height: 100%;
  object-fit: contain;
  display: block;
  background: #000;
}
.video-placeholder {
  color: var(--muted);
  font-size: 12px;
}
.blocked-overlay {
  position: absolute;
  inset: 0;
  background: #000;
  color: var(--muted);
  display: flex;
  align-items: center;
  justify-content: center;
  font-size: 12px;
  letter-spacing: 0.04em;
  text-transform: uppercase;
}
.preview-play-btn {
  position: absolute;
  right: 6px;
  bottom: 6px;
  width: 30px;
  height: 30px;
  border-radius: 50%;
  border: 1px solid rgba(255, 255, 255, 0.28);
  background: rgba(5, 8, 14, 0.72);
  color: var(--text);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  cursor: pointer;
  padding: 0;
}
.preview-play-btn:hover {
  background: rgba(30, 42, 61, 0.95);
  border-color: var(--accent);
}
.preview-play-btn img {
  width: 14px;
  height: 14px;
}
.preview-status {
  position: absolute;
  right: 6px;
  bottom: 6px;
  padding: 2px 6px;
  border-radius: 6px;
  background: rgba(5, 8, 14, 0.78);
  color: var(--muted);
  font-size: 10px;
  max-width: 90%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.preview-status.error {
  color: #ffb3b3;
}
</style>
