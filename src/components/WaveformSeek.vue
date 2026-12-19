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
  disabled?: boolean
}>()

const emit = defineEmits<{
  (e: 'seek', sec: number): void
}>()

const wrap = ref<HTMLDivElement | null>(null)
const canvas = ref<HTMLCanvasElement | null>(null)
let ro: ResizeObserver | null = null
let dragging = false
let pendingSeek: number | null = null
let lastEmit = 0
let raf: number | null = null

const safeDuration = computed(() => (props.duration > 0 ? props.duration : 0))
const ratio = computed(() => {
  if (!safeDuration.value) return 0
  return Math.max(0, Math.min(1, props.position / safeDuration.value))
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
      ctx.fillStyle = played ? 'rgba(124, 211, 255, 0.95)' : 'rgba(190, 205, 225, 0.28)'
      ctx.fillRect(x, mid - amp, Math.max(1, barW), amp * 2)
    }
  } else {
    ctx.fillStyle = 'rgba(190, 205, 225, 0.25)'
    ctx.fillRect(0, mid - 1, w, 2)
    ctx.fillStyle = 'rgba(124, 211, 255, 0.9)'
    ctx.fillRect(0, mid - 1, playedW, 2)
  }
  // playhead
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

function onPointerDown(e: PointerEvent) {
  if (props.disabled || !safeDuration.value) return
  e.preventDefault()
  dragging = true
  ;(e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId)
  emitSeek(timeFromEvent(e), true)
}
function onPointerMove(e: PointerEvent) {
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
  draw()
})
onBeforeUnmount(() => {
  ro?.disconnect()
  if (raf) cancelAnimationFrame(raf)
})
watch([() => props.position, () => props.peaks, () => props.duration], () => draw(), {
  deep: false
})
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
      :class="{ disabled: disabled || !duration }"
      role="slider"
      tabindex="0"
      :aria-valuemin="0"
      :aria-valuemax="duration"
      :aria-valuenow="position"
      @pointerdown="onPointerDown"
      @pointermove="onPointerMove"
      @pointerup="onPointerUp"
      @pointercancel="onPointerUp"
      @keydown="onKeydown"
      @pointerdown.stop
    >
      <canvas ref="canvas"></canvas>
    </div>
    <div class="seek-times">
      <span>{{ formatTime(position) }}</span>
      <span class="seek-peaks-hint" v-if="!peaks || !peaks.length">waveform…</span>
      <span>{{ formatTime(duration) }}</span>
    </div>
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
</style>
