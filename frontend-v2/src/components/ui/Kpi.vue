<script setup lang="ts">
// Kpi（AUV2-T3）：标签前置图标、24px 数值、可选 28px sparkline、告警红色。
import { computed } from 'vue'
import Icon from './Icon.vue'

const props = withDefaults(
  defineProps<{
    label: string
    icon: string
    value: string | number
    unit?: string
    trend?: string
    alert?: boolean
    /** 归一化为 120×28 折线（原型同视口）。 */
    spark?: number[]
  }>(),
  { alert: false },
)

const sparkPath = computed(() => {
  const pts = props.spark
  if (!pts || pts.length < 2) return ''
  const min = Math.min(...pts)
  const max = Math.max(...pts)
  const span = max - min || 1
  const stepX = 120 / (pts.length - 1)
  return pts
    .map((v, i) => `${i === 0 ? 'M' : 'L'}${(i * stepX).toFixed(1)} ${(26 - ((v - min) / span) * 22).toFixed(1)}`)
    .join(' ')
})
</script>

<template>
  <div class="card kpi" :class="{ alert }">
    <div class="label"><Icon :name="icon" size="sm" />{{ label }}</div>
    <div class="value">{{ value }}<span v-if="unit" class="unit">{{ unit }}</span></div>
    <div v-if="trend" class="trend" :class="{ danger: alert }">{{ trend }}</div>
    <svg v-if="sparkPath" class="spark" viewBox="0 0 120 28" preserveAspectRatio="none" aria-hidden="true">
      <path :d="sparkPath" fill="none" stroke="currentColor" stroke-width="1.5" />
    </svg>
  </div>
</template>
