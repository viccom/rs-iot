<script setup lang="ts">
// 历史数据面板（AUV2-T7；FIX3）：设备+多变量+范围（预设/自定义起止）+聚合+间隔 → /history/batch → 趋势图/表格 + 质量标记。
import { computed, ref, watch } from 'vue'
import Button from '../../ui/Button.vue'
import Chip from '../../ui/Chip.vue'
import Segmented from '../../ui/Segmented.vue'
import EmptyState from '../../ui/EmptyState.vue'
import Tag from '../../ui/Tag.vue'
import Badge from '../../ui/Badge.vue'
import TrendChart, { type Series } from './TrendChart.vue'
import { fetchHistoryStats, type HistoryBatchResult, type HistoryStats } from '../../../api/data'
import { useDataStore } from '../../../stores/data'
import {
  AGGS_LIST,
  INTERVALS,
  RANGES,
  buildHistoryQueries,
  clampInterval,
  isHistoryTruncated,
  numericValue,
  parseDateTimeLocal,
  resolveWindow,
  splitByUnits,
  splitQuality,
  toDateTimeLocal,
  type Agg,
  type RangePreset,
} from '../../../lib/dataModel'
import { fmtInt, fmtTime, fmtValue } from '../../../lib/format'

export interface HistoryGateProp {
  available: boolean
  label: string
  note: string
}

const props = defineProps<{ initialDev?: string; initialVars?: string[]; gate?: HistoryGateProp }>()
const gate = computed<HistoryGateProp>(() => props.gate ?? { available: true, label: '历史存储已启用', note: '' })
const store = useDataStore()

const devid = ref(props.initialDev || '')
const vars = ref<string[]>(props.initialVars ?? [])
const range = ref<RangePreset | 'custom'>('1h')
const customStart = ref('')
const customEnd = ref('')
const agg = ref<Agg>('raw')
const interval = ref(300)
const mode = ref('chart')
const hidden = ref<string[]>([])
const note = ref('')
const resultSub = ref('')
const statsBusy = ref(false)
const statsRows = ref<{ tag: string; label: string; stats?: HistoryStats; error?: string }[]>([])
/** RV-10：查询序号（连续点击/切设备时丢弃过期响应）。 */
let runSeq = 0

/** RV-15：切换设备清理旧变量/统计/结果，避免跨设备残留。 */
function resetForDevice(nextVars: string[] = []) {
  runSeq += 1
  vars.value = nextVars
  statsRows.value = []
  statsBusy.value = false
  hidden.value = []
  note.value = ''
  resultSub.value = ''
  store.clearHistory()
}
function onDeviceSelect() {
  resetForDevice([])
}

// 预设范围 → 回填自定义起止输入；手动改时间 → range 切 'custom'
watch(
  range,
  (r) => {
    if (r === 'custom') return
    const w = resolveWindow(r)
    customStart.value = toDateTimeLocal(w.start)
    customEnd.value = toDateTimeLocal(w.end)
  },
  { immediate: true },
)

function onCustomTime() {
  range.value = 'custom'
}

watch(
  () => [props.initialDev, props.initialVars] as const,
  ([d, v]) => {
    if (d && d !== devid.value) {
      devid.value = d
      resetForDevice(v?.length ? [...v] : [])
    } else if (v?.length) {
      // RV：同一设备再次从抽屉带入变量时重置旧结果/统计，避免旧查询残留
      resetForDevice([...v])
    }
  },
)

watch(
  () => store.summary.length,
  () => {
    if (!devid.value && store.summary.length) devid.value = store.summary[0].devid
  },
  { immediate: true },
)

/**
 * 当前设备的可选变量：/tags effective 的模型点位 + 已选变量。
 * 设备抽屉还可勾选脚本派生点（只出现在实时 cells、不在 /tags 生效点表）——
 * 若不并入 vars，跳转历史页后这些已选变量会从 chip 列表消失（用户误以为只带过来 1 个变量）。
 */
const availableVars = computed(() => {
  const prefix = `${devid.value}.`
  const names = new Set<string>()
  for (const k of Object.keys(store.tags)) if (k.startsWith(prefix)) names.add(k.slice(prefix.length))
  for (const v of vars.value) names.add(v)
  return [...names].sort()
})

