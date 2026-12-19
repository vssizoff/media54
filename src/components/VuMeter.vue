<!--
  VuMeter — визуализатор уровня (fallback по waveform, т.к. af-metadata в mpv
  недоступен): 14 полос, анимация через requestAnimationFrame.
--> 
<script setup lang="ts">
/**
 * VuMeter — визуализатор уровня громкости в правой панели.
 *
 * В текущей сборке mpv свойство `af-metadata` недоступно, поэтому (в
 * соответствии с fallback-планом) уровень строится по огибающей waveform
 * (peaks) в текущей позиции трека. Анимация — через requestAnimationFrame
 * с плавным спадом, без таймеров и без второго аудиотракта в WebView.
 */
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'

const props = defineProps<{
  peaks: number[]
  position: number
  duration: number
  playing: boolean
  active: boolean
  volume: number
}>()

const BAR_COUNT = 14
const bars = ref<number[]>(Array.from({ length: BAR_COUNT }, () => 0))
let raf: number | null = null
let smoothed = 0

/** Целевой уровень 0..1 по waveform в текущей позиции и итоговой громкости. */
function targetLevel(): number {
  if (!props.active || !props.playing) return 0
  const peaks = props.peaks
  if (!peaks || !peaks.length || props.duration <= 0) return 0
  const ratio = Math.min(0.999, Math.max(0, props.position / props.duration))
  const idx = Math.floor(ratio * peaks.length)
  let max = 0
  const span = Math.max(2, Math.floor(peaks.length / 120))
  for (let i = Math.max(0, idx - span); i <= Math.min(peaks.length - 1, idx + span); i++) {
    max = Math.max(max, peaks[i] || 0)
  }
  const gain = Math.min(2, Math.max(0, props.volume)) / 2
  return Math.min(1, Math.sqrt(max) * (0.35 + 0.65 * gain))
}

function tick() {
  const target = targetLevel()
  // быстрая атака, плавный спад — как у настоящего VU-метра
  smoothed = target > smoothed ? smoothed + (target - smoothed) * 0.35 : smoothed * 0.88
  const peaks = props.peaks
  const n = peaks?.length || 0
  const next: number[] = []
  for (let i = 0; i < BAR_COUNT; i++) {
    // Небольшой детерминированный разброс по полосам, чтобы метр «дышал»
    const wave = 0.55 + 0.45 * Math.sin((i + 1) * 1.7 + performance.now() / 240)
    next.push(Math.max(0, Math.min(1, smoothed * wave * (n ? 1 : 0.6))))
  }
  bars.value = next
  raf = requestAnimationFrame(tick)
}

onMounted(() => {
  raf = requestAnimationFrame(tick)
})
onBeforeUnmount(() => {
  if (raf != null) cancelAnimationFrame(raf)
})

watch(
  () => props.playing,
  p => {
    if (!p) smoothed = 0
  }
)

const peakLabel = computed(() => {
  const pct = Math.round(Math.max(...bars.value) * 100)
  return `${pct}%`
})
</script>

<template>
  <div class="vu-meter" :class="{ idle: !props.playing || !props.active }" :title="`Уровень (по waveform): ${peakLabel}`">
    <div class="vu-bars">
      <span
        v-for="(b, i) in bars"
        :key="i"
        class="vu-bar"
        :class="{ hot: b > 0.82 }"
        :style="{ height: Math.max(4, b * 100) + '%' }"
      ></span>
    </div>
    <span class="vu-label">{{ props.active && props.playing ? 'VU' : '—' }}</span>
  </div>
</template>

<style scoped>
.vu-meter {
  display: flex;
  align-items: center;
  gap: 8px;
}
.vu-bars {
  display: flex;
  align-items: flex-end;
  gap: 2px;
  height: 34px;
  width: 118px;
  padding: 3px 4px;
  border-radius: 6px;
  background: rgba(0, 0, 0, 0.28);
  border: 1px solid var(--border);
}
.vu-bar {
  flex: 1;
  min-width: 2px;
  border-radius: 2px 2px 0 0;
  background: linear-gradient(to top, #4fd1a5, #7cd3ff);
  transition: height 0.07s linear;
  opacity: 0.9;
}
.vu-bar.hot {
  background: linear-gradient(to top, #ffb347, #ff6b6b);
}
.vu-meter.idle .vu-bar {
  opacity: 0.35;
}
.vu-label {
  font-size: 10px;
  color: var(--muted);
  letter-spacing: 0.08em;
  width: 18px;
}
</style>
