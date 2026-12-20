<!--
  ToastHost — глобальный контейнер тост-уведомлений.
  Рендерится один раз в App.vue, поверх всех экранов.
-->
<script setup lang="ts">
import { toastMessage } from '../toast'
</script>

<template>
  <Transition name="toast">
    <div v-if="toastMessage" class="toast" role="status" aria-live="polite">
      {{ toastMessage }}
    </div>
  </Transition>
</template>

<style scoped>
.toast {
  position: fixed;
  right: 18px;
  bottom: 18px;
  z-index: 2500;
  max-width: 420px;
  padding: 10px 14px;
  border-radius: 10px;
  background: #17251d;
  border: 1px solid var(--border-strong);
  box-shadow: var(--shadow);
  color: var(--text);
  font-size: 13px;
}
.toast-enter-active,
.toast-leave-active {
  transition: opacity 0.18s, transform 0.18s;
}
.toast-enter-from,
.toast-leave-to {
  opacity: 0;
  transform: translateY(8px);
}
</style>
