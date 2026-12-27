<script setup lang="ts">
// PageHead（AUV2-T3）：h1 + 说明 + 右侧操作区（≤480px 换行由 components.css 处理）。
defineProps<{ title: string; sub?: string }>()
</script>

<template>
  <div class="page-head">
    <div>
      <h1>{{ title }}</h1>
      <p v-if="sub">{{ sub }}</p>
    </div>
    <div v-if="$slots.actions" class="actions"><slot name="actions" /></div>
  </div>
</template>
