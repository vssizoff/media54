<!--
  ImportDialog — модальный выбор режима импорта файлов:
  «Скопировать в коллекцию» или «Оставить по исходному пути».
  Для PDF режим reference принудительно запрещён (PDF всегда копируется).
--> 
<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import Icon from './Icon.vue'
import closeIcon from '../assets/close.svg'

const props = defineProps<{
  paths: string[]
  loading?: boolean
}>()

const emit = defineEmits<{
  (e: 'confirm', mode: 'copy' | 'reference'): void
  (e: 'cancel'): void
}>()

const mode = ref<'copy' | 'reference'>('copy')

function basename(p: string): string {
  return p.split(/[\\/]/).pop() || p
}
function ext(p: string): string {
  const b = basename(p)
  const i = b.lastIndexOf('.')
  return i >= 0 ? b.slice(i + 1).toLowerCase() : ''
}
function isPdf(p: string): boolean {
  return ext(p) === 'pdf'
}
const hasPdf = computed(() => props.paths.some(isPdf))

watch(
  () => props.paths,
  () => {
    mode.value = 'copy'
  }
)
</script>

<template>
  <div class="modal-backdrop" @click.self="emit('cancel')">
    <div class="modal import-modal" role="dialog" aria-modal="true">
      <header class="modal-head">
        <h2>Импорт файлов</h2>
        <button class="icon-btn" aria-label="Закрыть" :disabled="loading" @click="emit('cancel')">
          <Icon :src="closeIcon" />
        </button>
      </header>
      <div class="modal-body">
        <p class="muted">Выбрано файлов: {{ paths.length }}</p>
        <ul class="import-file-list">
          <li v-for="p in paths.slice(0, 8)" :key="p">
            <span class="file-type">{{ ext(p) || 'file' }}</span>
            <span class="file-name" :title="p">{{ basename(p) }}</span>
            <span v-if="isPdf(p)" class="badge">PDF — всегда копируется</span>
          </li>
          <li v-if="paths.length > 8" class="muted">…и ещё {{ paths.length - 8 }}</li>
        </ul>

        <div class="import-mode">
          <label class="radio-card" :class="{ active: mode === 'copy', disabled: loading }">
            <input type="radio" value="copy" v-model="mode" :disabled="loading" />
            <div>
              <strong>Скопировать в коллекцию</strong>
              <p>Файлы будут лежать внутри папки коллекции. Надёжно переносится вместе с коллекцией и архивом.</p>
            </div>
          </label>
          <label class="radio-card" :class="{ active: mode === 'reference', disabled: loading || hasPdf }">
            <input
              type="radio"
              value="reference"
              v-model="mode"
              :disabled="loading || hasPdf"
            />
            <div>
              <strong>Оставить файлы на месте</strong>
              <p>
                В JSON сохранится путь к исходному файлу. Быстро и без копирования, но файл нельзя
                перемещать или удалять.
                <template v-if="hasPdf"> Для PDF этот режим недоступен.</template>
              </p>
            </div>
          </label>
        </div>
      </div>
      <footer class="modal-foot">
        <button class="btn ghost" :disabled="loading" @click="emit('cancel')">Отмена</button>
        <button class="btn primary" :disabled="loading" @click="emit('confirm', mode)">
          {{ loading ? 'Импорт…' : 'Импортировать' }}
        </button>
      </footer>
    </div>
  </div>
</template>

<style scoped>
.import-modal {
  width: min(620px, 92vw);
}
.import-file-list {
  list-style: none;
  margin: 10px 0 16px;
  padding: 0;
  display: flex;
  flex-direction: column;
  gap: 4px;
  max-height: 180px;
  overflow: auto;
}
.import-file-list li {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 13px;
  min-width: 0;
}
.file-type {
  width: 46px;
  text-align: center;
  padding: 2px 4px;
  border-radius: 5px;
  background: rgba(255, 255, 255, 0.07);
  color: var(--muted);
  font-size: 11px;
  text-transform: uppercase;
  flex: none;
}
.file-name {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  flex: 1;
  min-width: 0;
}
.badge {
  font-size: 11px;
  color: var(--warn);
  border: 1px solid rgba(255, 190, 90, 0.4);
  padding: 1px 6px;
  border-radius: 999px;
  white-space: nowrap;
}
.import-mode {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.radio-card {
  display: flex;
  gap: 10px;
  padding: 12px;
  border: 1px solid var(--border);
  border-radius: 10px;
  cursor: pointer;
  background: rgba(255, 255, 255, 0.02);
  transition: border-color 0.15s, background 0.15s;
}
.radio-card.active {
  border-color: var(--accent);
  background: rgba(111, 227, 161, 0.08);
}
.radio-card.disabled {
  opacity: 0.5;
  cursor: not-allowed;
}
.radio-card input {
  margin-top: 3px;
  accent-color: var(--accent);
}
.radio-card strong {
  font-size: 14px;
}
.radio-card p {
  margin: 4px 0 0;
  font-size: 12px;
  color: var(--muted);
  line-height: 1.4;
}
</style>
