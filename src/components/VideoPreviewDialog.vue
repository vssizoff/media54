<!--
  VideoPreviewDialog — модальное окно предпросмотра видео.
  Кадры извлекаются backend-ом через ffmpeg (без <video>/GStreamer), поэтому
  окно работает так же, как hover-превью seek. Позиция в таймлайне окна
  независима от реального воспроизведения трека; звук по умолчанию выключен
  и включается отдельной кнопкой (отдельный audio-only mpv-процесс).
  На seek-слайдере отображаются закладки трека, H ставит/убирает их.
-->
<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { api, assetUrl } from '../api'
import Icon from './Icon.vue'
import WaveformSeek from './WaveformSeek.vue'

import playIcon from '../assets/play.svg'
import pauseIcon from '../assets/pause.svg'
import closeIcon from '../assets/close.svg'
import soundOnIcon from '../assets/soundOn.svg'
import soundOffIcon from '../assets/soundOff.svg'

const props = defineProps<{
  collectionId: string
  itemId: string
  title: string
  duration: number
  initialPosition?: number
  bookmarks?: number[]
  trimStart?: number
  trimEnd?: number
  peaks?: number[]
  poster?: string
}>()

const emit = defineEmits<{
  (e: 'close'): void
  (e: 'bookmarks', bookmarks: number[]): void
}>()

const safeDuration = computed(() => (props.duration > 0 ? props.duration : 0))

function clampSec(value: number): number {
  if (!Number.isFinite(value) || value < 0) return 0
  if (safeDuration.value > 0) return Math.min(safeDuration.value, value)
  return value
}

const currentSec = ref(clampSec(props.initialPosition ?? 0))
const playing = ref(false)
const soundOn = ref(false)
const audioStarted = ref(false)
const audioError = ref('')

const frameUrl = ref(props.poster ? assetUrl(props.poster) : '')
const frameLoading = ref(false)
const stageUrl = computed(() => frameUrl.value)

let frameSeq = 0
let inFlight = false
let pendingSec: number | null = null
let timer: number | null = null
let lastTick = 0
let disposed = false

function preloadImage(url: string): Promise<boolean> {
  return new Promise(resolve => {
    const img = new Image()
    img.onload = () => resolve(true)
    img.onerror = () => resolve(false)
    img.src = url
  })
}

async function fetchFrame(sec: number) {
  if (disposed) return
  if (inFlight) {
    pendingSec = sec
    return
  }
  inFlight = true
  const seq = ++frameSeq
  frameLoading.value = true
  try {
    const path = await api.videoPreviewFrame(props.collectionId, props.itemId, sec, {
      width: 960,
      live: true
    })
    const url = assetUrl(path)
    const loaded = await preloadImage(url)
    if (loaded && !disposed && seq === frameSeq) {
      frameUrl.value = url
    }
  } catch {
    /* оставляем предыдущий кадр */
  } finally {
    if (seq === frameSeq) {
      frameLoading.value = false
      inFlight = false
      const next = pendingSec
      pendingSec = null
      if (next != null && !disposed) void fetchFrame(next)
    }
  }
}

function clearTimer() {
  if (timer != null) {
    window.clearInterval(timer)
    timer = null
  }
}

function tick() {
  if (!playing.value) return
  const now = performance.now()
  const dt = Math.min(1, Math.max(0, (now - lastTick) / 1000))
  lastTick = now
  let next = currentSec.value + dt
  if (safeDuration.value > 0 && next >= safeDuration.value) {
    next = safeDuration.value
    currentSec.value = next
    void fetchFrame(next)
    pause()
    return
  }
  currentSec.value = next
  void fetchFrame(next)
}

function startTimer() {
  clearTimer()
  lastTick = performance.now()
  timer = window.setInterval(tick, 100)
}

async function startAudio(sec: number, playNow: boolean) {
  audioError.value = ''
  try {
    await api.videoPreviewAudioStart(props.collectionId, props.itemId, sec, playNow)
    audioStarted.value = true
  } catch (e) {
    soundOn.value = false
    audioStarted.value = false
    audioError.value = `Не удалось включить звук: ${e}`
  }
}

async function stopAudio() {
  audioStarted.value = false
  try {
    await api.videoPreviewAudioStop(props.itemId)
  } catch {
    /* ignore */
  }
}

function play() {
  if (!safeDuration.value) return
  if (currentSec.value >= safeDuration.value - 0.05) {
    currentSec.value = 0
    void fetchFrame(0)
    if (soundOn.value) void startAudio(0, true)
  } else if (soundOn.value) {
    if (audioStarted.value) {
      void api.videoPreviewAudioSetPaused(props.itemId, false).catch(() => {})
    } else {
      void startAudio(currentSec.value, true)
    }
  }
  playing.value = true
  startTimer()
}

function pause() {
  if (!playing.value) {
    clearTimer()
    return
  }
  playing.value = false
  clearTimer()
  if (soundOn.value && audioStarted.value) {
    void api.videoPreviewAudioSetPaused(props.itemId, true).catch(() => {})
  }
}

function togglePlay() {
  if (playing.value) pause()
  else play()
}

async function toggleSound() {
  if (soundOn.value) {
    soundOn.value = false
    if (audioStarted.value) await stopAudio()
    return
  }
  soundOn.value = true
  audioError.value = ''
  await startAudio(currentSec.value, playing.value)
}

