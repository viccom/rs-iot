<script setup lang="ts">
// 数据（AUV2-T7）：实时设备宫格 + 设备抽屉（下置/单点历史/多选）+ 历史查询与图表。
import { computed, onMounted, ref } from 'vue'
import PageHead from '../components/ui/PageHead.vue'
import Button from '../components/ui/Button.vue'
import Tabs from '../components/ui/Tabs.vue'
import Chip from '../components/ui/Chip.vue'
import Search from '../components/ui/Search.vue'
import Skeleton from '../components/ui/Skeleton.vue'
import EmptyState from '../components/ui/EmptyState.vue'
import DeviceGrid from '../components/domain/data/DeviceGrid.vue'
import DeviceDrawer from '../components/domain/data/DeviceDrawer.vue'
import HistoryPanel from '../components/domain/data/HistoryPanel.vue'
import { useDataStore } from '../stores/data'
import { fetchAlarms } from '../api/alarms'
import { fetchSysStatus, type HistoryStatus } from '../api/overview'
import { useCapsStore } from '../stores/caps'
import { historyGate } from '../lib/capsModel'

const store = useDataStore()
const caps = useCapsStore()
const sysHist = ref<HistoryStatus | null>(null)
/** 历史页门禁（FIX2）：能力位 history × /sysstatus.history（enabled/engine）；未取到时默认可用。 */
const histGate = computed(() => historyGate(caps.allow('history'), sysHist.value))
const tab = ref('rt')
const q = ref('')
const filter = ref<'all' | 'alarm'>('all')
const alarmCounts = ref<Record<string, number>>({})

const drawerOpen = ref(false)
const currentDev = ref('')
const histDev = ref('')
const histVars = ref<string[]>([])

const devices = computed(() => {
  const filtered = filter.value === 'alarm' ? store.summary.filter((d) => alarmCounts.value[d.devid]) : store.summary
  const needle = q.value.trim().toLowerCase()
  return needle ? filtered.filter((d) => d.devid.toLowerCase().includes(needle)) : filtered
})

const tabItems = computed(() => [
  { value: 'rt', label: '实时数据' },
  { value: 'hist', label: '历史数据' },
])

onMounted(async () => {
  void caps.load()
  void fetchSysStatus()
    .then((s) => {
      sysHist.value = s?.history ?? null
    })
    .catch(() => {})
  await store.load()
  try {
    const alarms = await fetchAlarms()
    const counts: Record<string, number> = {}
    for (const a of alarms) if (a.devid) counts[a.devid] = (counts[a.devid] ?? 0) + 1
    alarmCounts.value = counts
  } catch {
    alarmCounts.value = {}
  }
})

function openDevice(devid: string) {
  currentDev.value = devid
  drawerOpen.value = true
}

function toHistory(payload: { devid: string; vars: string[] }) {
  histDev.value = payload.devid
  histVars.value = payload.vars
  drawerOpen.value = false
  tab.value = 'hist'
}
</script>

<template>
  <PageHead title="数据" sub="已绑定采集实例的设备 · 宫格总览，点击卡片查看点位明细；历史数据在历史存储启用时可用">
    <template #actions>
      <Button icon="refresh" :disabled="store.loading" @click="store.load()">刷新</Button>
    </template>
  </PageHead>

  <Tabs v-model="tab" :tabs="tabItems" label="数据页签" />

  <template v-if="tab === 'rt'">
    <div class="toolbar">
      <Chip :pressed="filter === 'all'" :count="store.summary.length" @click="filter = 'all'">全部设备</Chip>
      <Chip :pressed="filter === 'alarm'" :count="Object.keys(alarmCounts).length" @click="filter = 'alarm'">仅看有告警</Chip>
      <span class="spacer" />
      <Search v-model="q" placeholder="搜索设备 / 模型" label="搜索设备" />
      <span class="cell-sub">{{ store.totalPoints }} 点</span>
    </div>

    <div v-if="store.error" class="note warn" role="alert">{{ store.error }}<Button size="sm" @click="store.load()">重试</Button></div>
    <div v-else-if="store.loading" class="card card-b"><Skeleton :rows="4" /></div>
    <EmptyState v-else-if="devices.length === 0" title="没有设备" message="先建采集实例并绑定设备；实时数据在本页展示" />
    <DeviceGrid v-else :devices="devices" :alarm-counts="alarmCounts" @open="openDevice" />

    <p class="note" style="margin-top: 12px">
      点击卡片打开设备明细：行内「下置」只对模型声明可写（<code>/tags</code> 的 <code>rw=rw</code>）且非派生的点开放，走控制页同一 <code>command/send</code> 通道；
      「历史」在行下方展开该变量 60–600 秒趋势；勾选多个变量后用底部「查看历史（N）」把选择带到历史页。
      质量列取实时 cell 第 4 位 <code>[quality, reason?]</code>（缺失 = good）。
    </p>
  </template>

  <HistoryPanel v-else :initial-dev="histDev" :initial-vars="histVars" :gate="histGate" />

  <DeviceDrawer
    :open="drawerOpen"
    :devid="currentDev"
    :device-points="store.summary.find((d) => d.devid === currentDev)?.points ?? 0"
    @close="drawerOpen = false"
    @view-history="toHistory"
  />
</template>
