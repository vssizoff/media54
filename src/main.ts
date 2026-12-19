/**
 * Точка входа Vue-фронтенда.
 * Сначала подписываемся на события backend-а и загружаем начальное состояние
 * сцены/плеера/мониторов, затем монтируем приложение.
 */
import { createApp } from 'vue'
import App from './App.vue'
import './styles.css'
import { initAppEvents } from './state'

initAppEvents().finally(() => {
  createApp(App).mount('#app')
})
