<script setup lang="ts">
import {onMounted, type PropType, ref, watch} from "vue";
import type PlayerController from "@renderer/components/player/playerController";

const props = defineProps({
  controller: {
    type: Object as PropType<PlayerController | undefined>,
    required: true
  }
});

const videoPlayer = ref<HTMLVideoElement>();

onMounted(() => {
  if (props.controller) props.controller.init(videoPlayer.value);
});

watch(() => props.controller, () => {
  if (props.controller) props.controller.init(videoPlayer.value);
});
</script>

<template>
  <video ref="videoPlayer" muted/>
</template>

<style scoped>

</style>
