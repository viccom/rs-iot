<script setup lang="ts">
// 总览（AUV2-T5）：KPI / 数据链路 / 活跃告警 / 实例状态 + 刷新 + 加载/空/错误三态。
import { onBeforeUnmount, onMounted } from 'vue'
import PageHead from '../components/ui/PageHead.vue'
import Button from '../components/ui/Button.vue'
import Skeleton from '../components/ui/Skeleton.vue'
import Icon from '../components/ui/Icon.vue'
import KpiRow from '../components/domain/overview/KpiRow.vue'
import DataChain from '../components/domain/overview/DataChain.vue'
import AlarmList from '../components/domain/overview/AlarmList.vue'
import InstanceStatusTable from '../components/domain/overview/InstanceStatusTable.vue'
import { useOverviewStore } from '../stores/overview'
import { useRealtimeStore } from '../stores/realtime'

const store = useOverviewStore()
const rt = useRealtimeStore()
let unsubState: (() => void) | null = null
let unsubReconnect: (() => void) | null = null
let pollTimer: ReturnType<typeof setInterval> | null = null
onMounted(() => {
  void store.load()
  // SSE state 帧：实例状态变化即时更新 KPI 与实例状态表（FIX2）
  unsubState = rt.subscribe('state', (raw) => {
    const f = raw as { inst_id?: string; state?: string }
    if (f?.inst_id && f.state) store.applyInstanceState(f.inst_id, f.state)
  })
  // RV-25：SSE 重连后补拉总览（断线期间可能漏掉 state 帧）
  unsubReconnect = rt.onReconnect(() => void store.load(true))
  // 可见时每 30s 刷新告警/KPI/数据链路（TTL 5s，轮询只补 SSE 未覆盖的 alarm/summary 变化）
  pollTimer = setInterval(() => {
    if (document.visibilityState === 'visible') void store.load()
  }, 30_000)
})
onBeforeUnmount(() => {
  unsubState?.()
  unsubReconnect?.()
  if (pollTimer) clearInterval(pollTimer)
  pollTimer = null
})
</script>

<template>
  <PageHead title="总览" sub="网关健康、数据链路与活跃告警">
    <template #actions>
      <Button icon="refresh" :disabled="store.loading" @click="store.load(true)">刷新</Button>
    </template>
  </PageHead>

  <div v-if="store.error" class="note warn" role="alert">
    <Icon name="alert" size="sm" />
    总览加载失败：{{ store.error }}
    <Button size="sm" @click="store.load(true)">重试</Button>
  </div>

  <template v-if="store.loading && !store.data">
    <div class="grid kpis">
      <div v-for="i in 4" :key="i" class="card kpi"><Skeleton :rows="2" /></div>
    </div>
    <div class="grid two">
      <div class="card card-b"><Skeleton :rows="4" /></div>
      <div class="card card-b"><Skeleton :rows="4" /></div>
    </div>
  </template>

  <template v-else-if="store.data">
    <KpiRow :kpis="store.metrics.kpis" />
    <div class="grid two overview-pair">
      <DataChain :nodes="store.metrics.chain" />
      <AlarmList :rows="store.metrics.alarmRows" :total="store.metrics.alarmTotal" />
    </div>
    <div style="margin-top: 16px">
      <InstanceStatusTable :rows="store.metrics.instanceRows" />
    </div>
  </template>
</template>
