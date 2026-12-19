<!--
  PdfPageThumb — ленивая миниатюра страницы PDF (или PNG старой презентации),
  запрашивает рендер у backend-а (`ensure_pdf_page`) и показывает через asset URL.
--> 
<script setup lang="ts">
import { ref, watch } from 'vue'
import { api, assetUrl } from '../api'

const props = defineProps<{
  collectionId: string
  itemId: string
  page: number
  width?: number
}>()

const src = ref('')
const error = ref(false)

async function load() {
  error.value = false
  try {
    const path = await api.ensurePdfPage(
      props.collectionId,
      props.itemId,
      props.page,
      props.width ?? 240
    )
    src.value = assetUrl(path)
  } catch (e) {
    error.value = true
    src.value = ''
  }
}

watch(
  () => [props.collectionId, props.itemId, props.page, props.width],
  () => {
    src.value = ''
    void load()
  },
  { immediate: true }
)
</script>

<template>
  <div class="pdf-thumb">
    <img v-if="src && !error" :src="src" :alt="`Страница ${page}`" />
    <span v-else class="pdf-thumb-placeholder">{{ error ? '—' : '…' }}</span>
  </div>
</template>

<style scoped>
.pdf-thumb {
  width: 100%;
  aspect-ratio: 4 / 3;
  background: rgba(255, 255, 255, 0.05);
  display: flex;
  align-items: center;
  justify-content: center;
  overflow: hidden;
  border-radius: 4px;
}
.pdf-thumb img {
  max-width: 100%;
  max-height: 100%;
  object-fit: contain;
}
.pdf-thumb-placeholder {
  font-size: 11px;
  color: var(--muted);
}
</style>
