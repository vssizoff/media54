<script setup lang="ts">
import {onBeforeUnmount, onMounted, ref, useTemplateRef} from "vue";
import PlayerController from "@renderer/components/player/playerController";
import VideoPlayer from "@renderer/components/player/VideoPlayer.vue";

const container = useTemplateRef<HTMLElement>("container");

const src = ref("");
const type = ref("");
const currentTime = ref(0);
const currentSlide = ref(0);

// One video pipeline per slide surface. Multiple windows run this same
// component, but they all attach to the single shared ffmpeg session in the
// main process, so the projector output and the presenter preview never
// spawn duplicate transcoders.
const videoController = new PlayerController("video");

type CommandType = {
  type: "open",
  file: string,
  fileType: "video" | "image" | "pdf",
  timecode: number,
  play: boolean,
  slide: number
} | {
  type: "close" | "pause" | "resume"
} | {
  type: "seek",
  timecode: number
} | {
  type: "pdfSlide",
  slide: number
};

let commandQueue: Promise<void> = Promise.resolve();
function runCommand(command: CommandType) {
  commandQueue = commandQueue.then(async () => {
    if (command.type === "open") {
      if (command.fileType !== "video") await videoController.detach();
      type.value = command.fileType;
      src.value = "";
      await new Promise(r => setTimeout(r, 50));
      src.value = command.file;
      if (command.fileType === "video") {
        currentTime.value = command.timecode;
        try {
          await videoController.create(command.file);
          await videoController.open(command.timecode, command.play);
        } catch (e) {
          console.error("[slide] video open failed:", e);
        }
      }
      if (command.fileType === "pdf") {
        currentSlide.value = command.slide ?? 0;
      }
    }
    if (command.type === "close") {
      await videoController.detach();
      src.value = "";
      type.value = "";
    }
    if (command.type === "pause") {
      videoController.pause();
    }
    if (command.type === "resume") {
      void videoController.play();
    }
    if (command.type === "seek") {
      currentTime.value = command.timecode;
      if (type.value === "video") void videoController.seekTo(command.timecode);
    }
    if (command.type === "pdfSlide") {
      currentSlide.value = command.slide;
    }
  });
}

onMounted(async () => {
  window.electron.ipcRenderer.on("slide", (_, command: CommandType) => {
    console.log(command);
    runCommand(command);
  });
});

onBeforeUnmount(() => {
  void videoController.cleanup();
});
</script>

<template>
  <div>
    <main ref="container">
      <VideoPlayer v-show="type === 'video'" :controller="videoController"/>
      <img v-if="type === 'image'" :src="src">
      <img v-if="type === 'pdf'" :src="`${src}/${currentSlide}.png`">
    </main>
  </div>
</template>

<style scoped>
main {
  width: 100%; /* или нужная ширина родителя */
  height: 100%; /* или нужная высота родителя */
  overflow: hidden; /* скрывает части видео, выходящие за границы */
  position: relative; /* для правильного позиционирования видео */
}

video, img {
  width: 100%;
  height: 100%;
  object-fit: contain; /* масштабирует видео, сохраняя пропорции, обрезая лишнее */
  position: absolute;
  top: 0;
  left: 0;
}
</style>
