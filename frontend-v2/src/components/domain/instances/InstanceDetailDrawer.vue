<script setup lang="ts">
// 实例详情抽屉（AUV2-T6；FIX2；AUV2-H）：概览（配置 + GET /inst/stats 健康）/ 绑定设备 / 运行日志（级别/搜索/订阅实时）/
// 通讯报文（方向/搜索/长度/ASCII + 真实 trace 开关 POST/GET/DELETE /inst/trace + 实时流）/ 底部重载实例（POST /lua/reload）。
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import Drawer from '../../ui/Drawer.vue'
import Tabs from '../../ui/Tabs.vue'
import Button from '../../ui/Button.vue'
import Badge from '../../ui/Badge.vue'
import Table from '../../ui/Table.vue'
import EmptyState from '../../ui/EmptyState.vue'
import Toast from '../../ui/Toast.vue'
import {
  fetchInstStats,
  fetchPacketLogs,
  fetchRecentLogs,
  fetchSemanticTrace,
  reloadInstance,
  SEMANTIC_TRACE_TARGET,
  type InstStats,
  type LogEntry,
} from '../../../api/instances'
import type { RosterEntry } from '../../../api/overview'
import { fmtInt, fmtTime } from '../../../lib/format'
import { traceKindOf, traceRemainingSecs, traceStatusText, traceSupport, roleOf } from '../../../lib/instancesModel'
import { packetRow, semanticRow, type PacketRow, type SemanticRow } from '../../../lib/realtimeModel'
import { useRealtimeStore } from '../../../stores/realtime'
import { useTraceStore } from '../../../stores/trace'
import { useToast } from '../../../lib/toast'

/** 稳定序号行：滑动窗口按 seq 建 key，避免 index key 每帧整表重建（与 SyslogsView 同口径）。 */
type LogLine = LogEntry & { __seq: number; time: string }
type PacketLine = PacketRow & { __seq: number }
/** 语义 trace 行（TraceKind::Semantic 插件：解码后的收发语义，替代裸报文 hex）。 */
type SemanticLine = SemanticRow & { __seq: number }

const props = defineProps<{ open: boolean; entry: RosterEntry | null }>()
const emit = defineEmits<{ close: [] }>()

const rt = useRealtimeStore()
const trace = useTraceStore()
const tab = ref('overview')
const logs = ref<LogLine[]>([])
const packets = ref<PacketLine[]>([])
const semantics = ref<SemanticLine[]>([])
const stats = ref<InstStats | null>(null)
const statsError = ref('')
const busy = ref(false)
const error = ref('')
const logLvl = ref<'all' | 'info' | 'warn' | 'error'>('all')
const logQ = ref('')
const logLive = ref(false)
const pktDir = ref<'all' | 'tx' | 'rx'>('all')
const pktQ = ref('')
/** 报文列互斥视图：hex 与 ascii 只显示其一（同一协议下并列两种没有意义，且挤占宽度）。 */
const pktView = ref<'hex' | 'ascii'>('hex')
const { toast, show: showToast } = useToast(2800)
/** RV-10：各异步请求序号（切实例/切页签丢弃过期响应）。 */
let statsSeq = 0
let logsSeq = 0
let pktSeq = 0
let unsubReconnect: (() => void) | null = null

const LEVELS = [
  { value: 'all', label: '全部' },
  { value: 'info', label: 'INFO' },
  { value: 'warn', label: 'WARN' },
  { value: 'error', label: 'ERROR' },
] as const
const DIRS = [
  { value: 'all', label: '全部' },
  { value: 'tx', label: 'TX 发' },
  { value: 'rx', label: 'RX 收' },
] as const
/** 报文列视图：hex 与 ascii 互斥（同一协议下并列两种无意义）。 */
const VIEWS = [
  { value: 'hex', label: 'HEX' },
  { value: 'ascii', label: 'ASCII' },
] as const

