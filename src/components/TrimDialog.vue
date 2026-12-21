<!--
  TrimDialog — отдельный интерфейс выбора начала и конца обрезки на
  waveform-слайдере. Обрезка не изменяет исходный файл: сохраняются только
  trimStart/trimEnd, которые применяются при экспорте обработанной версии.
-->
<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import Icon from './Icon.vue'
import closeIcon from '../assets/close.svg'

const props = defineProps<{
  title: string
  kind: 'audio' | 'video'
  duration: number
  peaks?: number[]
  bookmarks?: number[]
  initialStart?: number
  initialEnd?: number
  /** Загрузчик кадра предпросмотра (для видео); при наведении показывает кадр. */
  previewLoader?: ((sec: number) => Promise<string | null>) | null
}>()

const emit = defineEmits<{
  (e: 'close'): void
  (e: 'save', start: number, end: number): void
  (e: 'clear'): void
  (e: 'update:bookmarks', bookmarks: number[]): void
}>()

const safeDuration = computed(() => (props.duration > 0 ? props.duration : 0))
const minGap = computed(() => Math.min(0.05, safeDuration.value / 2))

function clampSec(value: number): number {
  if (!Number.isFinite(value) || value < 0) return 0
  if (safeDuration.value > 0) return Math.min(safeDuration.value, value)
  return value
}

const start = ref(clampSec(props.initialStart ?? 0))
const end = ref(
  clampSec(
    props.initialEnd != null
      ? props.initialEnd
      : safeDuration.value > 0
        ? safeDuration.value
        : 0
  )
)
if (end.value < start.value) end.value = start.value

const hadTrim = computed(
  () =>
    props.initialStart != null &&
    props.initialEnd != null &&
    props.initialEnd > props.initialStart + 0.001
)

const startPct = computed(() => {
  if (!safeDuration.value) return 0
  return Math.max(0, Math.min(100, (start.value / safeDuration.value) * 100))
})
const endPct = computed(() => {
  if (!safeDuration.value) return 0
  return Math.max(0, Math.min(100, (end.value / safeDuration.value) * 100))
})
const selectedDuration = computed(() => Math.max(0, end.value - start.value))
const bookmarkMarkers = computed(() => {
  const dur = safeDuration.value
  if (!dur) return []
  return (props.bookmarks ?? [])
    .filter(b => Number.isFinite(b) && b >= 0 && b <= dur + 0.001)
    .sort((a, b) => a - b)
    .map(sec => ({
      sec,
      pct: Math.max(0, Math.min(100, (sec / dur) * 100)),
      label: formatTime(sec)
    }))
})

const track = ref<HTMLDivElement | null>(null)
const canvas = ref<HTMLCanvasElement | null>(null)
const dragging = ref<'start' | 'end' | null>(null)
const hoverHandle = ref<'start' | 'end' | null>(null)
const hoverX = ref<number | null>(null)
const hoverSec = ref<number | null>(null)
const hoverWidth = ref(0)
const BOOKMARK_HIT_PX = 7
let ro: ResizeObserver | null = null

interface HoverPreview {
  visible: boolean
  x: number
  top: number
  bottom: number
  below: boolean
  sec: number
  bucket: number
  url: string | null
  loading: boolean
}

const hover = ref<HoverPreview>({
  visible: false,
  x: 0,
  top: 0,
  bottom: 0,
  below: false,
  sec: 0,
  bucket: -1,
  url: null,
  loading: false
})
let previewTimer: number | null = null
let previewSeq = 0
let previewInFlight = false
let pendingPreview: { sec: number; bucket: number } | null = null

const hoverStyle = computed(() => {
  if (!hover.value.visible) return {}
  if (hover.value.below) {
    return {
      left: `${hover.value.x}px`,
      top: `${hover.value.bottom + 8}px`,
      transform: 'translateX(-50%)'
    }
  }
  return {
    left: `${hover.value.x}px`,
    top: `${hover.value.top - 8}px`,
    transform: 'translate(-50%, -100%)'
  }
})

const hoverPct = computed(() => {
  if (hoverSec.value == null || !safeDuration.value) return 0
  return Math.max(0, Math.min(100, (hoverSec.value / safeDuration.value) * 100))
})

