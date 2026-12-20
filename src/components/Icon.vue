<!--
  Icon — монохромная SVG-иконка, окрашиваемая текущим цветом текста.
  SVG подключается как CSS-mask, поэтому stroke="currentColor" внутри файла
  не важен: цвет задаётся через background-color: currentColor.
-->
<script setup lang="ts">
defineProps<{ src: string }>()
</script>

<template>
  <span
    class="app-icon"
    :style="{ '--app-icon-url': `url(&quot;${src}&quot;)` }"
    aria-hidden="true"
  />
</template>

<style scoped>
:where(.app-icon) {
  display: block;
  flex: none;
  width: 1em;
  height: 1em;
  background-color: currentColor;
  -webkit-mask: var(--app-icon-url) center / contain no-repeat;
  mask: var(--app-icon-url) center / contain no-repeat;
}
</style>
