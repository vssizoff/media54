<!--
  ConfirmDialog — модальное подтверждение опасного действия.
--> 
<script setup lang="ts">
/**
 * ConfirmDialog — модальное подтверждение опасного действия
 * (удаление коллекции/треков, перезапись файла и т.п.).
 */
const props = withDefaults(
  defineProps<{
    open: boolean
    title: string
    message: string
    confirmLabel?: string
    cancelLabel?: string
    danger?: boolean
  }>(),
  { confirmLabel: 'Подтвердить', cancelLabel: 'Отмена', danger: false }
)

const emit = defineEmits<{
  (e: 'confirm'): void
  (e: 'cancel'): void
}>()
</script>

<template>
  <Teleport to="body">
    <div v-if="props.open" class="modal-backdrop" @click.self="emit('cancel')">
      <div class="modal confirm-modal" role="alertdialog" aria-modal="true">
        <header class="modal-head">
          <h2>{{ props.title }}</h2>
        </header>
        <div class="modal-body">
          <p>{{ props.message }}</p>
        </div>
        <footer class="modal-foot">
          <button class="btn ghost" @click="emit('cancel')">{{ props.cancelLabel }}</button>
          <button class="btn" :class="props.danger ? 'danger' : 'primary'" @click="emit('confirm')">
            {{ props.confirmLabel }}
          </button>
        </footer>
      </div>
    </div>
  </Teleport>
</template>