const hoveredBookmarkIndex = computed(() => {
  if (hoverX.value == null || !hoverWidth.value || !safeDuration.value) return -1
  let best = -1
  let bestDist = BOOKMARK_HIT_PX
  for (let i = 0; i < bookmarkMarkers.value.length; i++) {
    const bx = (bookmarkMarkers.value[i].sec / safeDuration.value) * hoverWidth.value
    const dist = Math.abs(bx - hoverX.value)
    if (dist <= bestDist) {
      best = i
      bestDist = dist
    }
  }
  return best
})

function formatTime(sec: number): string {
  if (!Number.isFinite(sec) || sec < 0) sec = 0
  const total = Math.floor(sec)
  const h = Math.floor(total / 3600)
  const m = Math.floor((total % 3600) / 60)
  const s = total % 60
  const whole = `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
  return h > 0 ? `${h}:${whole}` : whole
}

function draw() {
  const c = canvas.value
  const host = track.value
  if (!c || !host) return
  const rect = host.getBoundingClientRect()
  if (rect.width <= 0 || rect.height <= 0) return
  const dpr = window.devicePixelRatio || 1
  if (c.width !== Math.round(rect.width * dpr) || c.height !== Math.round(rect.height * dpr)) {
    c.width = Math.round(rect.width * dpr)
    c.height = Math.round(rect.height * dpr)
  }
  const ctx = c.getContext('2d')
  if (!ctx) return
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0)
  const w = rect.width
  const h = rect.height
  ctx.clearRect(0, 0, w, h)
  const mid = h / 2
  const peaks = props.peaks && props.peaks.length ? props.peaks : null
  if (peaks) {
    const n = peaks.length
    const barW = Math.max(1, Math.floor(w / n))
    const step = w / n
    for (let i = 0; i < n; i++) {
      const x = i * step
      const amp = Math.max(0.015, Math.min(1, peaks[i])) * (h / 2 - 5)
      ctx.fillStyle = 'rgba(190, 205, 225, 0.3)'
      ctx.fillRect(x, mid - amp, Math.max(1, barW), amp * 2)
    }
  } else {
    ctx.fillStyle = 'rgba(190, 205, 225, 0.28)'
    ctx.fillRect(0, mid - 1, w, 2)
  }
}

function timeFromClientX(clientX: number): number {
  const host = track.value
  if (!host || !safeDuration.value) return 0
  const rect = host.getBoundingClientRect()
  if (rect.width <= 0) return 0
  const x = Math.max(0, Math.min(rect.width, clientX - rect.left))
  return (x / rect.width) * safeDuration.value
}

function setStartFromSec(sec: number) {
  start.value = Math.max(0, Math.min(end.value - minGap.value, clampSec(sec)))
}
function setEndFromSec(sec: number) {
  end.value = Math.min(
    safeDuration.value,
    Math.max(start.value + minGap.value, clampSec(sec))
  )
}

function onInputStart(e: Event) {
  const value = Number((e.target as HTMLInputElement).value)
  if (!Number.isFinite(value)) return
  start.value = Math.max(0, Math.min(end.value - minGap.value, clampSec(value)))
}

function onInputEnd(e: Event) {
  const value = Number((e.target as HTMLInputElement).value)
  if (!Number.isFinite(value)) return
  end.value = Math.min(
    safeDuration.value,
    Math.max(start.value + minGap.value, clampSec(value))
  )
}

function resetHoverPreview() {
  hover.value.visible = false
  hover.value.url = null
  hover.value.loading = false
  if (previewTimer != null) {
    window.clearTimeout(previewTimer)
    previewTimer = null
  }
  previewSeq++
  pendingPreview = null
}

function clearHoverPointer() {
  hoverX.value = null
  hoverSec.value = null
  hoverWidth.value = 0
  hoverHandle.value = null
  if (hover.value.visible) resetHoverPreview()
}

async function loadPreview(sec: number, bucket: number) {
  const loader = props.previewLoader
  if (!loader) return
  if (previewInFlight) {
    pendingPreview = { sec, bucket }
    return
  }
  previewInFlight = true
  const seq = ++previewSeq
  try {
    const url = await loader(Math.max(0, sec))
    if (seq === previewSeq && hover.value.visible && hover.value.bucket === bucket) {
      hover.value.url = url
      hover.value.loading = false
    }
  } catch {
    if (seq === previewSeq && hover.value.visible && hover.value.bucket === bucket) {
      hover.value.loading = false
    }
  } finally {
    previewInFlight = false
    const pending = pendingPreview
    pendingPreview = null
    if (pending && hover.value.visible && hover.value.bucket === pending.bucket) {
      void loadPreview(pending.sec, pending.bucket)
    }
  }
}

function scheduleHoverPreview(sec: number, bucket: number) {
  if (!props.previewLoader) return
  if (previewTimer != null) window.clearTimeout(previewTimer)
  previewTimer = window.setTimeout(() => {
    previewTimer = null
    void loadPreview(sec, bucket)
  }, 90)
}

function updateHoverHandle(clientX: number) {
  const host = track.value
  if (!host || !safeDuration.value) {
    hoverHandle.value = null
    return
  }
  const rect = host.getBoundingClientRect()
  if (rect.width <= 0) {
    hoverHandle.value = null
    return
  }
  const x = clientX - rect.left
  const sx = (start.value / safeDuration.value) * rect.width
  const ex = (end.value / safeDuration.value) * rect.width
  const ds = Math.abs(x - sx)
  const de = Math.abs(x - ex)
  if (Math.min(ds, de) > 16) {
    hoverHandle.value = null
    return
  }
  hoverHandle.value = ds <= de ? 'start' : 'end'
}

function updateHover(e: PointerEvent) {
  const host = track.value
  if (!host || !safeDuration.value) {
    if (hover.value.visible) resetHoverPreview()
    clearHoverPointer()
    return
  }
  const rect = host.getBoundingClientRect()
  if (rect.width <= 0) return
  const x = Math.max(0, Math.min(rect.width, e.clientX - rect.left))
  const sec = (x / rect.width) * safeDuration.value
  hoverWidth.value = rect.width
  hoverX.value = x
  hoverSec.value = sec
  updateHoverHandle(e.clientX)
  if (!props.previewLoader) {
    if (hover.value.visible) resetHoverPreview()
    return
  }
  const bucket = Math.floor(sec)
  const below = rect.top < 160
  const left = Math.max(92, Math.min(window.innerWidth - 92, e.clientX))
  const changed = !hover.value.visible || hover.value.bucket !== bucket
  hover.value = {
    visible: true,
    x: left,
    top: rect.top,
    bottom: rect.bottom,
    below,
    sec,
    bucket,
    url: hover.value.url,
    loading: changed ? true : hover.value.loading
  }
  if (changed) scheduleHoverPreview(sec, bucket)
}

function onPointerDown(e: PointerEvent) {
  if (!safeDuration.value) return
  e.preventDefault()
  const host = track.value
  if (!host) return
  updateHover(e)
  const rect = host.getBoundingClientRect()
  const x = e.clientX - rect.left
  const sx = (start.value / safeDuration.value) * rect.width
  const ex = (end.value / safeDuration.value) * rect.width
  const ds = Math.abs(x - sx)
  const de = Math.abs(x - ex)
  const chosen: 'start' | 'end' = ds <= de ? 'start' : 'end'
  dragging.value = chosen
  hoverHandle.value = chosen
  host.setPointerCapture?.(e.pointerId)
  const sec = timeFromClientX(e.clientX)
  if (chosen === 'start') setStartFromSec(sec)
  else setEndFromSec(sec)
}

function onPointerMove(e: PointerEvent) {
  updateHover(e)
  if (!dragging.value) return
  const sec = timeFromClientX(e.clientX)
  if (dragging.value === 'start') setStartFromSec(sec)
  else setEndFromSec(sec)
}

function onPointerUp(e: PointerEvent) {
  if (!dragging.value) return
  dragging.value = null
  const host = track.value
  host?.releasePointerCapture?.(e.pointerId)
  updateHover(e)
}

function onPointerLeave() {
  if (dragging.value) return
  clearHoverPointer()
}

function resetRange() {
  start.value = 0
  end.value = safeDuration.value
}

function save() {
  if (!safeDuration.value) {
    emit('close')
    return
  }
  const s = clampSec(start.value)
  const e = clampSec(end.value)
  if (e <= s) return
  emit('save', s, e)
}

function isTypingTarget(target: EventTarget | null): boolean {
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

function toggleBookmarkAtHover(e: KeyboardEvent) {
  if (e.repeat || e.ctrlKey || e.metaKey || e.altKey) return
  const isH = e.code === 'KeyH' || e.key.toLowerCase() === 'h'
  if (!isH) return
  if (isTypingTarget(e.target)) return
  if (!safeDuration.value || hoverSec.value == null) return
  const current = bookmarkMarkers.value.map(m => m.sec)
  const idx = hoveredBookmarkIndex.value
  let next: number[]
  if (idx >= 0) {
    next = current.filter((_, i) => i !== idx)
  } else {
    const sec = Math.max(0, Math.min(safeDuration.value, hoverSec.value))
    if (current.some(b => Math.abs(b - sec) < 0.05)) return
    next = [...current, sec].sort((a, b) => a - b)
  }
  e.preventDefault()
  emit('update:bookmarks', next)
}

function onKeydown(e: KeyboardEvent) {
  if (e.key === 'Escape') {
    e.preventDefault()
    emit('close')
  } else if (e.key === 'Enter' && !(e.target as HTMLElement | null)?.closest?.('button')) {
    e.preventDefault()
    save()
  } else {
    toggleBookmarkAtHover(e)
  }
}

onMounted(() => {
  window.addEventListener('keydown', onKeydown)
  ro = new ResizeObserver(() => draw())
  if (track.value) ro.observe(track.value)
  draw()
})
onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKeydown)
  ro?.disconnect()
  if (previewTimer != null) {
    window.clearTimeout(previewTimer)
    previewTimer = null
  }
  previewSeq++
})

watch(
  [() => props.duration, () => props.peaks, () => props.bookmarks],
  () => draw(),
  { deep: false }
)
</script>

<template>
  <Teleport to="body">
    <div class="modal-backdrop trim-backdrop" @click.self="emit('close')">
      <div class="modal trim-modal" role="dialog" aria-modal="true">
        <header class="modal-head">
          <h2 :title="title">Обрезка — {{ title }}</h2>
          <button class="icon-btn" aria-label="Закрыть" @click="emit('close')">
            <Icon :src="closeIcon" />
          </button>
        </header>
        <div class="modal-body trim-body">
          <p class="muted trim-note">
            Потяните маркеры на шкале или введите время. Исходный файл не изменяется —
            диапазон сохранится в треке и будет использован при экспорте обработанной версии.
            Наведите на шкалу и нажмите H, чтобы поставить или убрать закладку.
          </p>
          <div
            ref="track"
            class="trim-track"
            :class="{
              dragging: !!dragging,
              'handle-hover': !!hoverHandle && !dragging,
              'bookmark-hover': hoveredBookmarkIndex >= 0 && !dragging
            }"
            title="Наведите на точку и нажмите H, чтобы поставить или убрать закладку"
            role="slider"
            tabindex="0"
            aria-label="Диапазон обрезки"
            :aria-valuemin="0"
            :aria-valuemax="safeDuration"
            :aria-valuenow="start"
            @pointerdown="onPointerDown"
            @pointermove="onPointerMove"
            @pointerup="onPointerUp"
            @pointercancel="onPointerUp"
            @pointerleave="onPointerLeave"
          >
            <canvas ref="canvas"></canvas>
            <div class="trim-dim left" :style="{ width: `${startPct}%` }" />
            <div class="trim-dim right" :style="{ width: `${100 - endPct}%` }" />
            <div
              class="trim-selection"
              :style="{ left: `${startPct}%`, width: `${Math.max(0, endPct - startPct)}%` }"
            />
            <div
              v-if="bookmarkMarkers.length"
              class="trim-bookmarks"
              aria-hidden="true"
            >
              <span
                v-for="(marker, idx) in bookmarkMarkers"
                :key="`${idx}-${marker.sec}`"
                class="trim-bookmark"
                :class="{ active: idx === hoveredBookmarkIndex }"
                :style="{ left: `${marker.pct}%` }"
              />
            </div>
            <div
              v-if="hoverSec != null && !dragging"
              class="trim-hover-cursor"
              :style="{ left: `${hoverPct}%` }"
            >
              <span>{{ formatTime(hoverSec) }}</span>
            </div>
            <div
              class="trim-handle start"
              :class="{ active: dragging === 'start' || hoverHandle === 'start' }"
              :style="{ left: `${startPct}%` }"
            >
              <span>{{ formatTime(start) }}</span>
            </div>
            <div
              class="trim-handle end"
              :class="{ active: dragging === 'end' || hoverHandle === 'end' }"
              :style="{ left: `${endPct}%` }"
            >
              <span>{{ formatTime(end) }}</span>
            </div>
          </div>
          <div class="trim-scale">
            <span>00:00</span>
            <span
              v-if="bookmarkMarkers.length"
              class="trim-bookmarks-legend"
              :title="`Закладки: ${bookmarkMarkers.map(m => m.label).join(', ')}`"
            >
              <i class="trim-bookmark-swatch" />
              Закладок: {{ bookmarkMarkers.length }}
            </span>
            <span>{{ formatTime(safeDuration) }}</span>
          </div>
          <div class="trim-fields">
            <label class="trim-field">
              <span class="trim-field-label">Начало</span>
              <input
                class="trim-time-input"
                type="number"
                min="0"
                :max="Math.max(0, end - minGap)"
                step="0.1"
                :value="Number(start.toFixed(2))"
                @input="onInputStart"
              />
              <span class="trim-field-time">{{ formatTime(start) }}</span>
            </label>
            <label class="trim-field">
              <span class="trim-field-label">Конец</span>
              <input
                class="trim-time-input"
                type="number"
                :min="Math.min(safeDuration, start + minGap)"
                :max="safeDuration"
                step="0.1"
                :value="Number(end.toFixed(2))"
                @input="onInputEnd"
              />
              <span class="trim-field-time">{{ formatTime(end) }}</span>
            </label>
            <div class="trim-result">
              <span class="muted">Длительность фрагмента</span>
              <strong>{{ formatTime(selectedDuration) }}</strong>
            </div>
          </div>
        </div>
        <footer class="modal-foot trim-foot">
          <button
            class="btn ghost trim-reset"
            :disabled="!hadTrim && start <= 0.001 && end >= safeDuration - 0.001"
            @click="resetRange"
          >
            Сбросить диапазон
          </button>
          <span class="trim-foot-spacer" />
          <button class="btn ghost" :disabled="!hadTrim" @click="emit('clear')">
            Снять обрезку
          </button>
          <button class="btn ghost" @click="emit('close')">Отмена</button>
          <button class="btn primary" :disabled="!safeDuration || selectedDuration <= 0" @click="save">
            Сохранить
          </button>
        </footer>
      </div>
    </div>
    <div
      v-if="hover.visible && previewLoader"
      class="trim-hover-preview"
      :class="{ below: hover.below, loading: hover.loading }"
      :style="hoverStyle"
    >
      <div class="trim-hover-image">
        <img v-if="hover.url" :src="hover.url" alt="" draggable="false" />
        <span v-else class="trim-hover-placeholder">…</span>
      </div>
      <div class="trim-hover-time">{{ formatTime(hover.sec) }}</div>
    </div>
  </Teleport>
</template>

<style scoped>
.trim-backdrop {
  z-index: 1150;
}
.trim-modal {
  width: min(780px, 94vw);
}
.trim-modal .modal-head h2 {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.trim-body {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.trim-note {
  margin: 0;
  font-size: 12px;
  line-height: 1.45;
}
.trim-track {
  position: relative;
  height: 78px;
  border-radius: 10px;
  border: 1px solid var(--border);
  background: rgba(255, 255, 255, 0.04);
  overflow: visible;
  cursor: crosshair;
  touch-action: none;
  user-select: none;
}
.trim-track.dragging,
.trim-track.handle-hover {
  cursor: ew-resize;
}
.trim-track.bookmark-hover {
  cursor: pointer;
}
.trim-track canvas {
  width: 100%;
  height: 100%;
  display: block;
  border-radius: 9px;
  overflow: hidden;
}
.trim-dim {
  position: absolute;
  top: 0;
  bottom: 0;
  background: rgba(4, 8, 12, 0.62);
  pointer-events: none;
}
.trim-dim.left {
  left: 0;
  border-radius: 9px 0 0 9px;
}
.trim-dim.right {
  right: 0;
  border-radius: 0 9px 9px 0;
}
.trim-selection {
  position: absolute;
  top: 0;
  bottom: 0;
  background: rgba(111, 227, 161, 0.14);
  border-top: 1px solid rgba(111, 227, 161, 0.45);
  border-bottom: 1px solid rgba(111, 227, 161, 0.45);
  pointer-events: none;
  box-sizing: border-box;
}
.trim-bookmarks {
  position: absolute;
  inset: 0;
  pointer-events: none;
  z-index: 2;
}
.trim-bookmark {
  position: absolute;
  top: 0;
  bottom: 0;
  width: 2px;
  margin-left: -1px;
  background: rgba(255, 214, 138, 0.95);
  box-shadow: 0 0 0 1px rgba(0, 0, 0, 0.35);
}
.trim-bookmark::before {
  content: '';
  position: absolute;
  top: 0;
  left: 50%;
  width: 7px;
  height: 7px;
  margin-left: -3.5px;
  border-radius: 1px 1px 50% 50%;
  background: #ffd68a;
  box-shadow: 0 0 0 1px rgba(0, 0, 0, 0.35);
}
.trim-bookmark.active {
  background: rgba(255, 105, 105, 0.98);
  width: 3px;
  margin-left: -1.5px;
}
.trim-bookmark.active::before {
  background: #ff6969;
}
.trim-hover-cursor {
  position: absolute;
  top: 0;
  bottom: 0;
  width: 1px;
  background: rgba(255, 255, 255, 0.85);
  pointer-events: none;
  z-index: 3;
}
.trim-hover-cursor span {
  position: absolute;
  bottom: 4px;
  left: 4px;
  padding: 1px 5px;
  border-radius: 4px;
  background: rgba(5, 10, 8, 0.9);
  border: 1px solid var(--border-strong);
  color: var(--text);
  font-size: 10px;
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}
.trim-handle {
  position: absolute;
  top: -6px;
  bottom: -6px;
  width: 18px;
  margin-left: -9px;
  pointer-events: none;
  display: flex;
  align-items: flex-start;
  justify-content: center;
}
.trim-handle::before {
  content: '';
  position: absolute;
  top: 6px;
  bottom: 6px;
  left: 50%;
  width: 3px;
  margin-left: -1.5px;
  border-radius: 2px;
  background: var(--accent);
  box-shadow: 0 0 0 1px rgba(0, 0, 0, 0.35);
}
.trim-handle.active::before {
  background: #ffffff;
  box-shadow: 0 0 0 2px rgba(111, 227, 161, 0.55);
}
.trim-handle span {
  position: absolute;
  top: -22px;
  padding: 1px 6px;
  border-radius: 5px;
  background: #0b1410;
  border: 1px solid rgba(111, 227, 161, 0.45);
  color: var(--accent);
  font-size: 10px;
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
  opacity: 0;
  transition: opacity 0.12s;
}
.trim-handle.start span {
  left: 0;
}
.trim-handle.end span {
  right: 0;
}
.trim-handle.active span,
.trim-handle:hover span {
  opacity: 1;
}
.trim-scale {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 8px;
  margin-top: -8px;
  font-size: 11px;
  color: var(--muted);
  font-variant-numeric: tabular-nums;
}
.trim-bookmarks-legend {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  color: #ffd68a;
  white-space: nowrap;
}
.trim-bookmark-swatch {
  display: inline-block;
  width: 3px;
  height: 11px;
  border-radius: 1px;
  background: #ffd68a;
}
.trim-fields {
  display: flex;
  flex-wrap: wrap;
  gap: 12px;
  align-items: flex-end;
}
.trim-field {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 12px;
  color: var(--muted);
}
.trim-field-label {
  white-space: nowrap;
}
.trim-time-input {
  width: 92px;
  padding: 5px 7px;
  text-align: right;
  font-variant-numeric: tabular-nums;
}
.trim-field-time {
  min-width: 44px;
  color: var(--text);
  font-variant-numeric: tabular-nums;
}
.trim-result {
  margin-left: auto;
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 2px;
  font-size: 12px;
  font-variant-numeric: tabular-nums;
}
.trim-result strong {
  font-size: 14px;
  color: var(--accent);
}
.trim-foot {
  align-items: center;
}
.trim-foot-spacer {
  flex: 1;
}
.trim-hover-preview {
  position: fixed;
  z-index: 3000;
  width: 176px;
  border-radius: 8px;
  overflow: hidden;
  border: 1px solid var(--border-strong, rgba(255, 255, 255, 0.22));
  background: #05080e;
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.5);
  pointer-events: none;
}
.trim-hover-image {
  width: 176px;
  aspect-ratio: 16 / 9;
  display: flex;
  align-items: center;
  justify-content: center;
  background: #000;
}
.trim-hover-image img {
  width: 100%;
  height: 100%;
  object-fit: contain;
  display: block;
  transition: opacity 0.12s linear;
}
.trim-hover-preview.loading .trim-hover-image img {
  opacity: 0.55;
}
.trim-hover-placeholder {
  color: var(--muted);
  font-size: 12px;
}
.trim-hover-time {
  padding: 3px 6px;
  font-size: 11px;
  text-align: center;
  font-variant-numeric: tabular-nums;
  color: var(--text);
}
</style>
