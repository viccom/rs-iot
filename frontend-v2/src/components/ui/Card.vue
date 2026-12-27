<script setup lang="ts">
// Card（AUV2-T3）：标题前置图标 + 可选副标题 + 右侧操作；1px 边框、surface 底、无渐变。
import Icon from './Icon.vue'

defineProps<{
  title?: string
  sub?: string
  icon?: string
}>()
</script>

<template>
  <section class="card">
    <div v-if="title || $slots.actions" class="card-h">
      <Icon v-if="icon" :name="icon" />
      <span>{{ title }}</span>
      <span v-if="sub" class="sub">{{ sub }}</span>
      <div v-if="$slots.actions" class="right"><slot name="actions" /></div>
    </div>
    <div class="card-b"><slot /></div>
  </section>
</template>