const TABS = [
  { value: 'overview', label: '概览' },
  { value: 'devices', label: '绑定设备' },
  { value: 'logs', label: '运行日志' },
  { value: 'packets', label: '通讯报文' },
]



let unsubLog: (() => void) | null = null
let unsubPkt: (() => void) | null = null

/** SSE 日志/报文 80ms 批量合入（与 SyslogsView 同口径），避免高频帧逐帧触发整表 patch。 */
let pendingLogs: LogLine[] = []
let pendingPkts: PacketLine[] = []
let pendingSem: SemanticLine[] = []
let logFlushTimer: ReturnType<typeof setTimeout> | null = null
let pktFlushTimer: ReturnType<typeof setTimeout> | null = null
let semFlushTimer: ReturnType<typeof setTimeout> | null = null
let nextLogSeq = 1
let nextPktSeq = 1
let nextSemSeq = 1

function flushLogs() {
  if (logFlushTimer) {
    clearTimeout(logFlushTimer)
    logFlushTimer = null
  }
  if (!pendingLogs.length) return
  logs.value = [...logs.value, ...pendingLogs].slice(-1000)
  pendingLogs = []
}
function flushPkts() {
  if (pktFlushTimer) {
    clearTimeout(pktFlushTimer)
    pktFlushTimer = null
  }
  if (!pendingPkts.length) return
  packets.value = [...packets.value, ...pendingPkts].slice(-200)
  pendingPkts = []
}
function scheduleLogFlush() {
  if (logFlushTimer) return
  logFlushTimer = setTimeout(flushLogs, 80)
}
function schedulePktFlush() {
  if (pktFlushTimer) return
  pktFlushTimer = setTimeout(flushPkts, 80)
}
function flushSem() {
  if (semFlushTimer) {
    clearTimeout(semFlushTimer)
    semFlushTimer = null
  }
  if (!pendingSem.length) return
  semantics.value = [...semantics.value, ...pendingSem].slice(-200)
  pendingSem = []
}
function scheduleSemFlush() {
  if (semFlushTimer) return
  semFlushTimer = setTimeout(flushSem, 80)
}

function startLog() {
  if (unsubLog || !props.entry) return
  const id = props.entry.inst_id
  unsubLog = rt.subscribe('log', (raw) => {
    const l = raw as LogEntry
    if (!l || typeof l !== 'object') return
    if ((l.fields as Record<string, unknown> | undefined)?.inst_id !== id) return
    pendingLogs.push({ ...l, __seq: nextLogSeq++, time: fmtTime(l.ts) })
    scheduleLogFlush()
  })
  logLive.value = true
}
function stopLog() {
  flushLogs()
  unsubLog?.()
  unsubLog = null
  logLive.value = false
}
function startPkt() {
  if (unsubPkt || !props.entry) return
  const id = props.entry.inst_id
  if (semanticTrace.value) {
    // 语义日志面：行经 SSE log 帧到达（target=proto_trace），不在 packet 通道
    unsubPkt = rt.subscribe('log', (raw) => {
      const l = raw as { target?: string; message?: string; ts?: string; fields?: Record<string, unknown> } | null
      if (!l || typeof l !== 'object' || l.target !== SEMANTIC_TRACE_TARGET) return
      if (l.fields?.inst_id !== id) return
      pendingSem.push({ ...semanticRow({ ts: l.ts, message: l.message, fields: l.fields }), __seq: nextSemSeq++ })
      scheduleSemFlush()
    })
    return
  }
  unsubPkt = rt.subscribe('packet', (raw) => {
    const f = raw as { inst_id?: string; dir?: string; hex?: string; ts?: string; total_len?: number } | null
    if (!f || typeof f !== 'object' || f.inst_id !== id) return
    pendingPkts.push({ ...packetRow({ ts: f.ts, dir: f.dir, hex: f.hex, total_len: f.total_len }), __seq: nextPktSeq++ })
    schedulePktFlush()
  })
}
function stopPkt() {
  flushPkts()
  flushSem()
  unsubPkt?.()
  unsubPkt = null
}

