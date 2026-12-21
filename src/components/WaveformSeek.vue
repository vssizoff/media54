<!--
  WaveformSeek — canvas-слайдер перемотки с пиками waveform.
  Клик/перетаскивание/клавиши (стрелки, Home/End) эмитят `seek` в секундах;
  при отсутствии пиков рисуется простой прогресс-бар. Throttle ~60 мс.
--> 
<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'

const props = defineProps<{
  duration: number
  position: number
  peaks?: number[]
  bookmarks?: number[]
  /** Сохранённый диапазон обрезки (только отображение на шкале). */
  trimStart?: number
  trimEnd?: number
  disabled?: boolean
  /** Загрузчик кадра предпросмотра (для видео); при наведении показывает кадр на времени. */
  previewLoader?: ((sec: number) => Promise<string | null>) | null
}>()

const emit = defineEmits<{
  (e: 'seek', sec: number): void
  (e: 'update:bookmarks', bookmarks: number[]): void
}>()

const wrap = ref<HTMLDivElement | null>(null)
const canvas = ref<HTMLCanvasElement | null>(null)
const hoverX = ref<number | null>(null)
const hoverSec = ref<number | null>(null)
const hoverWidth = ref(0)
const BOOKMARK_HIT_PX = 7
let ro: ResizeObserver | null = null
let dragging = false
let pendingSeek: number | null = null
let lastEmit = 0
let raf: number | null = null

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