/** 是否在生效点表 /tags 中（历史白名单只归档 effective 点表里 history=true 的点位；脚本派生点默认不归档）。 */
function inEffectiveTags(v: string): boolean {
  return !!store.tags[`${devid.value}.${v}`]
}

/** 变量 chip 显示描述（无描述退回字段名）；标题提示字段名。 */
function varLabel(v: string): string {
  const t = store.tags[`${devid.value}.${v}`]
  return typeof t?.desc === 'string' && t.desc ? t.desc : v
}

/** 设备下拉：devid · 模型名（从 devreg/models 派生）。 */
function devLabel(d: string): string {
  const entry = store.devreg[d]
  const modelId = entry?.model ?? ''
  const m = modelId ? store.models[modelId] ?? Object.values(store.models).find((x) => x.model_id === modelId) : undefined
  return m?.name ? `${d} · ${m.name}` : d
}

function toggleVar(v: string) {
  vars.value = vars.value.includes(v) ? vars.value.filter((x) => x !== v) : [...vars.value, v]
}

const series = computed<Series[]>(() =>
  store.historyResults.map((r) => {
    const unit = (store.tags[`${r.dev_id}.${r.tag}`] as { unit?: string | null } | undefined)?.unit ?? undefined
    return { name: r.tag, unit: unit ?? undefined, points: r.points ?? [] }
  }),
)

/**
 * 表格只展示按时间最早的前 N 行：各序列通常已按 ts 升序，用多路归并边取边停，
 * 避免 14×10k 点时先建全量 Map 再全排序（历史表格只需要 200 行）。
 * 若后端返回未排序数据，退回全量 Map + sort 的原实现。
 */
function firstTableRows(results: HistoryBatchResult[], limit = 200): Record<string, unknown>[] {
  const sorted = results.every((r) =>
    (r.points ?? []).every((p, i, arr) => i === 0 || p.ts >= arr[i - 1].ts),
  )
  if (!sorted) {
    const map = new Map<number, Record<string, unknown>>()
    for (const r of results) {
      for (const p of r.points ?? []) {
        const row = map.get(p.ts) ?? { ts: p.ts, time: fmtTime(p.ts) }
        const q = splitQuality(p.quality)
        row[r.tag] = `${p.value}${q.quality === 'good' ? '' : ` ⚠ ${q.reason || q.quality}`}`
        map.set(p.ts, row)
      }
    }
    return [...map.values()].sort((a, b) => Number(a.ts) - Number(b.ts)).slice(0, limit)
  }
  const idx = results.map(() => 0)
  const rows: Record<string, unknown>[] = []
  while (rows.length < limit) {
    let minTs = Infinity
    for (let i = 0; i < results.length; i++) {
      const p = results[i].points?.[idx[i]]
      if (p && p.ts < minTs) minTs = p.ts
    }
    if (!Number.isFinite(minTs)) break
    const row: Record<string, unknown> = { ts: minTs, time: fmtTime(minTs) }
    for (let i = 0; i < results.length; i++) {
      while (results[i].points?.[idx[i]]?.ts === minTs) {
        const p = results[i].points![idx[i]++]
        const q = splitQuality(p.quality)
        row[results[i].tag] = `${p.value}${q.quality === 'good' ? '' : ` ⚠ ${q.reason || q.quality}`}`
      }
    }
    rows.push(row)
  }
  return rows
}

const tableRows = computed(() => firstTableRows(store.historyResults, 200))

const tableColumns = computed<{ key: string; label: string; numeric?: boolean }[]>(() => [
  { key: 'time', label: '时间' },
  ...store.historyResults.map((r) => ({ key: r.tag, label: r.tag, numeric: true })),
])