async function loadStats() {
  if (!props.entry) return
  const seq = ++statsSeq
  const id = props.entry.inst_id
  statsError.value = ''
  try {
    const r = await fetchInstStats(id)
    if (seq !== statsSeq || props.entry?.inst_id !== id) return
    stats.value = Array.isArray(r) ? r[0] ?? null : r
  } catch (e) {
    if (seq !== statsSeq) return
    stats.value = null
    statsError.value = e instanceof Error ? e.message : '运行指标加载失败'
  }
}

async function loadLogs() {
  if (!props.entry) return
  const seq = ++logsSeq
  const id = props.entry.inst_id
  busy.value = true
  error.value = ''
  try {
    // CLOSE-1：单实例日志快照提高至 1000（页面只渲染最近 500 条），减少运行日志窗口截断
    const entries = await fetchRecentLogs(id, 1000)
    if (seq !== logsSeq || props.entry?.inst_id !== id) return
    logs.value = entries.map((e) => ({ ...e, __seq: nextLogSeq++, time: fmtTime(e.ts) }))
  } catch (e) {
    if (seq !== logsSeq) return
    error.value = e instanceof Error ? e.message : '日志加载失败'
  } finally {
    if (seq === logsSeq) busy.value = false
  }
}

async function loadPackets() {
  if (!props.entry) return
  const seq = ++pktSeq
  const id = props.entry.inst_id
  busy.value = true
  error.value = ''
  try {
    const entries = semanticTrace.value ? await fetchSemanticTrace(id) : await fetchPacketLogs(id)
    if (seq !== pktSeq || props.entry?.inst_id !== id) return
    if (semanticTrace.value) {
      semantics.value = entries.map((e) => ({ ...semanticRow({ ts: e.ts, message: e.message, fields: e.fields }), __seq: nextSemSeq++ }))
    } else {
      packets.value = entries.map((e) => ({ ...packetRow({ ts: e.ts, fields: e.fields, message: e.message }), __seq: nextPktSeq++ }))
    }
  } catch (e) {
    if (seq !== pktSeq) return
    error.value = e instanceof Error ? e.message : '报文加载失败'
  } finally {
    if (seq === pktSeq) busy.value = false
  }
}

// ── H 报文 trace 开关（POST/GET/DELETE /inst/trace） ──
const nowMs = ref(Date.now())
let clock: ReturnType<typeof setInterval> | null = null
let refreshedFor = 0
function startClock() {
  if (clock) return
  clock = setInterval(() => {
    nowMs.value = Date.now()
    const id = props.entry?.inst_id
    const d = id ? trace.deadlineOf(id) : undefined
    if (id && d && trace.isActive(id) && nowMs.value > d + 300 && refreshedFor !== d) {
      refreshedFor = d
      void trace.refresh()
    }
  }, 1000)
}
function stopClock() {
  if (clock) {
    clearInterval(clock)
    clock = null
  }
}
const entryId = computed(() => props.entry?.inst_id ?? '')
const traceState = computed(() =>
  props.entry ? traceSupport(roleOf(props.entry), props.entry.state, props.entry.trace_capable) : 'no-link',
)
/** 该实例的报文诊断面：semantic = 协议库自管传输，激活 trace 后给语义日志而非 hex。 */
const semanticTrace = computed(() => traceKindOf(props.entry?.trace_kind) === 'semantic')
const traceIsActive = computed(() => !!entryId.value && trace.isActive(entryId.value))
const traceRemaining = computed(() => traceRemainingSecs(trace.deadlineOf(entryId.value), nowMs.value))
const traceStatus = computed(() => traceStatusText(traceIsActive.value, traceRemaining.value))
const traceBadgeText = computed(() => {
  if (traceState.value === 'no-link') return '无链路'
  if (traceState.value === 'no-raw') return '无裸报文'
  if (traceState.value === 'not-running') return '实例未运行'
  return semanticTrace.value ? `语义日志 · ${traceStatus.value}` : traceStatus.value
})
const traceBusy = ref(false)
async function toggleTrace() {
  const id = entryId.value
  if (!id) return
  if (traceState.value !== 'ok') {
    const msg =
      traceState.value === 'no-link'
        ? '该实例无通讯链路，不支持报文 trace'
        : traceState.value === 'no-raw'
          ? `插件 ${props.entry?.app_code ?? ''} 未接入裸报文 trace，仅有运行日志`
          : '实例未运行：POST /api/v1/inst/trace 返回 404'
    showToast(msg, 'bad')
    return
  }
  traceBusy.value = true
  try {
    if (traceIsActive.value) {
      await trace.stop(id)
      showToast(`已提前关闭 ${id} 的报文 trace（DELETE /api/v1/inst/trace?inst_id=${id}）`)
    } else {
      await trace.activate(id, 60)
      nowMs.value = Date.now()
      refreshedFor = 0
      showToast(
        semanticTrace.value
          ? `已激活 ${id} 语义日志 60s（该插件由协议库自管传输，无裸报文；收发语义行进入「通讯报文」与「运行日志」）`
          : `已激活 ${id} 报文 trace 60s（POST /api/v1/inst/trace · 状态经 GET /inst/trace）`,
      )
      void loadPackets()
    }
  } catch (e) {
    showToast(e instanceof Error ? e.message : 'trace 操作失败', 'bad')
  } finally {
    traceBusy.value = false
  }
}

