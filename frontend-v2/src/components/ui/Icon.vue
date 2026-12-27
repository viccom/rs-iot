<script setup lang="ts">
// Icon（AUV2-T2）：严格绑定 icons.ts 注册表；未知图标告警且不渲染（不静默空 svg）。
import { computed, watchEffect } from 'vue'
import { ICON_SET } from '../../lib/icons'

const props = withDefaults(
  defineProps<{
    /** 图标名（对应 sprite #i-<name>）。 */
    name: string
    /** md=16px（默认）/ sm=14px（表格内）。 */
    size?: 'md' | 'sm'
    /** 提供可访问名称；缺省视为装饰性图标（aria-hidden）。 */
    label?: string
  }>(),
  { size: 'md' },
)

const known = computed(() => ICON_SET.has(props.name))

watchEffect(() => {
  if (!known.value) {
    console.warn(`[Icon] 未注册的图标名 "${props.name}"：请先在 src/lib/icons.ts 的 sprite 中新增 symbol`)
  }
})
</script>

<template>
  <svg
    v-if="known"
    class="ico"
    :class="{ sm: size === 'sm' }"
    :role="label ? 'img' : undefined"
    :aria-hidden="label ? undefined : 'true'"
    :aria-label="label"
    focusable="false"
  >
    <title v-if="label">{{ label }}</title>
    <use :href="`#i-${name}`" />
  </svg>
</template>
