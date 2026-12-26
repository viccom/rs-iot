<script setup lang="ts">
// 总览 KPI 行（AUV2-T5）：4 个 KPI，标签前置图标、24px 数值、sparkline 28px。
import Kpi from '../../ui/Kpi.vue'
import type { KpiView } from '../../../lib/overviewModel'

defineProps<{ kpis: KpiView[] }>()
</script>

<template>
  <div class="grid kpis">
    <Kpi
      v-for="k in kpis"
      :key="k.key"
      :label="k.label"
      :icon="k.icon"
      :value="k.value"
      :unit="k.unit"
      :trend="k.trend"
      :alert="k.alert"
      :spark="k.spark"
    />
  </div>
</template>