async function reload() {
  if (!props.entry) return
  busy.value = true
  try {
    await reloadInstance(props.entry.inst_id)
    showToast(`已重载实例 ${props.entry.inst_id}`)
  } catch (e) {
    showToast(`重载失败：${e instanceof Error ? e.message : '未知错误'}（非 Lua 实例需先停止再启动）`, 'bad')
  } finally {
    busy.value = false
  }
}

watch(
  () => [props.open, props.entry?.inst_id] as const,
  async ([open]) => {
    stopLog()
    stopPkt()
    if (!open) {
      // RV-11：关闭抽屉时停止 1Hz 倒计时/到期刷新定时器（此前被提前 return 不可达）
      stopClock()
      return
    }
    tab.value = 'overview'
    logs.value = []
    packets.value = []
    semantics.value = []
    stats.value = null
    statsError.value = ''
    error.value = ''
    logLvl.value = 'all'
    logQ.value = ''
    pktDir.value = 'all'
    pktQ.value = ''
    pktView.value = 'hex'
    refreshedFor = 0
    nowMs.value = Date.now()
    startClock()
    void trace.refresh()
    await loadStats()
  },
)

watch(tab, (t) => {
  // 日志：默认不推送（沿用 v1 语义）——只拉快照，用户点「订阅」后才追加 SSE log 帧
  if (t === 'logs') {
    if (logs.value.length === 0) void loadLogs()
  } else stopLog()
  if (t === 'packets') {
    startPkt()
    void trace.refresh()
    if (packets.value.length === 0 && semantics.value.length === 0) void loadPackets()
  } else stopPkt()
})

// RV-13：SSE 重连后补拉当前抽屉快照（断窗内增量恢复）
unsubReconnect = rt.onReconnect(() => {
  if (!props.open || !props.entry) return
  void loadStats()
  if (tab.value === 'logs') void loadLogs()
  if (tab.value === 'packets') void loadPackets()
})

onBeforeUnmount(() => {
  stopLog()
  stopPkt()
  stopClock()
  unsubReconnect?.()
  unsubReconnect = null
})

