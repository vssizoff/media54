<!--
  App.vue — выбирает корневое представление по label текущего окна Tauri:
  `preview` -> PreviewView, остальные — рабочие окна.
  (`main`, `workspace-*`) -> WorkspaceWindow с вкладками и Launcher-ом.
-->
<script setup lang="ts">
import { computed } from 'vue'
import { getCurrentWindow } from '@tauri-apps/api/window'
import WorkspaceWindow from './views/WorkspaceWindow.vue'
import PreviewView from './views/PreviewView.vue'
import ToastHost from './components/ToastHost.vue'

const label = getCurrentWindow().label
const kind = computed(() => {
  if (label === 'preview') return 'preview'
  return 'workspace'
})
</script>

<template>
  <PreviewView v-if="kind === 'preview'" />
  <WorkspaceWindow v-else :window-label="label" />
  <ToastHost />
</template>
