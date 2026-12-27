<script setup lang="ts">
// Segmented（AUV2-T3）：紧凑二/多选一；aria-pressed 表达选中态。
defineProps<{
  modelValue: string
  options: { value: string; label: string }[]
  label?: string
}>()
const emit = defineEmits<{ 'update:modelValue': [value: string] }>()
</script>

<template>
  <div class="seg" role="group" :aria-label="label">
    <button
      v-for="opt in options"
      :key="opt.value"
      type="button"
      class="seg-btn"
      :aria-pressed="opt.value === modelValue ? 'true' : 'false'"
      @click="emit('update:modelValue', opt.value)"
    >
      {{ opt.label }}
    </button>
  </div>
</template>
