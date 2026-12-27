<script setup lang="ts">
// Skeleton（AUV2-T3）：加载占位；role=status + aria-label 供读屏；减动效时由 base.css 关闭动画。
withDefaults(defineProps<{ rows?: number; height?: number }>(), { rows: 3 })
</script>

<template>
  <div role="status" aria-label="加载中">
    <div
      v-for="i in rows"
      :key="i"
      class="sk-line"
      :style="{ height: height ? `${height}px` : undefined, width: i === rows ? '60%' : undefined }"
      aria-hidden="true"
    />
  </div>
</template>
