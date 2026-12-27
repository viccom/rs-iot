<script setup lang="ts">
// Button（AUV2-T3）：32/28 高度；主操作实心、危险红色；图标+文字。
import Icon from './Icon.vue'

withDefaults(
  defineProps<{
    variant?: 'default' | 'primary' | 'danger'
    size?: 'md' | 'sm'
    icon?: string
    /** 仅图标（32×32 方形）；必须给 label 供可访问名称。 */
    iconOnly?: boolean
    /** iconOnly 时的可访问名称。 */
    label?: string
    disabled?: boolean
    type?: 'button' | 'submit' | 'reset'
    title?: string
  }>(),
  { variant: 'default', size: 'md', type: 'button' },
)
</script>

<template>
  <button
    :type="type"
    class="btn"
    :class="[variant !== 'default' ? variant : '', { sm: size === 'sm', icon: iconOnly }]"
    :disabled="disabled"
    :title="title"
    :aria-label="iconOnly ? label : undefined"
  >
    <Icon v-if="icon" :name="icon" :size="size === 'sm' ? 'sm' : 'md'" />
    <slot />
  </button>
</template>
