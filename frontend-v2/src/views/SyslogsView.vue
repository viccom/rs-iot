<script setup lang="ts">
// 系统日志（AUV2-T8；FIX3）：订阅开关（开始订阅）+ 级别 chips（带计数）+ 实例 + 关键字 + 跟随最新 + 导出；行内 target 粗体前置。
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import PageHead from '../components/ui/PageHead.vue'
import Button from '../components/ui/Button.vue'
import Chip from '../components/ui/Chip.vue'
import Search from '../components/ui/Search.vue'
import { useSyslogsStore } from '../stores/syslogs'
import { fetchRecentLogs, fetchRoster, type LogEntry } from '../api/instances'
import { useRealtimeStore } from '../stores/realtime'
import { fmtTime } from '../lib/format'
import { toCsvRow } from '../lib/csv'

const store = useSyslogsStore()
/** 日志 ring 快照上限（后端 `[log].ring_buffer_capacity` 默认 2000）。 */
const LOG_SNAPSHOT_LIMIT = 2000
/** 页面最多渲染最近 500 条匹配，避免 2000 行 DOM 拖慢滚动；导出仍含全部匹配。 */
const VISIBLE_MAX = 500
const rt = useRealtimeStore()
const subscribed = ref(false)
const follow = ref(true)
const instanceIds = ref<string[]>([])
const streamEl = ref<HTMLElement | null>(null)
const loadError = ref('')
let unsub: (() => void) | null = null
let unsubReconnect: (() => void) | null = null
/** RV-10：快照请求序号（切实例丢弃过期响应）。 */
let snapSeq = 0
/** RV-29：SSE 日志帧 80ms 批量合入，降低高频日志下的 DOM 更新频率。 */
let pending: LogEntry[] = []
let flushTimer: ReturnType<typeof setTimeout> | null = null

function flushPending() {
  if (flushTimer) {
    clearTimeout(flushTimer)
    flushTimer = null
  }
  if (pending.length) {
    const batch = pending
    pending = []
    store.push(batch)
    scrollBottom()
  }
}
function enqueueLog(entry: LogEntry) {
  pending.push(entry)
  if (flushTimer) return
  flushTimer = setTimeout(() => {
    flushTimer = null
    flushPending()
  }, 80)
}

const LEVELS = [
  { value: 'all', label: '全部' },
  { value: 'info', label: 'INFO' },
  { value: 'warn', label: 'WARN' },
  { value: 'error', label: 'ERROR' },
] as const

async function loadSnapshot() {
  const seq = ++snapSeq
  loadError.value = ''
  pending = []
  try {
    // CLOSE-1：拉满日志 ring（默认容量 2000），避免 >200 条时快照窗口不完整
    const entries = await fetchRecentLogs(store.instId, LOG_SNAPSHOT_LIMIT)
    if (seq !== snapSeq) return // RV-10：切换实例后丢弃旧快照
    store.clear()
    store.push(Array.isArray(entries) ? entries : [])
    scrollBottom()
  } catch (e) {
    if (seq !== snapSeq) return
    loadError.value = e instanceof Error ? e.message : '日志快照加载失败'
  }
}

onMounted(async () => {
  instanceIds.value = (await fetchRoster().catch(() => [])).map((r) => r.inst_id)
  unsubReconnect = rt.onReconnect(() => void loadSnapshot())
  await loadSnapshot()
})

onBeforeUnmount(() => {
  flushPending()
  stop()
  unsubReconnect?.()
  unsubReconnect = null
})

function start() {
  if (unsub) return
  // 共享事件总线（FIX2）：仅订阅 log 帧；最后一个订阅者退订时自动断开连接。
  // 选了实例过滤时，其他实例的 log 帧丢弃（FIX3）。
  unsub = rt.subscribe('log', (data) => {
    const entry = data as LogEntry
    if (!entry || typeof entry !== 'object') return
    if (store.instId && (entry.fields as Record<string, unknown> | undefined)?.inst_id !== store.instId) return
    enqueueLog(entry)
  })
  subscribed.value = true
}

function stop() {
  flushPending()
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
  // RV-22：统一 CSV 转义（引号双写 + 公式起始字符防注入）
  const lines = [toCsvRow(['ts', 'level', 'target', 'message']), ...store.filtered.map((l) => toCsvRow([l.ts ?? '', l.level ?? '', l.target ?? '', l.message ?? '']))]
  const blob = new Blob(['\ufeff' + lines.join('\n')], { type: 'text/csv;charset=utf-8' })
  const url = URL.createObjectURL(blob)
  const a = document.createElement('a')
  a.href = url
  a.download = 'rsiot-logs.csv'
  a.click()
  setTimeout(() => URL.revokeObjectURL(url), 1000)
}

/** 只渲染最近 500 条匹配；过滤/计数/导出仍基于完整快照。 */
const visibleLines = computed(() => store.filtered.slice(-VISIBLE_MAX))
const countText = computed(() => `最近 ${Math.min(VISIBLE_MAX, store.filtered.length)} / 匹配 ${store.filtered.length} / 快照 ${store.lines.length} 条`)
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

  <div v-if="loadError" class="note warn" role="alert">{{ loadError }}<Button size="sm" @click="loadSnapshot()">重试</Button></div>
  <div ref="streamEl" class="stream">
    <div v-for="l in visibleLines" :key="l.__seq" class="log-row">
      <span class="ts">{{ fmtTime(l.ts) }}</span>
      <span :class="levelClass(l.level)">{{ (l.level ?? 'INFO').toUpperCase() }}</span>
      <span class="msg"><b v-if="l.target" style="color: var(--iot-text-2); font-weight: 600">{{ l.target }}</b>  {{ l.message }}</span>
    </div>
    <div v-if="store.filtered.length === 0" class="muted-box" style="margin: 10px">当前筛选下没有日志；点「订阅」接收实时日志，或放宽级别/关键字</div>
  </div>
  <p class="cell-sub" style="margin-top: 8px">显示 {{ countText }} · 内存快照最多 {{ LOG_SNAPSHOT_LIMIT }} 条（与后端 ring 容量对齐），页面渲染最近 {{ VISIBLE_MAX }} 条；导出含全部匹配；报文 trace 用实例详情里的「通讯报文」</p>
</template>
