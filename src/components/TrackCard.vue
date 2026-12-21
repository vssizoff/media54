<!--
  TrackCard — карточка одного трека коллекции: заголовок с drag-handle,
  чекбоксом выделения, превью, названием и действиями; раскрываемая часть
  с waveform-seek/громкостью/fade для аудио и видео, превью изображения,
  навигацией по страницам PDF и сеткой страниц.
--> 
<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { Track } from '../types'
import { api, assetForItem, assetUrl } from '../api'
import {
  appState,
  emptyStage,
  ensureCollectionState,
  loadWaveform,
  playerForItem,
  waveformCache,
  waveformKey
} from '../state'
import Icon from './Icon.vue'
import WaveformSeek from './WaveformSeek.vue'
import VolumeSlider from './VolumeSlider.vue'
import PdfPageThumb from './PdfPageThumb.vue'

import audioIcon from '../assets/audio.svg'
import videoIcon from '../assets/video.svg'
import imageIcon from '../assets/image.svg'
import presentationIcon from '../assets/presentation.svg'
import otherIcon from '../assets/other.svg'
import textIcon from '../assets/label.svg'
import dragIcon from '../assets/drag.svg'
import playIcon from '../assets/play.svg'
import pauseIcon from '../assets/pause.svg'
import showIcon from '../assets/show.svg'
import stopIcon from '../assets/stop.svg'
import fadeInIcon from '../assets/fadeIn.svg'
import fadeOutIcon from '../assets/fadeOut.svg'
import fadeOutBlockIcon from '../assets/fadeOutBlock.svg'
import prevIcon from '../assets/prev.svg'
import nextIcon from '../assets/next.svg'
import pagesIcon from '../assets/pages.svg'
import removeIcon from '../assets/remove.svg'
import closeIcon from '../assets/close.svg'
import renameIcon from '../assets/rename.svg'
import blockIcon from '../assets/block.svg'
import unblockIcon from '../assets/unblock.svg'
import pauseBlockIcon from '../assets/pause-block.svg'
import monitorIcon from '../assets/monitor.svg'

const props = defineProps<{
  item: Track
  collectionId: string
  dir: string
  selected: boolean
  expanded: boolean
  missing: boolean
  highlighted?: boolean
}>()

const emit = defineEmits<{
  (e: 'toggle-expand'): void
  (e: 'select', event: MouseEvent): void
  (e: 'toggle-select'): void
  (e: 'dragstart', event: DragEvent): void
  (e: 'dragend'): void
  (e: 'rename', title: string): void
  (e: 'bookmarks', bookmarks: number[]): void
  (e: 'volume', value: number): void
  (e: 'delete'): void
  (e: 'contextmenu', event: MouseEvent): void
  (e: 'error', message: string): void
}>()

ensureCollectionState(props.collectionId)
const stage = computed(() => appState.stages[props.collectionId] ?? emptyStage(props.collectionId))
const trackPlayer = computed(() => playerForItem(props.collectionId, props.item.id))

const isLabel = computed(() => props.item.type === 'label')
const isMedia = computed(() => props.item.type === 'audio' || props.item.type === 'video')

const active = computed(
  () =>
    stage.value.active &&
    stage.value.collectionId === props.collectionId &&
    stage.value.itemId === props.item.id
)
const playerActive = computed(
  () =>
    trackPlayer.value.active &&
    trackPlayer.value.collectionId === props.collectionId &&
    trackPlayer.value.itemId === props.item.id
)
const playing = computed(() => playerActive.value && trackPlayer.value.playing)
const blocked = computed(() => active.value && stage.value.blocked)
const fullDuration = computed(() => {
  if (playerActive.value && trackPlayer.value.duration > 0) return trackPlayer.value.duration
  return props.item.media?.duration ?? 0
})
const trimRange = computed(() => {
  const s = props.item.trimStart
  const e = props.item.trimEnd
  if (
    s == null ||
    e == null ||
    !Number.isFinite(s) ||
    !Number.isFinite(e) ||
    e <= s + 0.001
  ) {
    return null
  }
  const base = fullDuration.value > 0 ? fullDuration.value : e
  const start = Math.max(0, Math.min(base, s))
  const end = Math.max(start, Math.min(base, e))
  if (end <= start + 0.001) return null
  return { start, end, duration: end - start }
})
const hasTrim = computed(() => trimRange.value != null)
const rawPosition = computed(() => (playerActive.value ? trackPlayer.value.position : 0))
const duration = computed(() => (trimRange.value ? trimRange.value.duration : fullDuration.value))
// В главном интерфейсе шкала показывает только оставленный фрагмент:
// позиция и длительность отображаются относительно trimStart.
const position = computed(() => {
  const raw = Math.max(0, rawPosition.value)
  const trim = trimRange.value
  if (!trim) return raw
  return Math.max(0, Math.min(trim.duration, raw - trim.start))
})
function toSourceTime(sec: number): number {
  const trim = trimRange.value
  if (!trim) return Math.max(0, sec)
  return Math.max(trim.start, Math.min(trim.end, trim.start + sec))
}

