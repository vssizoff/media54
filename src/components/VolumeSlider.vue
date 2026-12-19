<!--
  VolumeSlider — ползунок громкости 0..200% с отображением процентов и дБ.
  Используется для громкости трека и мастер-громкости коллекции.
--> 
<script setup lang="ts">
import { computed } from 'vue'

const props = defineProps<{
  modelValue: number
  label?: string
  max?: number
}>()

const emit = defineEmits<{
  (e: 'update:modelValue', value: number): void
}>()

const max = computed(() => props.max ?? 2)
const percent = computed(() => Math.round((props.modelValue ?? 1) * 100))
const db = computed(() => {
  const v = props.modelValue ?? 1
  if (v <= 0.0001) return '-∞ дБ'
  const d = 20 * Math.log10(v)
  return `${d >= 0 ? '+' : ''}${d.toFixed(1)} дБ`
})

function onInput(event: Event) {
  const target = event.target as HTMLInputElement
  emit('update:modelValue', Number(target.value))
}
</script>

<template>
  <label class="volume-slider" :title="`Громкость: ${percent}% (${db})`">
    <span v-if="label" class="volume-label">{{ label }}</span>
    <input
      type="range"
      min="0"
      :max="max"
      step="0.01"
      :value="modelValue ?? 1"
      @input="onInput"
      @pointerdown.stop
      @click.stop
    />
    <span class="volume-value" :class="{ boost: (modelValue ?? 1) > 1 }">{{ percent }}%</span>
  </label>
</template>

<style scoped>
.volume-slider {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}
.volume-label {
  color: var(--muted);
  font-size: 12px;
  white-space: nowrap;
}
input[type='range'] {
  accent-color: var(--accent);
  width: 110px;
  height: 18px;
  cursor: pointer;
}
.volume-value {
  font-variant-numeric: tabular-nums;
  font-size: 12px;
  color: var(--muted);
  width: 42px;
  text-align: right;
}
.volume-value.boost {
  color: var(--warn);
  font-weight: 600;
}
</style>
