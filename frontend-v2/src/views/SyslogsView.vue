<script setup lang="ts">
// 系统日志（AUV2-T8）：订阅开关 + 级别(level_exact) + 实例 + 关键字 + 跟随最新 + 导出。
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import PageHead from '../components/ui/PageHead.vue'
import Button from '../components/ui/Button.vue'
import Chip from '../components/ui/Chip.vue'
import Search from '../components/ui/Search.vue'
import { useSyslogsStore } from '../stores/syslogs'
import { fetchRecentLogs, type LogEntry } from '../api/instances'
import { fetchRoster } from '../api/instances'
import { createRealtime, type RealtimeHandle } from '../lib/realtime'
import { fmtTime } from '../lib/format'

const store = useSyslogsStore()
const subscribed = ref(false)
const follow = ref(true)
const instanceIds = ref<string[]>([])
const streamEl = ref<HTMLElement | null>(null)
let rt: RealtimeHandle | null = null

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
  rt?.close()
})

function start() {
  if (rt) return
  rt = createRealtime({
    url: '/api/v1/events',
    onFrame: (f) => {
      if (f.event !== 'log') return
      try {
        const entry = JSON.parse(f.data) as LogEntry
        store.push([entry])
        scrollBottom()
      } catch {
        /* 非 JSON 帧忽略 */
      }
    },
  })
  subscribed.value = true
}

function stop() {
  rt?.close()
  rt = null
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
</script>

<template>
  <PageHead title="系统日志" sub="全进程日志（内存 ring buffer 快照 + SSE 增量） · 级别用 level_exact 精确匹配，实例过滤匹配 fields.inst_id" />

  <div class="toolbar">
    <Button :variant="subscribed ? 'danger' : 'default'" :icon="subscribed ? 'pause' : 'play'" @click="toggleSub()">
      {{ subscribed ? '停止订阅' : '订阅' }}
    </Button>
    <Chip v-for="l in LEVELS" :key="l.value" :pressed="store.level === l.value" @click="store.level = l.value">{{ l.label }}</Chip>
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
      <span class="msg">{{ l.message }}<span v-if="l.target" class="cell-sub"> · {{ l.target }}</span></span>
    </div>
    <div v-if="store.filtered.length === 0" class="muted-box" style="margin: 10px">当前筛选下没有日志；点「订阅」接收实时日志，或放宽级别/关键字</div>
  </div>
  <p class="cell-sub" style="margin-top: 8px">显示 {{ countText }} · 内存快照最多 200 条，前端保留最近 500 条；报文 trace 用实例详情里的「通讯报文」</p>
</template>
