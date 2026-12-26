<script setup lang="ts">
// Toast（AUV2-T3）：右下角轻提示；读屏通过 aria-live=polite 播报。
withDefaults(defineProps<{ show: boolean; message: string; tone?: 'info' | 'bad' }>(), {
  tone: 'info',
})
</script>

<template>
  <div class="toast" :class="{ show, bad: tone === 'bad' }" role="status" aria-live="polite">
    {{ message }}
  </div>
</template>
