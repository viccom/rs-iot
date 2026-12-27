<script setup lang="ts">
// Modal（AUV2-T3）：title 前置图标；危险动作红色；取消在左、确认在右；Esc=取消。
import Icon from './Icon.vue'

withDefaults(
  defineProps<{
    open: boolean
    title: string
    icon?: string
    danger?: boolean
    confirmText?: string
    cancelText?: string
    busy?: boolean
    /** 宽弹窗（表格 / 多行编辑 / JSON 粘贴）。 */
    wide?: boolean
  }>(),
  { confirmText: '确认', cancelText: '取消' },
)
const emit = defineEmits<{ confirm: []; cancel: [] }>()
</script>

<template>
  <div
    v-if="open"
    class="modal"
    role="dialog"
    aria-modal="true"
    :aria-label="title"
    @keydown.esc="!busy && emit('cancel')"
  >
    <div class="modal-box" :class="{ wide }">
      <h3>
        <Icon v-if="icon" :name="icon" :class="{ 'text-danger': danger }" />
        {{ title }}
      </h3>
      <slot />
      <div class="actions">
        <button type="button" class="btn" :disabled="busy" @click="!busy && emit('cancel')">{{ cancelText }}</button>
        <button
          type="button"
          class="btn"
          :class="danger ? 'danger' : 'primary'"
          :disabled="busy"
          @click="emit('confirm')"
        >
          {{ confirmText }}
        </button>
      </div>
    </div>
  </div>
</template>