const peaks = computed(() => waveformCache[waveformKey(props.collectionId, props.item.id)] || [])
const displayPeaks = computed(() => {
  const all = peaks.value
  const trim = trimRange.value
  if (!trim || !all.length || fullDuration.value <= 0) return all
  if (trim.start <= 0.001 && trim.end >= fullDuration.value - 0.001) return all
  const n = all.length
  const from = Math.max(0, Math.min(n - 1, Math.floor((trim.start / fullDuration.value) * n)))
  const to = Math.max(from + 1, Math.min(n, Math.ceil((trim.end / fullDuration.value) * n)))
  return all.slice(from, to)
})
const displayBookmarks = computed(() => {
  const list = props.item.bookmarks ?? []
  const trim = trimRange.value
  if (!trim) return list
  return list
    .filter(b => Number.isFinite(b) && b >= trim.start - 0.001 && b <= trim.end + 0.001)
    .map(b => Math.max(0, Math.min(trim.duration, b - trim.start)))
})
function onBookmarksUpdate(relative: number[]) {
  const trim = trimRange.value
  if (!trim) {
    emit('bookmarks', relative)
    return
  }
  const outside = (props.item.bookmarks ?? []).filter(
    b => !Number.isFinite(b) || b < trim.start - 0.001 || b > trim.end + 0.001
  )
  const inside = relative.map(b => Math.max(trim.start, Math.min(trim.end, trim.start + b)))
  const merged = [...outside, ...inside].filter(b => Number.isFinite(b)).sort((a, b) => a - b)
  emit('bookmarks', merged)
}

function requestWaveform() {
  if (isMedia.value && props.expanded) {
    void loadWaveform(props.collectionId, props.item.id)
  }
}
watch(() => [props.expanded, props.item.id, props.item.waveform], requestWaveform, { immediate: true })

const icon = computed(() => {
  switch (props.item.type) {
    case 'audio':
      return audioIcon
    case 'video':
      return videoIcon
    case 'image':
      return imageIcon
    case 'presentation':
      return presentationIcon
    case 'label':
      return textIcon
    default:
      return otherIcon
  }
})

const thumbUrl = computed(() => {
  if (props.item.thumb) return assetForItem(props.dir, props.item.thumb)
  return ''
})

async function loadSeekPreview(sec: number): Promise<string | null> {
  try {
    const path = await api.videoPreviewFrame(props.collectionId, props.item.id, toSourceTime(sec), {
      width: 320,
      live: false
    })
    return assetUrl(path)
  } catch (e) {
    console.warn('[seek-preview] failed', e)
    return null
  }
}

const editing = ref(false)
const editTitle = ref('')
function startEdit() {
  editTitle.value = props.item.title
  editing.value = true
}
function commitEdit() {
  const t = editTitle.value.trim()
  if (t && t !== props.item.title) emit('rename', t)
  editing.value = false
}

function reportError(error: unknown) {
  const message = error instanceof Error ? error.message : String(error)
  emit('error', message)
}

