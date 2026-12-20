/**
 * Глобальные тост-уведомления (успешные операции и т.п.).
 * Один активный тост на окно; показывается через `<ToastHost />` в App.vue.
 */
import { ref } from 'vue'

export const toastMessage = ref('')
let toastTimer: number | null = null

export function showToast(message: string, durationMs = 3600): void {
  toastMessage.value = message
  if (toastTimer != null) window.clearTimeout(toastTimer)
  toastTimer = window.setTimeout(() => {
    toastMessage.value = ''
    toastTimer = null
  }, durationMs)
}

export function clearToast(): void {
  if (toastTimer != null) {
    window.clearTimeout(toastTimer)
    toastTimer = null
  }
  toastMessage.value = ''
}
