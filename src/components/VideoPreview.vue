<!-- Poster preview for a video track. Playback is owned by backend mpv. -->
<script setup lang="ts">
import { computed } from 'vue'
import { api, assetUrl } from '../api'
import { appState, emptyPlayer, emptyStage, ensureCollectionState } from '../state'
import playIcon from '../assets/play.svg'
import pauseIcon from '../assets/pause.svg'

const props = withDefaults(
  defineProps<{
    collectionId: string
    itemId: string
    poster?: string | null
    mirrorBlocked?: boolean
  }>(),
  { mirrorBlocked: false }
)

ensureCollectionState(props.collectionId)
const stage = computed(() => appState.stages[props.collectionId] ?? emptyStage(props.collectionId))
const player = computed(() => appState.players[props.collectionId] ?? emptyPlayer(props.collectionId))
const active = computed(() => stage.value.active && stage.value.itemId === props.itemId)
const playerActive = computed(() => player.value.active && player.value.itemId === props.itemId)
const playing = computed(() => active.value && playerActive.value && player.value.playing)
const blocked = computed(() => props.mirrorBlocked && active.value && stage.value.blocked)
const posterUrl = computed(() => assetUrl(props.poster || ''))

async function togglePlayback() {
  if (!active.value || blocked.value) return
  try {
    if (!playerActive.value) {
      await api.stageShowItem(props.collectionId, props.itemId, { autoplay: true, reveal: true })
    } else if (player.value.playing && !stage.value.blocked) {
      await api.stagePause(props.collectionId)
    } else {
      await api.stageResumeReveal(props.collectionId)
    }
  } catch (error) {
    console.warn('[video-preview] playback toggle failed', error)
  }
}
</script>

<template>
  <div class="video-preview" title="Превью видео">
    <img v-if="posterUrl" class="video-poster" :src="posterUrl" alt="" draggable="false" />
    <div v-else class="video-placeholder">Видео</div>
    <div v-if="blocked" class="blocked-overlay">Заглушено</div>
    <button
      v-else-if="active"
      class="preview-play-btn"
      type="button"
      :aria-label="playing && !stage.blocked ? 'Пауза' : 'Воспроизвести'"
      @click="togglePlayback"
    >
      <img :src="playing ? pauseIcon : playIcon" alt="" />
    </button>
  </div>
</template>

<style scoped>
.video-preview {
  position: relative;
  width: 100%;
  height: 100%;
  min-height: 0;
  overflow: hidden;
  display: flex;
  align-items: center;
  justify-content: center;
  background: #000;
}
.video-poster {
  width: 100%;
  height: 100%;
  object-fit: contain;
  display: block;
}
.video-placeholder {
  color: var(--muted);
  font-size: 12px;
}
.blocked-overlay {
  position: absolute;
  inset: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  background: #000;
  color: var(--muted);
  font-size: 12px;
  text-transform: uppercase;
}
.preview-play-btn {
  position: absolute;
  right: 6px;
  bottom: 6px;
  width: 30px;
  height: 30px;
  padding: 0;
  border-radius: 50%;
  border: 1px solid rgba(255, 255, 255, 0.28);
  background: rgba(5, 8, 14, 0.72);
  cursor: pointer;
}
.preview-play-btn:hover {
  border-color: var(--accent);
  background: rgba(30, 42, 61, 0.95);
}
.preview-play-btn img {
  width: 14px;
  height: 14px;
}
</style>