async function togglePlay() {
  if (props.item.type === 'label' || props.item.type === 'other') return
  try {
    if (isMedia.value) {
      const trim = trimRange.value
      if (playerActive.value) {
        if (playing.value) {
          await api.playerPauseItem(props.collectionId, props.item.id)
        } else {
          if (trim && position.value >= duration.value - 0.05) {
            await api.playerSeekItem(props.collectionId, props.item.id, trim.start)
          }
          if (active.value && blocked.value) {
            // Трек сцены под заглушкой: продолжаем и возвращаем проектор.
            await api.stageResumeReveal(props.collectionId)
          } else {
            await api.playerResumeItem(props.collectionId, props.item.id)
          }
        }
      } else {
        // Каждый трек запускается независимо: несколько видео/аудио могут
        // играть одновременно; видео дополнительно занимает проектор.
        await api.playerPlayItem(props.collectionId, props.item.id, {
          reveal: true,
          ...(trim ? { start: trim.start } : {})
        })
      }
    } else {
      if (active.value) await api.stageClose(props.collectionId)
      else
        await api.stageShowItem(props.collectionId, props.item.id, {
          autoplay: true,
          page: localPage.value,
          reveal: true
        })
    }
  } catch (e) {
    reportError(e)
  }
}

async function toggleBlocked() {
  if (!active.value) return
  try {
    await api.stageSetBlocked(props.collectionId, !stage.value.blocked)
  } catch (e) {
    console.warn('[stage] block toggle failed', e)
  }
}

async function pauseAndBlock() {
  if (!active.value) return
  try {
    await api.stagePauseAndBlock(props.collectionId)
  } catch (e) {
    console.warn('[stage] pause+block failed', e)
  }
}

async function showOnProjector() {
  try {
    await api.stageShowItem(props.collectionId, props.item.id, {
      autoplay: true,
      start: toSourceTime(position.value),
      reveal: true
    })
  } catch (e) {
    reportError(e)
  }
}

async function showMedia(reveal = true) {
  if (isMedia.value) {
    if (playerActive.value) return
    const trim = trimRange.value
    if (props.item.type === 'video') {
      await api.stageShowItem(props.collectionId, props.item.id, {
        autoplay: true,
        ...(trim ? { start: trim.start } : {}),
        reveal
      })
    } else {
      await api.playerPlayItem(
        props.collectionId,
        props.item.id,
        trim ? { start: trim.start } : undefined
      )
    }
  } else {
    await api.stageShowItem(props.collectionId, props.item.id, {
      autoplay: true,
      page: localPage.value,
      reveal
    })
  }
}

async function safeShowMedia(reveal = true) {
  try {
    await showMedia(reveal)
    return true
  } catch (e) {
    reportError(e)
    return false
  }
}

async function fade(direction: 'in' | 'out') {
  try {
    if (direction === 'out') {
      // Обычный Fade out: плавное затухание и пауза, без заглушения.
      if (!playerActive.value && !(await safeShowMedia(true))) return
      await api.playerFade(props.collectionId, 'out', true, false, props.item.id)
      return
    }
    if (!playerActive.value && !(await safeShowMedia(true))) return
    if (active.value && stage.value.blocked) await api.stageSetBlocked(props.collectionId, false)
    await api.playerFade(props.collectionId, 'in', false, false, props.item.id)
  } catch (e) {
    reportError(e)
  }
}

async function fadeOutPauseBlock() {
  try {
    // Новая кнопка: Fade out + пауза + заглушение сцены одним действием.
    if (!playerActive.value && !(await safeShowMedia(true))) return
    await api.playerFadePauseBlock(props.collectionId, props.item.id)
  } catch (e) {
    reportError(e)
  }
}

async function onSeek(sec: number) {
  try {
    const absolute = toSourceTime(sec)
    if (playerActive.value) {
      await api.playerSeekItem(props.collectionId, props.item.id, absolute)
    } else if (props.item.type === 'video') {
      await api.stageShowItem(props.collectionId, props.item.id, {
        autoplay: true,
        start: absolute,
        reveal: true
      })
    } else {
      await api.playerPlayItem(props.collectionId, props.item.id, { start: absolute })
    }
  } catch (e) {
    reportError(e)
  }
}

// Не даём воспроизведению выйти за конец выбранного фрагмента.
let trimStopPending = false
watch(
  [() => rawPosition.value, () => playing.value, () => trimRange.value?.end ?? null],
  () => {
    if (!playing.value) {
      trimStopPending = false
      return
    }
    const trim = trimRange.value
    if (!trim) return
    if (rawPosition.value < trim.end - 0.03 || trimStopPending) return
    trimStopPending = true
    const collectionId = props.collectionId
    const itemId = props.item.id
    void (async () => {
      try {
        await api.playerSeekItem(collectionId, itemId, trim.end)
        await api.playerPauseItem(collectionId, itemId)
      } catch (e) {
        console.warn('[trim] end pause failed', e)
      } finally {
        trimStopPending = false
      }
    })()
  }
)

