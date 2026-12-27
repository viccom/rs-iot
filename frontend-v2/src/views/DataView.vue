<script setup lang="ts">
// 数据（AUV2-T7）：实时设备宫格 + 设备抽屉（下置/单点历史/多选）+ 历史查询与图表。
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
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
import { isPlatformManaged } from '../lib/devmeta'
import type { SummaryDevice } from '../api/overview'

const store = useDataStore()
const caps = useCapsStore()
const sysHist = ref<HistoryStatus | null>(null)
/** 历史页门禁（FIX2）：能力位 history × /sysstatus.history（enabled/engine）；未取到时默认可用。 */
const histGate = computed(() => historyGate(caps.allow('history'), sysHist.value))
const tab = ref('rt')
const q = ref('')
/** 设备筛选：all | 'alarm'（仅看有告警）| `inst:<instId>`（按归属实例，FIX3）。 */
const filter = ref('all')
const alarmCounts = ref<Record<string, number>>({})

const drawerOpen = ref(false)
const currentDev = ref('')
const histDev = ref('')
const histVars = ref<string[]>([])

export interface DevMeta {
  inst: string
  modelId: string
  modelName: string
  protocol: string
  managed: boolean
}

/** RV-30：设备归属实例映射一次构建（O(instances×devices)），三处查找 O(1)。 */
const ownerMap = computed(() => {
  const map = new Map<string, string>()
  for (const r of store.roster) for (const d of r.devices ?? []) if (d?.devid && !map.has(d.devid)) map.set(d.devid, r.inst_id)
  return map
})

/** 设备卡/抽屉元信息：模型名/协议/平台托管 + 归属实例（从 devreg/models/roster 派生）。 */
const metaMap = computed<Record<string, DevMeta>>(() => {
  const out: Record<string, DevMeta> = {}
  const list = Object.values(store.models ?? {})
  for (const d of store.summary) {
    const entry = store.devreg[d.devid]
    const modelId = entry?.model ?? ''
    const model = modelId ? (store.models[modelId] ?? list.find((m) => m.model_id === modelId)) : undefined
    out[d.devid] = {
      inst: ownerMap.value.get(d.devid) ?? '—',
      modelId: modelId || '—',
      modelName: model?.name || modelId || '—',
      protocol: model?.protocol || model?.category || '—',
      managed: !!model && isPlatformManaged(model),
    }
  }
  return out
})

/** 归属实例筛选 chips（按 summary 中出现过的实例聚合，FIX3）。 */
const instOptions = computed(() => {
  const counts: Record<string, number> = {}
  for (const d of store.summary) {
    const inst = ownerMap.value.get(d.devid)
    if (inst) counts[inst] = (counts[inst] ?? 0) + 1
  }
  return Object.entries(counts)
    .map(([inst, count]) => ({ inst, count }))
    .sort((a, b) => b.count - a.count || a.inst.localeCompare(b.inst))
})

const alarmDevCount = computed(() => store.summary.filter((d) => alarmCounts.value[d.devid]).length)

const devices = computed(() => {
  let list = store.summary
  if (filter.value === 'alarm') list = list.filter((d) => alarmCounts.value[d.devid])
  else if (filter.value.startsWith('inst:')) list = list.filter((d) => ownerMap.value.get(d.devid) === filter.value.slice(5))
  const needle = q.value.trim().toLowerCase()
  if (!needle) return list
  return list.filter((d) => {
    const m = metaMap.value[d.devid]
    return `${d.devid} ${m?.modelId ?? ''} ${m?.modelName ?? ''}`.toLowerCase().includes(needle)
  })
})

const currentDevice = computed<SummaryDevice | null>(() => store.summary.find((d) => d.devid === currentDev.value) ?? null)

const tabItems = computed(() => [
  { value: 'rt', label: '实时数据' },
  { value: 'hist', label: '历史数据' },
])