function onSeek(sec: number) {
  const next = clampSec(sec)
  currentSec.value = next
  void fetchFrame(next)
  if (soundOn.value && audioStarted.value) {
    void api.videoPreviewAudioSeek(props.itemId, next).catch(() => {})
  }
}

function close() {
  pause()
  if (audioStarted.value) void stopAudio()
  emit('close')
}

function onKeydown(e: KeyboardEvent) {
  if (e.key === 'Escape') {
    e.preventDefault()
    close()
  }
}

function formatTime(sec: number): string {
  if (!Number.isFinite(sec) || sec < 0) sec = 0
  const h = Math.floor(sec / 3600)
  const m = Math.floor((sec % 3600) / 60)
  const s = Math.floor(sec % 60)
  if (h > 0) return `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
}

onMounted(() => {
  window.addEventListener('keydown', onKeydown)
  void fetchFrame(currentSec.value)
})

onBeforeUnmount(() => {
  disposed = true
  frameSeq++
  clearTimer()
  window.removeEventListener('keydown', onKeydown)
  if (audioStarted.value) {
    audioStarted.value = false
    void api.videoPreviewAudioStop(props.itemId).catch(() => {})
  }
})
</script>

<template>
  <Teleport to="body">
    <div class="modal-backdrop video-preview-backdrop" @click.self="close">
      <div class="modal video-preview-modal" role="dialog" aria-modal="true">
        <header class="modal-head">
          <h2 :title="title">Предпросмотр — {{ title }}</h2>
          <button class="icon-btn" aria-label="Закрыть" @click="close">
            <Icon :src="closeIcon" />
          </button>
        </header>
        <div class="video-preview-body">
          <div class="video-frame">
            <img v-if="stageUrl" :src="stageUrl" alt="" draggable="false" />
            <div v-else class="video-frame-empty">Нет кадра</div>
            <div v-if="frameLoading" class="video-frame-loading" aria-hidden="true" />
          </div>
          <div class="video-controls">
            <button
              class="btn small icon primary"
              :data-tip="playing ? 'Пауза' : 'Воспроизвести предпросмотр'"
              :aria-label="playing ? 'Пауза' : 'Воспроизвести предпросмотр'"
              @click="togglePlay"
            >
              <Icon :src="playing ? pauseIcon : playIcon" />
            </button>
            <button
              class="btn small icon"
              :class="{ accent: soundOn }"
              :data-tip="soundOn ? 'Выключить звук' : 'Включить звук'"
              :aria-label="soundOn ? 'Выключить звук' : 'Включить звук'"
              @click="toggleSound"
            >
              <Icon :src="soundOn ? soundOnIcon : soundOffIcon" />
            </button>
            <div class="video-seek">
              <WaveformSeek
                :duration="safeDuration"
                :position="currentSec"
                :peaks="peaks"
                :bookmarks="bookmarks"
                :trim-start="trimStart"
                :trim-end="trimEnd"
                @seek="onSeek"
                @update:bookmarks="value => emit('bookmarks', value)"
              />
            </div>
            <span class="video-time">{{ formatTime(currentSec) }} / {{ formatTime(duration) }}</span>
          </div>
          <p v-if="audioError" class="video-error">{{ audioError }}</p>
          <p class="video-hint muted">
            Позиция предпросмотра не синхронизирована с воспроизведением. Звук по умолчанию
            выключен. Наведите на шкалу и нажмите H, чтобы поставить или убрать закладку.
          </p>
        </div>
      </div>
    </div>
  </Teleport>
</template>

<style scoped>
.video-preview-backdrop {
  z-index: 1100;
}
.video-preview-modal {
  width: min(1040px, 94vw);
  max-height: 92vh;
}
.video-preview-modal .modal-head h2 {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.video-preview-body {
  padding: 14px 16px 16px;
  display: flex;
  flex-direction: column;
  gap: 10px;
  overflow: auto;
  user-select: none;
}
.video-frame {
  position: relative;
  width: 100%;
  aspect-ratio: 16 / 9;
  background: #000;
  border: 1px solid var(--border);
  border-radius: 10px;
  overflow: hidden;
  display: flex;
  align-items: center;
  justify-content: center;
}
.video-frame img {
  width: 100%;
  height: 100%;
  object-fit: contain;
  display: block;
}
.video-frame-empty {
  color: var(--muted);
  font-size: 13px;
}
.video-frame-loading {
  position: absolute;
  left: 0;
  right: 0;
  top: 0;
  height: 3px;
  background: linear-gradient(90deg, transparent, var(--accent), transparent);
  opacity: 0.75;
  animation: video-frame-scan 1.1s linear infinite;
}
@keyframes video-frame-scan {
  0%,
  100% {
    opacity: 0.35;
  }
  50% {
    opacity: 0.9;
  }
}
.video-controls {
  display: flex;
  align-items: center;
  gap: 10px;
}
.video-seek {
  flex: 1;
  min-width: 0;
  display: flex;
  align-items: center;
}
.video-time {
  flex: none;
  font-size: 12px;
  color: var(--muted);
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}
.video-hint {
  margin: 0;
  font-size: 12px;
}
.video-error {
  margin: 0;
  font-size: 12px;
  color: #ff9f9f;
}
</style>
