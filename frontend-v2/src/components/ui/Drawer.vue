<script setup lang="ts">
// Drawer（AUV2-T3）：右侧抽屉 480/720/860/880/980/1000；Esc 关闭、遮罩点击关闭、打开时聚焦面板。
import { nextTick, ref, watch } from 'vue'
import Icon from './Icon.vue'

const props = withDefaults(
  defineProps<{
    open: boolean
    title: string
    sub?: string
    icon?: string
    width?: 'normal' | 'wide' | 'wider' | 'form' | 'model' | 'script' | 'int' | 'intspec'
    /** 关闭按钮的可访问名称。 */
    closeLabel?: string
  }>(),
  { width: 'normal', closeLabel: '关闭' },
)
const emit = defineEmits<{ close: [] }>()

const panel = ref<HTMLElement | null>(null)

watch(
  () => props.open,
  async (open) => {
    if (!open) return
    await nextTick()
    panel.value?.focus()
  },
)

function onKey(e: KeyboardEvent) {
  if (e.key === 'Escape') emit('close')
}
</script>

<template>
  <template v-if="open">
    <div class="scrim" @click="emit('close')" />
    <aside
      ref="panel"
      class="drawer"
      :class="width !== 'normal' ? width : ''"
      role="dialog"
      aria-modal="true"
      :aria-label="title"
      tabindex="-1"
      @keydown="onKey"
    >
      <div class="drawer-h">
        <div v-if="icon" class="drawer-ic"><Icon :name="icon" /></div>
        <div>
          <h2>{{ title }}</h2>
          <div v-if="sub" class="sub">{{ sub }}</div>
        </div>
        <button type="button" class="btn icon sm close" :aria-label="closeLabel" @click="emit('close')">
          <Icon name="x" size="sm" />
        </button>
      </div>
      <div class="drawer-b"><slot /></div>
      <div v-if="$slots.footer" class="drawer-f"><slot name="footer" /></div>
    </aside>
  </template>
</template>