async function run() {
  if (!gate.value.available) {
    note.value = gate.value.note
    return
  }
  if (!devid.value || vars.value.length === 0) {
    note.value = '先选择设备与至少一个变量'
    return
  }
  let w: { start: number; end: number }
  if (range.value === 'custom') {
    const s = parseDateTimeLocal(customStart.value)
    const e = parseDateTimeLocal(customEnd.value)
    if (s === null || e === null || e <= s) {
      note.value = '自定义时间非法：需填写开始与结束时间，且结束晚于开始'
      return
    }
    w = { start: s, end: e }
  } else {
    w = resolveWindow(range.value)
  }
  const c = clampInterval(w.start, w.end, interval.value)
  if (c.clamped) note.value = `间隔已按后端护栏放大到 ${c.interval}s（桶数上限 100000）`
  else note.value = ''
  const devId = devid.value
  const statVars = [...vars.value]
  const seq = ++runSeq
  // RV-30：历史窗口统计与 batch 并行（stats 只依赖窗口参数）
  statsBusy.value = true
  statsRows.value = []
  const statsPromise = Promise.all(
    statVars.map(async (tag) => {
      const label = varLabel(tag)
      try {
        const r = await fetchHistoryStats(devId, tag, w.start, w.end)
        return { tag, label, stats: r?.stats }
      } catch (e) {
        return { tag, label, error: e instanceof Error ? e.message : '统计失败' }
      }
    }),
  ).then((rows) => {
    if (seq === runSeq) {
      statsRows.value = rows
      statsBusy.value = false
    }
  })
  await store.runHistory(buildHistoryQueries(devId, statVars, { ...w, agg: agg.value, interval: c.interval, limit: 10000 }))
  if (seq !== runSeq) return // RV-10：期间切设备/重新查询 → 丢弃
  await statsPromise
  if (seq !== runSeq) return
  if (store.historyError) {
    // RV-12/15：查询失败不写「查询完成」成功文案
    note.value = `查询失败：${store.historyError}`
    resultSub.value = '查询失败'
    return
  }
  const total = store.historyResults.reduce((n, r) => n + (r.points?.length ?? 0), 0)
  if (isHistoryTruncated(store.historyResults, 10000)) {
    // RV-15：raw limit 取最旧 n 点，命中上限时提示窗口后半段未返回
    note.value = `注意：结果达到 limit=10000（后端取时间最旧 n 点），窗口后半段未返回；请缩小时间范围或改用聚合（avg/max 等）`
  } else {
    note.value = note.value || `查询完成：${store.historyResults.length} 个序列 · ${total} 点`
  }
  // 空序列说明：脚本派生点（不在 /tags 生效点表）默认不进入历史归档，避免误以为「只查回 1 个变量」
  const emptyTags = store.historyResults.filter((r) => (r.points?.length ?? 0) === 0).map((r) => r.tag)
  if (emptyTags.length) {
    note.value += `；${emptyTags.length} 个变量无历史归档：${emptyTags.join('、')}（历史仅归档有效点表中 history=true 的点位；脚本派生点需先建入设备模型点表才会入历史）`
  }
  const aggLabel = AGGS_LIST.find((a) => a.value === agg.value)?.label ?? agg.value
  const intLabel = agg.value === 'raw' ? '原始点' : INTERVALS.find((i) => i.value === c.interval)?.label ?? `${c.interval}s`
  const hm = (t: string) => t.slice(11)
  resultSub.value = `${devid.value} · ${hm(toDateTimeLocal(w.start))} → ${hm(toDateTimeLocal(w.end))} · ${aggLabel} / ${intLabel} · ${fmtInt(total)} 桶 · ${store.historyResults.length} 个序列`
}

/** 单位超出 2 种的序列不绘出：图例半透明 + 说明列名（原型 hist-chart-note）。 */
const split = computed(() => splitByUnits(series.value, hidden.value))
const skippedNames = computed(() => split.value.skipped.map((s) => s.name))
function isSkipped(name: string): boolean {
  return skippedNames.value.includes(name)
}
const axisNote = computed(() => {
  const [l, r] = split.value.units
  const name = (u: string | undefined) => (u === undefined || u === '' ? '无量纲' : u)
  return r === undefined ? `单轴 ${name(l)}` : `左轴 ${name(l)} · 右轴 ${name(r)}`
})

function unitOf(tag: string): string {
  const u = store.tags[`${devid.value}.${tag}`]?.unit
  return typeof u === 'string' ? u : ''
}
function qualityClass(q: string | undefined | null): string {
  if (!q || q === 'good') return 'q-good'
  return q.startsWith('bad') ? 'q-bad' : 'q-uncertain'
}

function toggleLegend(name: string) {
  hidden.value = hidden.value.includes(name) ? hidden.value.filter((x) => x !== name) : [...hidden.value, name]
}

