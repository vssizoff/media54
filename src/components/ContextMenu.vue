<!--
  ContextMenu — контекстное меню с произвольными пунктами, Teleport в body,
  автоматическим поджатием к границам окна и закрытием по клику/Escape.
--> 
<script setup lang="ts">
/**
 * ContextMenu — собственное контекстное меню без сторонних UI-библиотек.
 *
 * Рендерится через <Teleport to="body">, чтобы не обрезаться контейнерами
 * со scroll/overflow. Закрывается по клику мимо, Escape, прокрутке и resize.
 */
import { nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import Icon from './Icon.vue'

export interface ContextMenuItem {
  label: string
  icon?: string
  action?: () => void
  danger?: boolean
  disabled?: boolean
  separator?: boolean
}

const props = defineProps<{
  x: number
  y: number
  items: ContextMenuItem[]
}>()

const emit = defineEmits<{ (e: 'close'): void }>()

const menuEl = ref<HTMLDivElement | null>(null)
const left = ref(props.x)
const right = ref(props.y)

/** Позиционирование с учётом границ окна (меню не должно вылезать за экран). */
async function place() {
  left.value = props.x
  right.value = props.y
  await nextTick()
  const el = menuEl.value
  if (!el) return
  const rect = el.getBoundingClientRect()
  if (left.value + rect.width > window.innerWidth - 6) {
    left.value = Math.max(6, window.innerWidth - rect.width - 6)
  }
  if (right.value + rect.height > window.innerHeight - 6) {
    right.value = Math.max(6, window.innerHeight - rect.height - 6)
  }
}

function choose(item: ContextMenuItem) {
  if (item.disabled || item.separator) return
  item.action?.()
  emit('close')
}

function onPointerDown(e: PointerEvent) {
  if (menuEl.value && !menuEl.value.contains(e.target as Node)) emit('close')
}
function onKeydown(e: KeyboardEvent) {
  if (e.key === 'Escape') emit('close')
}

watch(() => [props.x, props.y, props.items], place, { immediate: true })

onMounted(() => {
  window.addEventListener('pointerdown', onPointerDown, true)
  window.addEventListener('keydown', onKeydown, true)
  window.addEventListener('resize', () => emit('close'))
  window.addEventListener('blur', () => emit('close'))
})
onBeforeUnmount(() => {
  window.removeEventListener('pointerdown', onPointerDown, true)
  window.removeEventListener('keydown', onKeydown, true)
})
</script>

<template>
  <Teleport to="body">
    <div
      ref="menuEl"
      class="context-menu"
      :style="{ left: left + 'px', top: right + 'px' }"
      role="menu"
      @contextmenu.prevent
      @pointerdown.stop
    >
      <template v-for="(item, idx) in items" :key="idx">
        <div v-if="item.separator" class="separator"></div>
        <button
          v-else
          :class="{ danger: item.danger }"
          :disabled="item.disabled"
          role="menuitem"
          @click="choose(item)"
        >
          <Icon v-if="item.icon" :src="item.icon" class="context-menu-icon" />
          <span class="context-menu-label">{{ item.label }}</span>
        </button>
      </template>
    </div>
  </Teleport>
</template>