function formatTime(sec: number): string {
  if (!Number.isFinite(sec) || sec < 0) sec = 0
  const h = Math.floor(sec / 3600)
  const m = Math.floor((sec % 3600) / 60)
  const s = Math.floor(sec % 60)
  if (h > 0) return `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
}

const fadeInTitle = computed(() =>
  !playerActive.value ? 'Запустить и плавно появиться' : 'Плавно появиться'
)
const fadeOutTitle = computed(() =>
  !playerActive.value ? 'Запустить, плавно погасить и поставить на паузу' : 'Плавно погасить и поставить на паузу'
)

const pagesCount = computed(() => Math.max(1, props.item.pages ?? 1))
const localPage = ref(1)
watch(
  () => stage.value.page,
  p => {
    if (active.value && stage.value.kind === 'presentation' && p > 0) localPage.value = p
  }
)
watch(pagesCount, n => {
  if (localPage.value > n) localPage.value = n
})
const displayPage = computed(() => (active.value && stage.value.page ? stage.value.page : localPage.value))

async function setPage(page: number) {
  const p = Math.max(1, Math.min(pagesCount.value, Math.round(page || 1)))
  localPage.value = p
  if (active.value) {
    await api.stageSetPage(props.collectionId, p)
  }
}

const pagesOpen = ref(false)
function openPages() {
  pagesOpen.value = true
}
function choosePage(p: number) {
  pagesOpen.value = false
  void setPage(p)
}

function onHeaderClick(e: MouseEvent) {
  const target = e.target as HTMLElement
  if (target.closest('button, input, .no-select')) return
  emit('select', e)
}
</script>

<template>
  <article
    class="track-card"
    :class="{
      selected,
      active,
      expanded,
      playing,
      missing,
      highlighted,
      'is-label': isLabel
    }"
    @contextmenu.prevent.stop="emit('contextmenu', $event)"
  >
    <header class="track-header" @click="onHeaderClick" @dblclick="!isLabel && emit('toggle-expand')">
      <div class="drag-handle no-select" data-tip="Перетащить">
        <Icon
          :src="dragIcon"
          class="drag-icon"
          draggable="true"
          @dragstart.stop="emit('dragstart', $event)"
          @dragend.stop="emit('dragend')"
          @click.stop
        />
      </div>
      <input
        type="checkbox"
        class="track-check no-select"
        :checked="selected"
        title="Выбрать"
        @click.stop="emit('toggle-select')"
      />

      <div class="track-thumb no-select" @click.stop="!isLabel && emit('toggle-expand')">
        <img v-if="thumbUrl" :src="thumbUrl" alt="" draggable="false" />
        <Icon v-else :src="icon" class="type-icon" />
      </div>

      <div class="track-title-wrap">
        <template v-if="editing">
          <input
            class="inline-input"
            v-model="editTitle"
            autofocus
            @click.stop
            @keydown.enter.prevent="commitEdit"
            @keydown.esc.prevent="editing = false"
            @blur="commitEdit"
          />
        </template>
        <template v-else>
          <span class="track-title" :class="{ 'label-title': isLabel }" :title="item.title">
            {{ item.title }}
          </span>
          <span v-if="missing" class="missing-badge">файл не найден</span>
          <span v-if="isMedia && duration" class="track-duration">{{ formatTime(duration) }}</span>
          <span
            v-if="isMedia && hasTrim"
            class="trim-badge"
            :title="`Выбран фрагмент: ${formatTime(item.trimStart ?? 0)} — ${formatTime(item.trimEnd ?? 0)}`"
          >
            обрезка
          </span>
        </template>
      </div>

      <div class="track-actions no-select">
        <button
          v-if="!isLabel"
          class="icon-btn subtle"
          data-tip="Переименовать"
          aria-label="Переименовать"
          @click.stop="startEdit"
        >
          <Icon :src="renameIcon" />
        </button>
        <button
          v-if="item.type === 'audio' || item.type === 'video'"
          class="icon-btn"
          :class="{ accent: playing || active }"
          :data-tip="playing ? 'Пауза' : 'Воспроизвести'"
          :aria-label="playing ? 'Пауза' : 'Воспроизвести'"
          @click.stop="togglePlay"
        >
          <Icon :src="playing ? pauseIcon : playIcon" />
        </button>
        <button
          v-else-if="item.type === 'image' || item.type === 'presentation'"
          class="icon-btn"
          :class="{ accent: active }"
          :data-tip="active ? 'Закрыть с проектора' : 'Показать на проекторе'"
          :aria-label="active ? 'Закрыть с проектора' : 'Показать на проекторе'"
          @click.stop="togglePlay"
        >
          <Icon :src="active ? stopIcon : showIcon" />
        </button>
        <button
          v-if="!isLabel"
          class="icon-btn subtle"
          :data-tip="expanded ? 'Свернуть' : 'Развернуть'"
          :aria-label="expanded ? 'Свернуть' : 'Развернуть'"
          @click.stop="emit('toggle-expand')"
        >
          <Icon :src="playIcon" :class="expanded ? 'rot-up' : 'rot-down'" />
        </button>
        <button
          class="icon-btn subtle danger"
          data-tip="Удалить"
          aria-label="Удалить"
          @click.stop="emit('delete')"
        >
          <Icon :src="removeIcon" />
        </button>
      </div>
    </header>

    <div v-if="expanded && !isLabel" class="track-body">
      <div v-if="missing" class="missing-note">
        Исходный файл не найден по пути из коллекции. Верните файл на место или импортируйте его заново.
      </div>

      <template v-if="item.type === 'audio' || item.type === 'video'">
        <div class="media-row">
          <WaveformSeek
            :duration="duration"
            :position="position"
            :peaks="displayPeaks"
            :bookmarks="displayBookmarks"
            :preview-loader="item.type === 'video' && !missing ? loadSeekPreview : null"
            @seek="onSeek"
            @update:bookmarks="onBookmarksUpdate"
          />
        </div>
        <div class="controls-row">
          <button
            class="btn small icon"
            :class="{ primary: playerActive && !playing }"
            :data-tip="
              playerActive
                ? active && blocked
                  ? 'Снять заглушение и продолжить'
                  : playing
                    ? 'Пауза'
                    : 'Продолжить'
                : 'Запустить трек (несколько треков могут играть одновременно)'
            "
            :aria-label="playing ? 'Пауза' : playerActive ? 'Продолжить' : 'Играть'"
            @click="togglePlay"
          >
            <Icon :src="playing ? pauseIcon : playIcon" />
          </button>
          <button
            class="btn small icon danger"
            :class="{ primary: blocked }"
            :disabled="!active"
            :data-tip="blocked ? 'Показать (вернуть сцену)' : 'Заглушить (затемнить сцену)'"
            :aria-label="blocked ? 'Показать' : 'Заглушить'"
            @click="toggleBlocked"
          >
            <Icon :src="blocked ? unblockIcon : blockIcon" />
          </button>
          <button
            class="btn small icon"
            :disabled="!active"
            data-tip="Пауза + заглушить"
            aria-label="Пауза + заглушить"
            @click="pauseAndBlock"
          >
            <Icon :src="pauseBlockIcon" />
          </button>
          <button
            v-if="item.type === 'video' && playerActive && !active"
            class="btn small ghost icon"
            data-tip="На проектор (звук остальных треков продолжится)"
            aria-label="На проектор"
            @click="showOnProjector"
          >
            <Icon :src="monitorIcon" />
          </button>
          <button
            class="btn small ghost icon"
            :data-tip="fadeInTitle"
            aria-label="Fade in"
            @click="fade('in')"
          >
            <Icon :src="fadeInIcon" />
          </button>
          <button
            class="btn small ghost icon"
            :data-tip="fadeOutTitle"
            aria-label="Fade out"
            @click="fade('out')"
          >
            <Icon :src="fadeOutIcon" />
          </button>
          <button
            class="btn small ghost icon"
            data-tip="Fade out (пауза + заглушить)"
            aria-label="Fade out (пауза + заглушить)"
            @click="fadeOutPauseBlock"
          >
            <Icon :src="fadeOutBlockIcon" />
          </button>
          <VolumeSlider
            :modelValue="item.volume ?? 1"
            label="Трек"
            @update:modelValue="value => emit('volume', value)"
          />
          <span class="time-badge">{{ formatTime(position) }} / {{ formatTime(duration) }}</span>
        </div>
      </template>

      <template v-else-if="item.type === 'image'">
        <div class="preview-actions">
          <button
            class="btn small primary icon"
            :data-tip="active ? 'Скрыть с проектора' : 'Показать на проекторе'"
            :aria-label="active ? 'Скрыть с проектора' : 'Показать на проекторе'"
            @click="togglePlay"
          >
            <Icon :src="active ? stopIcon : showIcon" />
          </button>
        </div>
      </template>

      <template v-else-if="item.type === 'presentation'">
        <div class="preview-actions">
          <div class="pdf-controls">
            <button
              class="btn small primary icon"
              :data-tip="active ? 'Скрыть с проектора' : 'Показать на проекторе'"
              :aria-label="active ? 'Скрыть с проектора' : 'Показать на проекторе'"
              @click="togglePlay"
            >
              <Icon :src="active ? stopIcon : showIcon" />
            </button>
            <button
              class="btn small icon"
              :disabled="displayPage <= 1"
              data-tip="Предыдущая страница"
              aria-label="Предыдущая страница"
              @click="setPage(displayPage - 1)"
            >
              <Icon :src="prevIcon" />
            </button>
            <input
              class="page-input"
              type="number"
              :min="1"
              :max="pagesCount"
              :value="displayPage"
              @change="e => setPage(Number((e.target as HTMLInputElement).value))"
            />
            <span class="muted">/ {{ pagesCount }}</span>
            <button
              class="btn small icon"
              :disabled="displayPage >= pagesCount"
              data-tip="Следующая страница"
              aria-label="Следующая страница"
              @click="setPage(displayPage + 1)"
            >
              <Icon :src="nextIcon" />
            </button>
            <button
              class="btn small ghost icon"
              data-tip="Все страницы"
              aria-label="Все страницы"
              @click="openPages"
            >
              <Icon :src="pagesIcon" />
            </button>
          </div>
        </div>
        <Teleport to="body">
          <div v-if="pagesOpen" class="modal-backdrop" @click.self="pagesOpen = false">
            <div class="modal pages-modal">
              <header class="modal-head">
                <h2>Страницы — {{ item.title }}</h2>
                <button class="icon-btn" aria-label="Закрыть" @click="pagesOpen = false">
                  <Icon :src="closeIcon" />
                </button>
              </header>
              <div class="modal-body pages-grid">
                <button
                  v-for="p in pagesCount"
                  :key="p"
                  class="page-tile"
                  :class="{ current: p === displayPage }"
                  @click="choosePage(p)"
                >
                  <PdfPageThumb :collectionId="collectionId" :itemId="item.id" :page="p" :width="240" />
                  <span>{{ p }}</span>
                </button>
              </div>
            </div>
          </div>
        </Teleport>
      </template>

      <template v-else>
        <p class="muted">Этот тип файла пока не поддерживается для воспроизведения.</p>
      </template>
    </div>

  </article>
</template>

<style scoped>
.track-card {
  border: 1px solid var(--border);
  border-radius: 12px;
  background: var(--panel);
  overflow: hidden;
  transition: border-color 0.15s, background 0.15s;
}
.track-card.selected {
  border-color: rgba(111, 227, 161, 0.65);
  background: rgba(111, 227, 161, 0.07);
}
.track-card.active {
  border-color: var(--accent);
  box-shadow: 0 0 0 1px rgba(111, 227, 161, 0.35);
}
.track-card.missing {
  border-color: rgba(255, 120, 120, 0.45);
}
.track-card.playing .track-title {
  color: var(--accent);
}
.track-card.highlighted {
  border-color: var(--accent);
  background: rgba(111, 227, 161, 0.16);
  box-shadow: 0 0 0 2px rgba(111, 227, 161, 0.45), 0 0 22px rgba(111, 227, 161, 0.22);
  animation: track-highlight 0.8s ease-out;
}
@keyframes track-highlight {
  0% {
    box-shadow: 0 0 0 5px rgba(111, 227, 161, 0.65), 0 0 30px rgba(111, 227, 161, 0.45);
  }
  100% {
    box-shadow: 0 0 0 2px rgba(111, 227, 161, 0.45), 0 0 22px rgba(111, 227, 161, 0.22);
  }
}
.track-card.is-label {
  background: rgba(255, 255, 255, 0.025);
}
.track-header {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 10px;
  cursor: pointer;
  min-height: 54px;
}
.drag-handle {
  width: 20px;
  display: flex;
  align-items: center;
  justify-content: center;
  cursor: grab;
  opacity: 0.55;
}
.drag-handle .app-icon {
  width: 14px;
  height: 14px;
}
.track-check {
  accent-color: var(--accent);
  cursor: pointer;
  width: 15px;
  height: 15px;
}
.track-thumb {
  width: 76px;
  height: 43px;
  border-radius: 6px;
  overflow: hidden;
  background: rgba(255, 255, 255, 0.06);
  display: flex;
  align-items: center;
  justify-content: center;
  flex: none;
}
.track-thumb img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}
.track-thumb .type-icon {
  width: 20px;
  height: 20px;
  object-fit: contain;
  opacity: 0.8;
}
.track-title-wrap {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
  flex: 1;
}
.track-title {
  font-size: 14px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.label-title {
  font-weight: 600;
  color: #ffd68a;
}
.track-duration {
  font-size: 11px;
  color: var(--muted);
  font-variant-numeric: tabular-nums;
  flex: none;
}
.trim-badge {
  font-size: 10px;
  color: var(--accent);
  border: 1px solid rgba(111, 227, 161, 0.4);
  background: rgba(111, 227, 161, 0.08);
  border-radius: 999px;
  padding: 1px 6px;
  white-space: nowrap;
  flex: none;
}
.missing-badge {
  font-size: 11px;
  color: #ff8a8a;
  border: 1px solid rgba(255, 130, 130, 0.4);
  border-radius: 999px;
  padding: 1px 6px;
  white-space: nowrap;
}
.track-actions {
  display: flex;
  align-items: center;
  gap: 4px;
  flex: none;
}
.icon-btn {
  border: 1px solid transparent;
  background: transparent;
  color: inherit;
  width: 34px;
  height: 34px;
  border-radius: 7px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  cursor: pointer;
  font-size: 15px;
}
.icon-btn .app-icon {
  width: 18px;
  height: 18px;
}
.icon-btn.subtle {
  opacity: 0.65;
}
.icon-btn:hover {
  background: rgba(255, 255, 255, 0.08);
  opacity: 1;
}
.icon-btn.accent {
  background: rgba(111, 227, 161, 0.16);
  color: var(--accent);
}
.icon-btn.danger:hover {
  background: rgba(255, 100, 100, 0.15);
}
.inline-input {
  flex: 1;
  min-width: 120px;
  font-size: 14px;
  padding: 4px 8px;
}
.track-body {
  padding: 8px 14px 14px 40px;
  border-top: 1px solid var(--border);
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.missing-note {
  font-size: 12px;
  color: #ff9f9f;
  background: rgba(255, 90, 90, 0.08);
  border: 1px solid rgba(255, 120, 120, 0.25);
  border-radius: 8px;
  padding: 7px 10px;
}
.media-row {
  display: flex;
  align-items: center;
}
.controls-row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
}
.btn-icon {
  width: 13px;
  height: 13px;
  vertical-align: -2px;
}
.rot-down {
  transform: rotate(90deg);
}
.rot-up {
  transform: rotate(-90deg);
}
.rot-180 {
  transform: rotate(180deg);
}
.time-badge {
  font-size: 12px;
  color: var(--muted);
  font-variant-numeric: tabular-nums;
}
.preview-actions {
  display: flex;
  flex-direction: row;
  flex-wrap: wrap;
  gap: 8px;
  align-items: center;
}
.pdf-controls {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-wrap: nowrap;
}
.page-input {
  width: 64px;
  text-align: center;
  appearance: textfield;
  -moz-appearance: textfield;
}
.page-input::-webkit-outer-spin-button,
.page-input::-webkit-inner-spin-button {
  -webkit-appearance: none;
  margin: 0;
}
.pages-modal {
  width: min(1000px, 92vw);
  max-height: 84vh;
  display: flex;
  flex-direction: column;
}
.pages-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(160px, 1fr));
  gap: 10px;
  overflow: auto;
}
.page-tile {
  border: 1px solid var(--border);
  background: rgba(255, 255, 255, 0.03);
  border-radius: 8px;
  padding: 6px;
  color: var(--muted);
  cursor: pointer;
  display: flex;
  flex-direction: column;
  gap: 4px;
  align-items: center;
}
.page-tile.current {
  border-color: var(--accent);
  color: var(--accent);
}
.page-tile:hover {
  background: rgba(255, 255, 255, 0.07);
}
</style>
