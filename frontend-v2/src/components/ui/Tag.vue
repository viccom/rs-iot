<script setup lang="ts">
// Tag（AUV2-T3）：小号圆角标签；managed=平台/Hub 托管，env=开发环境（带绿点）。
withDefaults(defineProps<{ variant?: 'default' | 'managed' | 'env' }>(), { variant: 'default' })
</script>

<template>
  <span class="tag" :class="variant !== 'default' ? variant : ''"><slot /></span>
</template>