const healthRows = computed(() => {
  const h = stats.value?.health as Record<string, unknown> | null | undefined
  if (!h) return []
  const out: { k: string; v: string }[] = [
    { k: '健康状态', v: String(h.status ?? '—') },
    { k: '运行 tick', v: fmtInt(Number(h.tick_count ?? 0)) },
    { k: '连续失败', v: fmtInt(Number(h.fail_count ?? 0)) },
    { k: '最近活动', v: fmtTime(h.last_activity_ts as number | undefined) },
    { k: '最近耗时', v: h.last_activity_duration_ms !== undefined ? `${h.last_activity_duration_ms} ms` : '—' },
    { k: '最近错误', v: h.last_err === null || h.last_err === undefined || h.last_err === '' ? '—' : String(h.last_err) },
  ]
  const extra = (h.extra ?? {}) as Record<string, unknown>
  for (const [k, v] of Object.entries(extra)) {
    if (v !== null && typeof v === 'object') continue
    out.push({ k: `extra.${k}`, v: String(v) })
  }
  return out
})

const filteredLogs = computed(() => {
  const q = logQ.value.trim().toLowerCase()
  return logs.value.filter((l) => {
    const lv = (l.level ?? 'info').toLowerCase()
    if (logLvl.value !== 'all' && lv !== logLvl.value) return false
    return !q || `${l.target ?? ''} ${l.message ?? ''}`.toLowerCase().includes(q)
  })
})
/** 只渲染最近 500 条匹配，避免大快照拖慢抽屉。 */
const visibleLogs = computed(() => filteredLogs.value.slice(-500))

const filteredSemantics = computed(() => {
  const q = pktQ.value.trim().toLowerCase()
  return semantics.value.filter((r) => {
    if (pktDir.value !== 'all' && r.dir.toLowerCase() !== pktDir.value) return false
    return !q || `${r.text} ${r.ts}`.toLowerCase().includes(q)
  })
})

const filteredPackets = computed(() => {
  const q = pktQ.value.trim().toLowerCase()
  return packets.value.filter((p) => {
    if (pktDir.value !== 'all' && p.dir.toLowerCase() !== pktDir.value) return false
    return !q || `${p.hex} ${p.ascii} ${p.ts}`.toLowerCase().includes(q)
  })
})

</script>

