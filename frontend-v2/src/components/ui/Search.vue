<script setup lang="ts">
// Search（AUV2-T3）：左侧放大镜（Icon + currentColor，零图片资源）；无可见 label 时用 aria-label。
import Icon from './Icon.vue'

withDefaults(
  defineProps<{
    modelValue: string
    placeholder?: string
    /** 无可见标签时的可访问名称（默认取 placeholder）。 */
    label?: string
    size?: 'md' | 'sm'
  }>(),
  { placeholder: '搜索', size: 'md' },
)
const emit = defineEmits<{ 'update:modelValue': [value: string] }>()
</script>

<template>
  <span class="search-box">
    <Icon name="search" size="sm" />
    <input
      type="search"
      class="search"
      :class="{ sm: size === 'sm' }"
      :value="modelValue"
      :placeholder="placeholder"
      :aria-label="label ?? placeholder"
      @input="emit('update:modelValue', ($event.target as HTMLInputElement).value)"
    />
  </span>
</template>
