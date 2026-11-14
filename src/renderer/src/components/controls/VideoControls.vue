<script setup lang="ts">
import {onBeforeUnmount, onMounted, ref, watch} from "vue";
import Controls from "./Controls.vue";
import PlayerController from "@renderer/components/player/playerController";

const props = defineProps({
  src: {
    type: String,
    required: true
  },
  playing: Boolean,
  opened: Boolean,
  volume: Number,
  id: {
    type: Number,
    required: true
  }
});

const emit = defineEmits<{
  (e: "update:playing", arg: boolean): void
  (e: "update:volume", arg: number): void
  (e: "disableDrag"): void
  (e: "open"): void
  (e: "close"): void
}>();

// Audio for the presenter comes from a dedicated ffmpeg audio session:
// unsupported codecs (AC3, DTS, ...) inside mkv/mov/avi decode fine this way.
const audioController = new PlayerController("audio");
const audioEl = ref<HTMLAudioElement | null>(null);

// Mini-video preview: a heavily compressed proxy generated once in the
// main process, so scrubbing stays instant even on multi-GB sources.
const preview = ref<HTMLVideoElement | null>(null);
const previewSrc = ref<string | null>(null);

const currentTime = ref(0);
const volume = ref(props.volume ?? 1);
const duration = ref(0);
const visible = ref(false);

watch(props, value => {
  visible.value = value.opened;
});

function updatePlaying(playing: boolean) {
  emit('update:playing', playing);
  if (playing) {
    emit("open");
    void audioController.play();
    visible.value = true;
    if (props.opened) {
      window.electron.ipcRenderer.invoke("slide", {type: "resume"});
    }
    else {
      window.electron.ipcRenderer.invoke("slide", {
        type: "open",
        file: props.src,
        id: props.id,
        timecode: currentTime.value,
        fileType: "video",
        play: true
      });
    }
  }
  else {
    audioController.pause();
    if (props.opened) window.electron.ipcRenderer.invoke("slide", {type: "pause"});
  }
}

function updateVisible(visible_: boolean): void {
  visible.value = visible_;
  if (visible_) {
    if (!props.opened) {
      window.electron.ipcRenderer.invoke("slide", {
        type: "open",
        file: props.src,
        timecode: currentTime.value,
        fileType: "video",
        play: props.playing
      });
      emit("open");
    }
  }
  else {
    if (props.opened) window.electron.ipcRenderer.invoke("slide", {type: "close"});
    emit("close");
  }
}

function playAudio() {
  emit('update:playing', true);
  void audioController.play();
  visible.value = true;
}

watch(volume, value => {
  audioController.setVolume(value);
});

function seek(value: number) {
  currentTime.value = value;
  void audioController.seekTo(value);
  if (props.opened) window.electron.ipcRenderer.invoke("slide", {
    type: "seek",
    timecode: value,
  });
  if (preview.value) preview.value.currentTime = value;
}

const fadeTimeout = 1;

function fadeIn(left: number = 1000) {
  if (left <= 0) {
    audioController.setVolume(volume.value);
    return;
  }
  audioController.setVolume((1000 - left) / 1000 * volume.value);
  setTimeout(() => fadeIn(left - 2), fadeTimeout);
}

function fadeOutPause(left: number = 1000) {
  if (left <= 0) {
    audioController.pause();
    updatePlaying(false);
    audioController.setVolume(volume.value);
    return;
  }
  audioController.setVolume(left / 1000 * volume.value);
  setTimeout(() => fadeOutPause(left - 2), fadeTimeout);
}

function revertPreview() {
  if (preview.value) preview.value.currentTime = Math.min(10, duration.value || 10);
}

let timeTicker: ReturnType<typeof setInterval> | null = null;

onMounted(async () => {
  audioController.init(audioEl.value ?? undefined);
  audioController.onEnded = () => {
    if (audioController.currentTime >= duration.value - 0.5) updatePlaying(false);
  };
  timeTicker = setInterval(() => {
    const t = audioController.currentTime;
    if (t && !Number.isNaN(t)) currentTime.value = t;
  }, 250);

  try {
    await audioController.create(props.src);
    duration.value = audioController.duration || 0;
    audioController.setVolume(volume.value);
  } catch (e) {
    console.error("[video-controls] audio init failed:", e);
  }

  // preview proxy generation is queued lazily; resolve when it's ready
  window.electron.ipcRenderer.invoke("player-preview", props.src)
      .then((url: string | null) => {
        previewSrc.value = url;
        setTimeout(revertPreview, 100);
      })
      .catch(() => {});
});

onBeforeUnmount(() => {
  if (timeTicker) clearInterval(timeTicker);
  void audioController.cleanup();
});

watch(() => props.src, async (newSrc) => {
  await audioController.changeSource(newSrc);
  duration.value = audioController.duration || 0;
  window.electron.ipcRenderer.invoke("player-preview", newSrc)
      .then((url: string | null) => previewSrc.value = url)
      .catch(() => {});
});
</script>

<template>
  <div class="audio-player">
    <audio
        v-if="props.src"
        ref="audioEl"
        loop="false"
    />
    <div class="preview">
      <video muted ref="preview" @click="revertPreview">
        <source :src="previewSrc ?? src">
      </video>
    </div>
    <Controls
        class="player"
        isVideo
        v-if="props.src"
        :playing="props.playing"
        @update:playing="updatePlaying($event)"
        @playAudio="playAudio"
        :visible="visible"
        @update:visible="updateVisible($event)"
        :currentTime="currentTime"
        @update:currentTime="seek"
        :duration="duration"
        v-model:volume="volume"
        @disableDrag="emit('disableDrag')"
        @fadeIn="audioController.play(); emit('update:playing', true); fadeIn()"
        @fadeOutPause="fadeOutPause"
        @volumeChanged="emit('update:volume', volume)"
    />
  </div>
</template>

<style scoped>
div {
  display: flex;
  gap: 20px;
  justify-content: flex-end;
}

.preview {
  width: 10%;
  aspect-ratio: 16 / 9;
  border-radius: 10px;
  display: flex;
  justify-content: center;
  border: 1px solid white;
  overflow: hidden;

  video {
    height: 100%;
  }
}

.player {
  width: 90%;
}
</style>