<template>
  <Drawer
    :open="open"
    :title="entry ? `实例详情 · ${entry.inst_id}` : '实例详情'"
    :sub="entry ? entry.app_code : ''"
    icon="box"
    width="wider"
    @close="emit('close')"
  >
    <Tabs v-model="tab" :tabs="TABS" label="实例详情页签" />

    <div v-if="error" class="note warn" role="alert">{{ error }}</div>

    <section v-if="tab === 'overview' && entry">
      <div class="stat-list">
        <div><div class="k">实例 ID</div><div class="v mono">{{ entry.inst_id }}</div></div>
        <div><div class="k">插件</div><div class="v mono">{{ entry.app_code }}</div></div>
        <div><div class="k">宿主形态</div><div class="v">{{ entry.host_kind === 'external' ? '外部插件（bridge）' : '内置' }}</div></div>
        <div><div class="k">状态</div><div class="v">{{ entry.state }}</div></div>
        <div><div class="k">自动启动</div><div class="v">{{ entry.auto_start ? '是' : '否' }}</div></div>
        <div><div class="k">绑定设备</div><div class="v">{{ entry.devices?.length ?? 0 }} 台</div></div>
      </div>
      <div class="sec-title">运行指标 <span class="cell-sub">GET /inst/stats · health</span></div>
      <div v-if="statsError" class="note warn" role="alert">
        {{ statsError }}<Button size="sm" @click="loadStats()">重试</Button>
      </div>
      <div v-else-if="healthRows.length" class="stat-list">
        <div v-for="r in healthRows" :key="r.k"><div class="k">{{ r.k }}</div><div class="v mono">{{ r.v }}</div></div>
      </div>
      <p v-else class="cell-sub">暂无运行指标（实例未运行或 stats 尚未写入）。</p>
    </section>

    <section v-else-if="tab === 'devices'">
      <Table
        v-if="entry?.devices?.length"
        :columns="[{ key: 'devid', label: '设备' }, { key: 'bind', label: '绑定参数' }]"
        :rows="entry.devices.map((d) => ({ devid: d.devid, bind: JSON.stringify(d.bind ?? {}) }))"
        row-key="devid"
        empty-title="无绑定设备"
        empty-message=""
      >
        <template #cell-devid="{ value }"><span class="mono">{{ value }}</span></template>
        <template #cell-bind="{ value }"><span class="mono cell-sub">{{ value }}</span></template>
      </Table>
      <EmptyState v-else title="该实例无绑定设备" message="采集类实例在编辑抽屉中绑定设备" />
    </section>

    <section v-else-if="tab === 'logs'">
      <div class="toolbar">
        <button
          v-for="l in LEVELS"
          :key="l.value"
          type="button"
          class="chip"
          :aria-pressed="logLvl === l.value ? 'true' : 'false'"
          @click="logLvl = l.value"
        >
          {{ l.label }}
        </button>
        <input v-model="logQ" class="search" placeholder="搜索日志" aria-label="搜索日志" />
        <span class="spacer" />
        <Button size="sm" :variant="logLive ? 'danger' : 'default'" :icon="logLive ? 'pause' : 'radio'" @click="logLive ? stopLog() : startLog()">{{ logLive ? '停止订阅' : '订阅' }}</Button>
        <Button size="sm" icon="refresh" :disabled="busy" @click="loadLogs()">刷新</Button>
      </div>
      <div class="stream" style="max-height: 360px">
        <div v-for="l in visibleLogs" :key="l.__seq" class="log-row">
          <span class="ts">{{ l.time }}</span>
          <span :class="`lv ${(l.level ?? 'info').toLowerCase()}`">{{ (l.level ?? 'INFO').toUpperCase() }}</span>
          <span class="msg">{{ l.message }}</span>
        </div>
        <div v-if="filteredLogs.length === 0" class="muted-box" style="margin: 10px">{{ logs.length === 0 ? '该实例暂无日志（采集插件在连接/重连/周期心跳时上报；可点「订阅」接收实时日志）' : '无匹配日志' }}</div>
        <div v-else-if="filteredLogs.length > visibleLogs.length" class="cell-sub" style="margin: 6px 10px">仅显示最近 {{ visibleLogs.length }} 条匹配（共 {{ filteredLogs.length }} 条）</div>
      </div>
      <p class="cell-sub" style="margin-top: 6px">按实例精确过滤（GET /logs/recent?inst_id=，快照最多 1000 条，页面渲染最近 500 条）；订阅后追加 SSE log 帧（沿用 v1 语义）。</p>
    </section>

    <section v-else-if="tab === 'packets'">
      <div v-if="trace.error" class="note warn" role="alert">{{ trace.error }}<Button size="sm" @click="trace.refresh()">重试</Button></div>
      <div class="toolbar">
        <button
          v-for="d in DIRS"
          :key="d.value"
          type="button"
          class="chip"
          :aria-pressed="pktDir === d.value ? 'true' : 'false'"
          @click="pktDir = d.value"
        >
          {{ d.label }}
        </button>
        <input v-model="pktQ" class="search" :placeholder="semanticTrace ? '搜索语义日志' : (pktView === 'hex' ? '搜索 hex' : '搜索 ASCII')" aria-label="搜索报文" />
        <button
          v-for="v in VIEWS"
          :key="v.value"
          type="button"
          class="chip"
          :aria-pressed="pktView === v.value ? 'true' : 'false'"
          @click="pktView = v.value"
        >
          {{ v.label }}
        </button>
        <span class="spacer" />
        <Badge :tone="traceState === 'ok' ? (traceIsActive ? 'warn' : 'off') : 'off'">{{ traceBadgeText }}</Badge>
        <Button
          size="sm"
          :icon="traceIsActive ? 'x' : 'zap'"
          :variant="traceIsActive ? 'danger' : 'default'"
          :disabled="busy || traceBusy || traceState !== 'ok'"
          :title="traceState === 'ok' ? '' : traceState === 'not-running' ? '实例未运行：POST /api/v1/inst/trace 返回 404' : traceState === 'no-raw' ? '该插件未接入裸报文 trace，运行日志仍可用' : '非采集实例无收发报文链路'"
          @click="toggleTrace()"
        >
          {{ traceIsActive ? '提前关闭' : '激活 trace 60s' }}
        </Button>
      </div>
      <div class="table-wrap">
        <table v-if="semanticTrace">
          <thead><tr><th>向</th><th>内容（解码后的收发语义）</th><th>时间</th></tr></thead>
          <tbody>
            <tr v-for="r in filteredSemantics" :key="r.__seq">
              <td><Badge :tone="r.dir === 'TX' ? 'info' : r.dir === 'RX' ? 'ok' : 'off'">{{ r.dir }}</Badge></td>
              <td class="mono cell-sub">{{ r.text }}</td>
              <td class="cell-sub">{{ r.ts }}</td>
            </tr>
            <tr v-if="filteredSemantics.length === 0">
              <td colspan="3">
                <div class="muted-box">
                  {{ traceState === 'ok' ? '暂无语义日志（点「激活 trace 60s」后，60s 内的收发与链路事件逐条进入这里）' : '暂无语义日志' }}
                </div>
              </td>
            </tr>
          </tbody>
        </table>
        <table v-else>
          <thead><tr><th>向</th><th class="num">长</th><th>{{ pktView === 'hex' ? '报文（hex）' : '报文（ASCII）' }}</th><th>时间</th></tr></thead>
          <tbody>
            <tr v-for="p in filteredPackets" :key="p.__seq">
              <td><Badge :tone="p.dir === 'TX' ? 'info' : 'ok'">{{ p.dir }}</Badge></td>
              <td class="num">{{ p.len }} B</td>
              <td class="mono cell-sub pkt-cell" :title="pktView === 'hex' ? p.hex : p.ascii">{{ pktView === 'hex' ? p.hex : p.ascii }}</td>
              <td class="cell-sub">{{ p.ts }}</td>
            </tr>
            <tr v-if="filteredPackets.length === 0">
              <td colspan="4">
                <div class="muted-box">
                  {{ traceState === 'no-raw' ? `插件 ${entry?.app_code ?? ''} 未接入裸报文 trace，没有裸报文可显示；请在「运行日志」查看采集与连接日志` : traceState === 'ok' ? '暂无报文（点「激活 trace 60s」后 60s 内收发字节进入报文流）' : '暂无报文' }}
                </div>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
      <p class="cell-sub" style="margin-top: 6px">
        <template v-if="semanticTrace">
          该插件由协议库自管传输（拿不到裸字节），没有 hex 报文；激活 trace 后 60s 内，解码后的收发语义行（请求 / 响应 / 链路事件）逐条进入这里与「运行日志」。
          开关同报文 trace：POST /api/v1/inst/trace {inst_id,duration_secs:60}；补拉 GET /logs/recent?target=proto_trace&amp;inst_id=；只进内存 ring buffer，不落盘。
        </template>
        <template v-else>
          报文 trace 按实例激活：POST /api/v1/inst/trace {inst_id,duration_secs:60}；GET /inst/trace 返回当前 active 列表；DELETE /inst/trace?inst_id= 提前关闭；实例未运行 404。
          激活后订阅 SSE packet 或补拉 GET /logs/recent?target=io_trace&amp;inst_id=；trace 只进内存 ring buffer（2000 条/实例），不落盘。
        </template>
      </p>
    </section>

    <template #footer>
      <Button @click="emit('close')">关闭</Button>
      <Button icon="refresh" :disabled="busy" @click="reload()">重载实例</Button>
    </template>
  </Drawer>
  <Toast :show="toast.show" :message="toast.message" :tone="toast.tone" />
</template>
