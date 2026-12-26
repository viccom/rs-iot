<script setup lang="ts">
// 系统日志（AUV2-T8；FIX3）：订阅开关（开始订阅）+ 级别 chips（带计数）+ 实例 + 关键字 + 跟随最新 + 导出；行内 target 粗体前置。
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import PageHead from '../components/ui/PageHead.vue'
import Button from '../components/ui/Button.vue'
import Chip from '../components/ui/Chip.vue'
import Search from '../components/ui/Search.vue'
import { useSyslogsStore } from '../stores/syslogs'
import { fetchRecentLogs, type LogEntry } from '../api/instances'
import { fetchRoster } from '../api/instances'
import { useRealtimeStore } from '../stores/realtime'
import { fmtTime } from '../lib/format'

const store = useSyslogsStore()
const rt = useRealtimeStore()
const subscribed = ref(false)
const follow = ref(true)
const instanceIds = ref<string[]>([])
const streamEl = ref<HTMLElement | null>(null)
let unsub: (() => void) | null = null

const LEVELS = [
  { value: 'all', label: '全部' },
  { value: 'info', label: 'INFO' },
  { value: 'warn', label: 'WARN' },
  { value: 'error', label: 'ERROR' },
] as const

async function loadSnapshot() {
  const entries = await fetchRecentLogs(store.instId, 200).catch(() => [] as LogEntry[])
  store.clear()
  store.push(entries)
  scrollBottom()
}

onMounted(async () => {
  instanceIds.value = (await fetchRoster().catch(() => [])).map((r) => r.inst_id)
  await loadSnapshot()
})

onBeforeUnmount(() => {
  stop()
})

function start() {
  if (unsub) return
  // 共享事件总线（FIX2）：仅订阅 log 帧；最后一个订阅者退订时自动断开连接。
  // 选了实例过滤时，其他实例的 log 帧丢弃（FIX3）。
  unsub = rt.subscribe('log', (data) => {
    const entry = data as LogEntry
    if (!entry || typeof entry !== 'object') return
    if (store.instId && (entry.fields as Record<string, unknown> | undefined)?.inst_id !== store.instId) return
    store.push([entry])
    scrollBottom()
  })
  subscribed.value = true
}

function stop() {
  unsub?.()
  unsub = null
  subscribed.value = false
}

function toggleSub() {
  if (subscribed.value) stop()
  else start()
}

function scrollBottom() {
  if (!follow.value) return
  void nextTick(() => {
    const el = streamEl.value
    if (el) el.scrollTop = el.scrollHeight
  })
}

// 级别/关键字只做客户端过滤（不清空已收流）；切实例才重拉快照。
watch(
  () => store.instId,
  () => void loadSnapshot(),
)

const levelClass = (lv?: string) => `lv ${(lv ?? 'info').toLowerCase()}`

function exportCsv() {
  const lines = ['ts,level,target,message', ...store.filtered.map((l) => [l.ts ?? '', l.level ?? '', l.target ?? '', JSON.stringify(l.message ?? '')].join(','))]
  const blob = new Blob([lines.join('\n')], { type: 'text/csv' })
  const a = document.createElement('a')
  a.href = URL.createObjectURL(blob)
  a.download = 'rsiot-logs.csv'
  a.click()
  URL.revokeObjectURL(a.href)
}

const countText = computed(() => `${store.filtered.length} / ${store.lines.length} 条`)
/** 级别 chips 计数（基于当前实例过滤后的日志集）。 */
const levelCounts = computed(() => {
  const out: Record<string, number> = { all: store.lines.length, info: 0, warn: 0, error: 0 }
  for (const l of store.lines) {
    const lv = (l.level ?? '').toLowerCase()
    if (lv in out) out[lv] += 1
  }
  return out
})
</script>

<template>
  <PageHead title="系统日志" sub="全进程日志流 · 默认不推送，按需订阅；可按实例与级别过滤" />

  <div class="toolbar">
    <Button :variant="subscribed ? 'danger' : 'default'" :icon="subscribed ? 'pause' : 'radio'" @click="toggleSub()">
      {{ subscribed ? '停止订阅' : '开始订阅' }}
    </Button>
    <Chip v-for="l in LEVELS" :key="l.value" :pressed="store.level === l.value" :count="levelCounts[l.value] ?? 0" @click="store.level = l.value">{{ l.label }}</Chip>
    <select v-model="store.instId" class="mini-select" aria-label="实例">
      <option value="">全部实例</option>
      <option v-for="id in instanceIds" :key="id" :value="id">{{ id }}</option>
    </select>
    <Search v-model="store.q" placeholder="关键字" label="日志关键字" />
    <span class="spacer" />
    <label class="rt-opt"><input v-model="follow" type="checkbox" />跟随最新</label>
    <Button size="sm" icon="refresh" @click="loadSnapshot()">刷新快照</Button>
    <Button size="sm" icon="download" @click="exportCsv()">导出</Button>
  </div>

  <div ref="streamEl" class="stream">
    <div v-for="(l, i) in store.filtered" :key="i" class="log-row">
      <span class="ts">{{ fmtTime(l.ts) }}</span>
      <span :class="levelClass(l.level)">{{ (l.level ?? 'INFO').toUpperCase() }}</span>
      <span class="msg"><b v-if="l.target" style="color: var(--iot-text-2); font-weight: 600">{{ l.target }}</b>  {{ l.message }}</span>
    </div>
    <div v-if="store.filtered.length === 0" class="muted-box" style="margin: 10px">当前筛选下没有日志；点「订阅」接收实时日志，或放宽级别/关键字</div>
  </div>
  <p class="cell-sub" style="margin-top: 8px">显示 {{ countText }} · 内存快照最多 200 条，前端保留最近 500 条；报文 trace 用实例详情里的「通讯报文」</p>
</template>