function exportCsv() {
  const header = ['ts', ...store.historyResults.map((r) => r.tag)].join(',')
  const lines = [header]
  const map = new Map<number, Record<string, unknown>>()
  for (const r of store.historyResults) for (const p of r.points ?? []) {
    const row = map.get(p.ts) ?? { ts: p.ts }
    row[r.tag] = numericValue(p.value) ?? ''
    map.set(p.ts, row)
  }
  for (const ts of [...map.keys()].sort((a, b) => a - b)) {
    const row = map.get(ts)!
    lines.push([ts, ...store.historyResults.map((r) => row[r.tag] ?? '')].join(','))
  }
  const blob = new Blob([lines.join('\n')], { type: 'text/csv' })
  const a = document.createElement('a')
  a.href = URL.createObjectURL(blob)
  a.download = `history-${devid.value}.csv`
  a.click()
  URL.revokeObjectURL(a.href)
}
</script>

<template>
  <div class="card">
    <div class="card-b">
      <div class="toolbar" style="margin-bottom: 10px">
        <select v-model="devid" class="mini-select" aria-label="设备" @change="onDeviceSelect">
          <option v-for="d in store.summary" :key="d.devid" :value="d.devid">{{ devLabel(d.devid) }}</option>
        </select>
        <span class="cell-sub">变量</span>
        <span class="chips">
          <Chip
            v-for="v in availableVars"
            :key="v"
            :pressed="vars.includes(v)"
            :title="inEffectiveTags(v) ? v : `${v} · 不在生效点表 /tags（脚本派生点默认不归档历史）`"
            @click="toggleVar(v)"
          >{{ varLabel(v) }}<span v-if="!inEffectiveTags(v)" class="cell-sub"> · 派生</span></Chip>
        </span>
        <span class="spacer" />
        <span class="tag" :class="{ managed: gate.available }">{{ gate.label }}</span>
      </div>
      <p v-if="!gate.available" class="note warn" role="alert">{{ gate.note }}（历史查询已禁用）</p>
      <div class="toolbar" style="margin: 0">
        <Chip v-for="r in RANGES" :key="r.value" :pressed="range === r.value" @click="range = r.value">{{ r.label }}</Chip>
        <input
          v-model="customStart"
          class="input"
          type="datetime-local"
          style="width: 190px"
          aria-label="开始时间"
          @change="onCustomTime"
        />
        <span class="cell-sub">→</span>
        <input
          v-model="customEnd"
          class="input"
          type="datetime-local"
          style="width: 190px"
          aria-label="结束时间"
          @change="onCustomTime"
        />
        <select v-model="agg" class="mini-select" aria-label="聚合">
          <option v-for="a in AGGS_LIST" :key="a.value" :value="a.value">{{ a.label }}</option>
        </select>
        <select v-model.number="interval" class="mini-select" aria-label="间隔" :disabled="agg === 'raw'">
          <option v-for="i in INTERVALS" :key="i.value" :value="i.value">{{ i.label }}</option>
        </select>
        <Button variant="primary" icon="search" :disabled="store.historyBusy || !gate.available" @click="run()">{{ store.historyBusy ? '查询中…' : '查询' }}</Button>
      </div>
      <p v-if="note" class="cell-sub" style="margin-top: 8px">{{ note }}</p>
    </div>
  </div>

  <div v-if="(statsRows.length || statsBusy) && !store.historyError" class="card" style="margin-top: 12px">
    <div class="card-h">
      窗口统计
      <span class="sub">GET /api/v1/history/stats?dev_id=&amp;tag=&amp;start=&amp;end= → {count,truncated,last,last_ts,last_quality,avg,min,max,sum}</span>
    </div>
    <div v-if="statsBusy" class="card-b cell-sub">统计中…</div>
    <div v-else class="table-wrap">
      <table>
        <thead>
          <tr>
            <th>变量</th><th class="num">count</th><th class="num">last</th><th>last_ts · 质量</th>
            <th class="num">avg</th><th class="num">min</th><th class="num">max</th><th class="num">sum</th><th>truncated</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="r in statsRows" :key="r.tag">
            <td><Tag>{{ r.tag }}</Tag> <span class="cell-sub">{{ r.label }}</span></td>
            <template v-if="r.stats">
              <td class="num">{{ fmtInt(r.stats.count) }}</td>
              <td class="num mono">{{ fmtValue(r.stats.last) }} <span class="cell-sub">{{ unitOf(r.tag) }}</span></td>
              <td class="mono cell-sub">{{ fmtTime(r.stats.last_ts) }} · <span :class="qualityClass(r.stats.last_quality)">{{ r.stats.last_quality || 'good' }}</span></td>
              <td class="num mono">{{ fmtValue(r.stats.avg) }}</td>
              <td class="num mono">{{ fmtValue(r.stats.min) }}</td>
              <td class="num mono">{{ fmtValue(r.stats.max) }}</td>
              <td class="num mono">{{ fmtValue(r.stats.sum) }}</td>
              <td><Badge :tone="r.stats.truncated ? 'warn' : 'off'">{{ r.stats.truncated ? 'true' : 'false' }}</Badge></td>
            </template>
            <td v-else colspan="8" class="cell-sub text-danger">{{ r.error }}</td>
          </tr>
        </tbody>
      </table>
    </div>
    <div class="card-b">
      <div class="cell-sub">每序列独立调用 stats（dev_id / tag / start / end 全必填，缺一 400）；truncated=true 表示窗口点数超过统计上限，avg/min/max/sum 按截断后子集计算；last_quality 给最后一点质量（good / uncertain / bad:…）。与图表使用同一查询窗口。</div>
    </div>
  </div>

  <div class="card" style="margin-top: 12px">
    <div class="card-h">
      结果
      <span class="sub">{{ resultSub || `${store.historyResults.length} 个序列` }}</span>
      <span class="right">
        <Segmented v-model="mode" :options="[{ value: 'chart', label: '趋势图' }, { value: 'table', label: '表格' }]" label="结果视图" />
        <Button size="sm" icon="download" @click="exportCsv()">导出</Button>
      </span>
    </div>
    <div v-if="store.historyError" class="card-b"><p class="note warn">{{ store.historyError }}</p></div>
    <div v-else-if="store.historyResults.length === 0" class="card-b">
      <EmptyState title="尚无查询结果" message="选择设备与变量后点「查询」；历史存储未启用或窗口无归档时为空" />
    </div>
    <div v-else-if="mode === 'chart'" class="card-b">
      <div class="chips" style="margin-bottom: 10px">
        <button
          v-for="(s, i) in series"
          :key="s.name"
          type="button"
          class="legend-chip"
          :aria-pressed="hidden.includes(s.name) ? 'false' : 'true'"
          :style="{ opacity: isSkipped(s.name) && !hidden.includes(s.name) ? 0.45 : 1 }"
          :title="isSkipped(s.name) ? '单位超出 2 种，本图未绘出' : ''"
          @click="toggleLegend(s.name)"
        >
          <span class="dot" :style="{ background: `var(--iot-chart-${(i % 5) + 1})` }" />{{ s.name }}<span v-if="s.unit" class="cell-sub"> · {{ s.unit }}</span>
        </button>
      </div>
      <TrendChart :series="series" :hidden="hidden" :height="280" />
      <p class="cell-sub" style="margin-top: 6px" data-testid="hist-chart-note">
        {{ axisNote }} · 点击图例显隐 · 坏质量点以红圈标注
        <b v-if="skippedNames.length">· {{ skippedNames.length }} 个变量单位超出 2 种，未绘出：{{ skippedNames.join('、') }}</b>
      </p>
    </div>
    <div v-else class="card-b">
      <div class="table-wrap">
        <table>
          <thead><tr><th v-for="c in tableColumns" :key="c.key" :class="{ num: c.numeric }">{{ c.label }}</th></tr></thead>
          <tbody>
            <tr v-for="row in tableRows" :key="String(row.ts)">
              <td v-for="c in tableColumns" :key="c.key" :class="{ num: c.numeric }">{{ row[c.key] ?? '—' }}</td>
            </tr>
          </tbody>
        </table>
      </div>
      <p class="cell-sub" style="margin-top: 8px">显示前 200 行 · 非 good 点以 ⚠ + 原因标注（缺失 = good）</p>
    </div>
  </div>
</template>