/** 告警计数只服务设备宫格的「仅看有告警」筛选。 */
let alarmSeq = 0
async function refreshAlarmCounts() {
  const seq = ++alarmSeq
  try {
    const alarms = await fetchAlarms()
    if (seq !== alarmSeq) return
    const counts: Record<string, number> = {}
    for (const a of (Array.isArray(alarms) ? alarms : [])) if (a.devid) counts[a.devid] = (counts[a.devid] ?? 0) + 1
    alarmCounts.value = counts
  } catch {
    if (seq === alarmSeq) alarmCounts.value = {}
  }
}

/** 宫格数据新鲜度：可见时每 10s 复用 TTL loader 刷新摘要与告警计数。 */
async function refreshLive() {
  await Promise.all([store.load(), refreshAlarmCounts()])
}

let pollTimer: ReturnType<typeof setInterval> | null = null
let unmounted = false

onMounted(async () => {
  void caps.load()
  void fetchSysStatus()
    .then((s) => {
      sysHist.value = s?.history ?? null
    })
    .catch(() => {})
  await refreshLive()
  // await 期间可能已卸载：守卫后再建定时器，避免留下幽灵轮询。
  if (unmounted) return
  pollTimer = setInterval(() => {
    if (document.visibilityState === 'visible') void refreshLive()
  }, 10_000)
})

onBeforeUnmount(() => {
  unmounted = true
  if (pollTimer) clearInterval(pollTimer)
  pollTimer = null
})

function openDevice(devid: string) {
  currentDev.value = devid
  drawerOpen.value = true
}

function toHistory(payload: { devid: string; vars: string[] }) {
  // 清掉设备抽屉行内历史留下的旧结果；clearHistory 会递增 historySeq，
  // 让抽屉里仍在飞行的 runHistory 在返回时被丢弃，避免覆盖历史页。
  store.clearHistory()
  histDev.value = payload.devid
  histVars.value = payload.vars
  drawerOpen.value = false
  tab.value = 'hist'
}
</script>

<template>
  <PageHead title="数据" sub="已绑定采集实例的设备 · 宫格总览，点击卡片查看点位明细；历史数据在历史存储启用时可用">
    <template #actions>
      <Button icon="refresh" :disabled="store.loading" @click="store.load(true)">刷新</Button>
    </template>
  </PageHead>

  <Tabs v-model="tab" :tabs="tabItems" label="数据页签" />

  <template v-if="tab === 'rt'">
    <div class="toolbar">
      <Chip :pressed="filter === 'all'" :count="store.summary.length" @click="filter = 'all'">全部设备</Chip>
      <Chip
        v-for="o in instOptions"
        :key="o.inst"
        :pressed="filter === `inst:${o.inst}`"
        :count="o.count"
        @click="filter = `inst:${o.inst}`"
      >{{ o.inst }}</Chip>
      <Chip :pressed="filter === 'alarm'" :count="alarmDevCount" @click="filter = 'alarm'">仅看有告警</Chip>
      <span class="spacer" />
      <Search v-model="q" placeholder="搜索设备 / 模型" label="搜索设备" />
      <span class="cell-sub">{{ store.totalPoints }} 点</span>
    </div>

    <div v-if="store.error" class="note warn" role="alert">{{ store.error }}<Button size="sm" @click="store.load(true)">重试</Button></div>
    <div v-if="store.loading && store.summary.length === 0" class="card card-b"><Skeleton :rows="4" /></div>
    <EmptyState v-else-if="!store.error && devices.length === 0" title="没有设备" message="先建采集实例并绑定设备；实时数据在本页展示" />
    <DeviceGrid v-else-if="devices.length > 0" :devices="devices" :alarm-counts="alarmCounts" :meta="metaMap" :tags="store.tags" @open="openDevice" />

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
    :device="currentDevice"
    :meta="metaMap[currentDev] ?? null"
    :alarm-count="alarmCounts[currentDev] ?? 0"
    @close="drawerOpen = false"
    @view-history="toHistory"
  />
</template>
