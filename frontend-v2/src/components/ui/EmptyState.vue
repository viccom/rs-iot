<script setup lang="ts">
// EmptyState（AUV2-T3）：说明"为什么空 + 下一步"；role=status 供读屏播报。
withDefaults(defineProps<{ title?: string; message?: string; flat?: boolean }>(), { flat: false })
</script>

<template>
  <div :class="flat ? 'fb-empty' : 'muted-box'" role="status">
    <div v-if="title" class="empty-title">{{ title }}</div>
    <slot>{{ message }}</slot>
  </div>
</template>
