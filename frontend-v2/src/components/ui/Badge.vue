<script setup lang="ts">
// Badge（AUV2-T3）：soft 背景 + 同色文字 + 6px 色点；状态必须文字表达（不靠纯色块）。
withDefaults(defineProps<{ tone?: 'ok' | 'warn' | 'bad' | 'info' | 'off' }>(), { tone: 'ok' })
</script>

<template>
  <span class="badge" :class="tone"><slot /></span>
</template>