const safeDuration = computed(() => (props.duration > 0 ? props.duration : 0))
const ratio = computed(() => {
  if (!safeDuration.value) return 0
  return Math.max(0, Math.min(1, props.position / safeDuration.value))
})
const trimRange = computed(() => {
  const s = props.trimStart
  const e = props.trimEnd
  if (
    s == null ||
    e == null ||
    !Number.isFinite(s) ||
    !Number.isFinite(e) ||
    e <= s + 0.001
  ) {
    return null
  }
  const duration = safeDuration.value || e
  const start = Math.max(0, Math.min(duration, s))
  const end = Math.max(start, Math.min(duration, e))
  if (end <= start + 0.001) return null
  return { start, end }
})
const bookmarkList = computed(() =>
  (props.bookmarks ?? []).filter(
    b =>
      Number.isFinite(b) &&
      b >= 0 &&
      (!safeDuration.value || b <= safeDuration.value + 0.001)
  )
)
const hoveredBookmark = computed(() => {
  if (hoverX.value == null || !hoverWidth.value || !safeDuration.value) return -1
  let best = -1
  let bestDist = BOOKMARK_HIT_PX
  for (let i = 0; i < bookmarkList.value.length; i++) {
    const bx = (bookmarkList.value[i] / safeDuration.value) * hoverWidth.value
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
  const h = Math.floor(sec / 3600)
  const m = Math.floor((sec % 3600) / 60)
  const s = Math.floor(sec % 60)
  if (h > 0) return `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
}

function draw() {
  const c = canvas.value
  const host = wrap.value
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
  const r = ratio.value
  const peaks = props.peaks && props.peaks.length ? props.peaks : null
  const mid = h / 2
  const playedW = Math.round(w * r)

  if (peaks) {
    const n = peaks.length
    const barW = Math.max(1, Math.floor(w / n))
    const step = w / n
    for (let i = 0; i < n; i++) {
      const x = i * step
      const amp = Math.max(0.015, Math.min(1, peaks[i])) * (h / 2 - 3)
      const played = x < playedW
      ctx.fillStyle = played ? 'rgba(111, 227, 161, 0.95)' : 'rgba(190, 205, 225, 0.28)'
      ctx.fillRect(x, mid - amp, Math.max(1, barW), amp * 2)
    }
  } else {
    ctx.fillStyle = 'rgba(190, 205, 225, 0.25)'
    ctx.fillRect(0, mid - 1, w, 2)
    ctx.fillStyle = 'rgba(111, 227, 161, 0.9)'
    ctx.fillRect(0, mid - 1, playedW, 2)
  }
  // Выбранный диапазон обрезки: выделяем фрагмент и затемняем всё вне него.
  const trim = trimRange.value
  if (trim && safeDuration.value > 0) {
    const x1 = Math.max(0, Math.min(w, (trim.start / safeDuration.value) * w))
    const x2 = Math.max(0, Math.min(w, (trim.end / safeDuration.value) * w))
    ctx.fillStyle = 'rgba(111, 227, 161, 0.16)'
    ctx.fillRect(x1, 0, Math.max(0, x2 - x1), h)
    ctx.fillStyle = 'rgba(2, 6, 10, 0.68)'
    if (x1 > 0) ctx.fillRect(0, 0, x1, h)
    if (x2 < w) ctx.fillRect(x2, 0, w - x2, h)
    // Границы фрагмента и небольшие «ручки» сверху/снизу.
    ctx.fillStyle = 'rgba(111, 227, 161, 0.98)'
    ctx.fillRect(Math.max(0, Math.min(w - 2, x1 - 1)), 0, 2, h)
    ctx.fillRect(Math.max(0, Math.min(w - 2, x2 - 1)), 0, 2, h)
    ctx.fillStyle = 'rgba(111, 227, 161, 0.98)'
    ctx.fillRect(Math.max(0, Math.min(w - 7, x1 - 3)), 0, 7, 3)
    ctx.fillRect(Math.max(0, Math.min(w - 7, x2 - 4)), 0, 7, 3)
    ctx.fillRect(Math.max(0, Math.min(w - 7, x1 - 3)), h - 3, 7, 3)
    ctx.fillRect(Math.max(0, Math.min(w - 7, x2 - 4)), h - 3, 7, 3)
  }
  // bookmarks: вертикальные полосы на слайдере
  if (safeDuration.value > 0) {
    const activeIdx = hoveredBookmark.value
    for (let i = 0; i < bookmarkList.value.length; i++) {
      const bx = Math.max(
        0,
        Math.min(w - 2, (bookmarkList.value[i] / safeDuration.value) * w)
      )
      const active = i === activeIdx
      ctx.fillStyle = active ? 'rgba(255, 105, 105, 0.98)' : 'rgba(255, 214, 138, 0.95)'
      const lineW = active ? 4 : 2
      ctx.fillRect(Math.max(0, Math.min(w - lineW, bx - lineW / 2)), 1, lineW, h - 2)
    }
  }
  ctx.fillStyle = '#ffffff'
  ctx.fillRect(Math.max(0, Math.min(w - 2, playedW)), 0, 2, h)
}

function timeFromEvent(e: PointerEvent): number {
  const host = wrap.value
  if (!host || !safeDuration.value) return 0
  const rect = host.getBoundingClientRect()
  const x = Math.max(0, Math.min(rect.width, e.clientX - rect.left))
  return (x / rect.width) * safeDuration.value
}

function emitSeek(sec: number, force = false) {
  const now = performance.now()
  if (!force && now - lastEmit < 60) {
    pendingSeek = sec
    if (!raf) {
      raf = requestAnimationFrame(() => {
        raf = null
        if (pendingSeek != null) {
          lastEmit = performance.now()
          emit('seek', pendingSeek)
          pendingSeek = null
        }
      })
    }
    return
  }
  lastEmit = now
  emit('seek', sec)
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

function updateHover(e: PointerEvent) {
  if (props.disabled || !safeDuration.value) {
    if (hover.value.visible) resetHoverPreview()
    clearHoverPointer()
    return
  }
  const host = wrap.value
  if (!host) return
  const rect = host.getBoundingClientRect()
  if (rect.width <= 0) return
  const x = Math.max(0, Math.min(rect.width, e.clientX - rect.left))
  const sec = (x / rect.width) * safeDuration.value
  hoverWidth.value = rect.width
  hoverX.value = x
  hoverSec.value = sec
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
  if (props.disabled || !safeDuration.value) return
  e.preventDefault()
  dragging = true
  updateHover(e)
  ;(e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId)
  emitSeek(timeFromEvent(e), true)
}
function onPointerMove(e: PointerEvent) {
  if (!props.disabled) updateHover(e)
  if (!dragging || props.disabled) return
  emitSeek(timeFromEvent(e))
}
function onPointerUp(e: PointerEvent) {
  if (!dragging) return
  dragging = false
  ;(e.currentTarget as HTMLElement).releasePointerCapture?.(e.pointerId)
  if (pendingSeek != null) {
    emitSeek(pendingSeek, true)
    pendingSeek = null
  }
}
function onPointerLeave() {
  if (!dragging) {
    resetHoverPreview()
    clearHoverPointer()
  }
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

function onGlobalKeydown(e: KeyboardEvent) {
  if (e.repeat || e.ctrlKey || e.metaKey || e.altKey) return
  const isH = e.code === 'KeyH' || e.key.toLowerCase() === 'h'
  if (!isH) return
  if (isTypingTarget(e.target)) return
  if (props.disabled || !safeDuration.value || hoverSec.value == null) return
  const current = [...bookmarkList.value]
  const idx = hoveredBookmark.value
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
  if (props.disabled || !safeDuration.value) return
  const step = e.shiftKey ? 10 : 5
  if (e.key === 'ArrowRight') {
    emit('seek', Math.min(safeDuration.value, props.position + step))
    e.preventDefault()
  } else if (e.key === 'ArrowLeft') {
    emit('seek', Math.max(0, props.position - step))
    e.preventDefault()
  } else if (e.key === 'Home') {
    emit('seek', 0)
    e.preventDefault()
  } else if (e.key === 'End') {
    emit('seek', safeDuration.value)
    e.preventDefault()
  }
}

onMounted(() => {
  ro = new ResizeObserver(() => draw())
  if (wrap.value) ro.observe(wrap.value)
  window.addEventListener('keydown', onGlobalKeydown)
  draw()
})
onBeforeUnmount(() => {
  window.removeEventListener('keydown', onGlobalKeydown)
  ro?.disconnect()
  if (raf) cancelAnimationFrame(raf)
  resetHoverPreview()
})
watch(
  [
    () => props.position,
    () => props.peaks,
    () => props.duration,
    () => props.bookmarks,
    () => props.trimStart,
    () => props.trimEnd
  ],
  () => draw(),
  { deep: false }
)
watch(hoveredBookmark, () => draw())
watch(
  () => props.peaks,
  () => draw(),
  { deep: true }
)
</script>

<template>
  <div class="seek-block">
    <div
      ref="wrap"
      class="waveform-seek"
      :class="{ disabled: disabled || !duration, 'bookmark-hover': hoveredBookmark >= 0 }"
      title="Наведите на точку и нажмите H, чтобы поставить или убрать закладку"
      role="slider"
      tabindex="0"
      :aria-valuemin="0"
      :aria-valuemax="duration"
      :aria-valuenow="position"
      @pointerdown="onPointerDown"
      @pointermove="onPointerMove"
      @pointerup="onPointerUp"
      @pointercancel="onPointerUp"
      @pointerleave="onPointerLeave"
      @keydown="onKeydown"
    >
      <canvas ref="canvas"></canvas>
    </div>
    <div class="seek-times">
      <span>{{ formatTime(position) }}</span>
      <span v-if="trimRange" class="seek-trim-hint">
        фрагмент {{ formatTime(trimRange.start) }} — {{ formatTime(trimRange.end) }}
      </span>
      <span v-else-if="!peaks || !peaks.length" class="seek-peaks-hint">waveform…</span>
      <span>{{ formatTime(duration) }}</span>
    </div>
    <Teleport to="body">
      <div
        v-if="hover.visible && previewLoader"
        class="seek-hover-preview"
        :class="{ below: hover.below, loading: hover.loading }"
        :style="hoverStyle"
      >
        <div class="seek-hover-image">
          <img v-if="hover.url" :src="hover.url" alt="" draggable="false" />
          <span v-else class="seek-hover-placeholder">…</span>
        </div>
        <div class="seek-hover-time">{{ formatTime(hover.sec) }}</div>
      </div>
    </Teleport>
  </div>
</template>

<style scoped>
.seek-block {
  display: flex;
  flex-direction: column;
  gap: 3px;
  flex: 1;
  min-width: 0;
}
.waveform-seek {
  height: 40px;
  width: 100%;
  border-radius: 8px;
  background: rgba(255, 255, 255, 0.04);
  border: 1px solid var(--border);
  overflow: hidden;
  cursor: pointer;
  touch-action: none;
}
.waveform-seek:focus-visible {
  outline: 2px solid var(--accent);
  outline-offset: 2px;
}
.waveform-seek.disabled {
  opacity: 0.45;
  cursor: default;
}
.waveform-seek.bookmark-hover {
  cursor: pointer;
}
canvas {
  width: 100%;
  height: 100%;
  display: block;
}
.seek-times {
  display: flex;
  justify-content: space-between;
  font-size: 11px;
  color: var(--muted);
  font-variant-numeric: tabular-nums;
}
.seek-peaks-hint {
  opacity: 0.6;
}
.seek-trim-hint {
  color: var(--accent);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.seek-hover-preview {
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
.seek-hover-image {
  width: 176px;
  aspect-ratio: 16 / 9;
  display: flex;
  align-items: center;
  justify-content: center;
  background: #000;
}
.seek-hover-image img {
  width: 100%;
  height: 100%;
  object-fit: contain;
  display: block;
  transition: opacity 0.12s linear;
}
.seek-hover-preview.loading .seek-hover-image img {
  opacity: 0.55;
}
.seek-hover-placeholder {
  color: var(--muted);
  font-size: 12px;
}
.seek-hover-time {
  padding: 3px 6px;
  font-size: 11px;
  text-align: center;
  font-variant-numeric: tabular-nums;
  color: var(--text);
}
</style>
