<script setup lang="ts">
// Chip（AUV2-T3）：筛选态用 aria-pressed 表达（键盘可操作、不只靠颜色）。
defineProps<{
  pressed?: boolean
  count?: number
}>()
</script>

<template>
  <button type="button" class="chip" :aria-pressed="pressed ? 'true' : 'false'">
    <slot />
    <span v-if="count !== undefined" class="n">{{ count }}</span>
  </button>
</template>
