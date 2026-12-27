<script setup lang="ts">
// Tabs（AUV2-T3）：role=tablist/tab + aria-selected；← → 切换（键盘可操作）。
defineProps<{
  modelValue: string
  tabs: { value: string; label: string; count?: number }[]
  label?: string
}>()
const emit = defineEmits<{ 'update:modelValue': [value: string] }>()

function onKey(e: KeyboardEvent, index: number, tabs: { value: string }[]) {
  if (e.key !== 'ArrowRight' && e.key !== 'ArrowLeft') return
  e.preventDefault()
  const delta = e.key === 'ArrowRight' ? 1 : -1
  const next = tabs[(index + delta + tabs.length) % tabs.length]
  emit('update:modelValue', next.value)
}
</script>

<template>
  <div class="tabs" role="tablist" :aria-label="label">
    <button
      v-for="(tab, i) in tabs"
      :key="tab.value"
      type="button"
      role="tab"
      class="tab"
      :aria-selected="tab.value === modelValue ? 'true' : 'false'"
      :tabindex="tab.value === modelValue ? 0 : -1"
      @click="emit('update:modelValue', tab.value)"
      @keydown="onKey($event, i, tabs)"
    >
      {{ tab.label }}
      <span v-if="tab.count !== undefined" class="tag">{{ tab.count }}</span>
    </button>
  </div>
</template>
