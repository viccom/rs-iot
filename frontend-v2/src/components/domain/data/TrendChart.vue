<script setup lang="ts">
// 趋势图（AUV2-T7；FIX1/A4）：纯内联 SVG，多序列按单位分左右轴（仅前两种单位入图，其余跳过由父级提示）；坏质量点红圈；零图表库。
import { computed } from 'vue'
import { downsamplePoints, minMax, numericValue, splitByUnits, splitQuality, type HistoryPoint } from '../../../lib/dataModel'

export interface Series {
  name: string
  unit?: string
  points: HistoryPoint[]
}

type Axis = { min: number; max: number; empty: boolean }
type PathRow = { name: string; color: string; d: string; bad: { cx: number; cy: number }[] }

const props = withDefaults(
  defineProps<{ series: Series[]; hidden?: string[]; height?: number }>(),
  { hidden: () => [], height: 260 },
)

const W = 820
const PAD = { l: 46, r: 46, t: 14, b: 26 }
/** 每序列绘图点上限：原始 10k 点/序列会生成巨大 SVG path 并阻塞主线程。 */
const MAX_PLOT_POINTS = 2000

const split = computed(() => splitByUnits(props.series, props.hidden))
/** 入图序列：仅前两种单位；其余进 split.skipped（父级在图例/说明中标注「未绘出」）。 */
const visible = computed(() => split.value.plotted)
const units = computed(() => split.value.units)

const tsRange = computed(() => {
  let min = Infinity
  let max = -Infinity
  for (const s of visible.value) for (const p of s.points) {
    if (p.ts < min) min = p.ts
    if (p.ts > max) max = p.ts
  }
  if (!Number.isFinite(min) || max <= min) return null
  return { min, max }
})

function axisFor(unit: string): Axis {
  const vals: number[] = []
  for (const s of visible.value) {
    if (!units.value.includes(unit)) return { min: 0, max: 1, empty: true }
    if ((s.unit || '') !== unit) continue
    for (const p of s.points) {
      const v = numericValue(p.value)
      if (v !== null) vals.push(v)
    }
  }
  if (vals.length === 0) return { min: 0, max: 1, empty: true }
  const range = minMax(vals)
  if (!range) return { min: 0, max: 1, empty: true }
  return { min: range.min, max: range.max === range.min ? range.min + 1 : range.max, empty: false }
}

const x = (ts: number) => {
  const r = tsRange.value!
  return PAD.l + ((ts - r.min) / (r.max - r.min)) * (W - PAD.l - PAD.r)
}
const y = (v: number, unit: string, axesValue: Axis[]) => {
  // visible 只含前两种单位的序列，indexOf 必命中；不再把未知单位静默映射到左轴。
  const idx = units.value.indexOf(unit)
  const a = axesValue[idx] ?? { min: 0, max: 1, empty: true }
  const h = props.height - PAD.t - PAD.b
  return PAD.t + (1 - (v - a.min) / (a.max - a.min)) * h
}

/**
 * 渲染管线（轴 + 路径）合成一个 computed，整体 try/catch：
 * 单个 computed 保证异常只被捕获一次、错误信息不会被另一次求值清掉；
 * computed 内不写外部 ref（保持纯函数）。
 */
const chart = computed<{ axes: Axis[]; paths: PathRow[]; error: string }>(() => {
  if (!tsRange.value) return { axes: [], paths: [], error: '' }
  try {
    const axesValue = units.value.map(axisFor)
    const pathRows = visible.value.map((s, i) => {
      const pts: string[] = []
      const bad: { cx: number; cy: number }[] = []
      for (const p of downsamplePoints(s.points, MAX_PLOT_POINTS)) {
        const v = numericValue(p.value)
        if (v === null) continue
        const px = x(p.ts)
        const py = y(v, s.unit || '', axesValue)
        pts.push(`${pts.length === 0 ? 'M' : 'L'}${px.toFixed(1)} ${py.toFixed(1)}`)
        const q = splitQuality(p.quality)
        if (q.quality !== 'good') bad.push({ cx: px, cy: py })
      }
      return { name: s.name, color: `var(--iot-chart-${(i % 5) + 1})`, d: pts.join(' '), bad }
    })
    return { axes: axesValue, paths: pathRows, error: '' }
  } catch (e) {
    return { axes: [], paths: [], error: e instanceof Error ? e.message : String(e) }
  }
})
const axes = computed(() => chart.value.axes)
const paths = computed(() => chart.value.paths)
const chartError = computed(() => chart.value.error)

/** 只对真正入图（plotted）的序列判断是否降采样，与 paths 绘制口径一致。 */
const downsampled = computed(() => visible.value.some((s) => s.points.length > MAX_PLOT_POINTS))

const gridLines = computed(() => {
  const h = props.height - PAD.t - PAD.b
  return [0, 0.5, 1].map((f) => PAD.t + f * h)
})

function fmtTs(ts: number) {
  const d = new Date(ts * 1000)
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`
}
</script>

<template>
  <div v-if="chartError" class="note warn" role="alert">趋势图渲染失败：{{ chartError }}</div>
  <div v-else-if="!tsRange" class="rt-hist-empty">无数据：调整时间范围或确认序列已归档</div>
  <svg v-else :viewBox="`0 0 ${W} ${height}`" :style="{ height: `${height}px` }" role="img" aria-label="历史趋势图">
    <line v-for="(gy, i) in gridLines" :key="i" :x1="PAD.l" :x2="W - PAD.r" :y1="gy" :y2="gy" stroke="var(--iot-border)" stroke-width="1" />
    <text :x="4" :y="gridLines[0]" fill="var(--iot-muted)" font-size="10">{{ axes[0]?.max.toFixed?.(1) }}</text>
    <text :x="4" :y="gridLines[2]" fill="var(--iot-muted)" font-size="10">{{ axes[0]?.min.toFixed?.(1) }}</text>
    <text v-if="axes[1] && !axes[1].empty" :x="W - PAD.r + 4" :y="gridLines[0]" fill="var(--iot-muted)" font-size="10">{{ axes[1].max.toFixed(1) }}</text>
    <text v-if="axes[1] && !axes[1].empty" :x="W - PAD.r + 4" :y="gridLines[2]" fill="var(--iot-muted)" font-size="10">{{ axes[1].min.toFixed(1) }}</text>
    <text :x="PAD.l" :y="height - 8" fill="var(--iot-muted)" font-size="10">{{ fmtTs(tsRange.min) }}</text>
    <text :x="W - PAD.r - 24" :y="height - 8" fill="var(--iot-muted)" font-size="10">{{ fmtTs(tsRange.max) }}</text>
    <g v-for="p in paths" :key="p.name">
      <path :d="p.d" fill="none" :stroke="p.color" stroke-width="1.6" />
      <circle v-for="(b, i) in p.bad" :key="i" :cx="b.cx" :cy="b.cy" r="3.2" fill="none" stroke="var(--iot-danger)" stroke-width="1.5" />
    </g>
  </svg>
  <p v-if="downsampled && !chartError" class="cell-sub" style="margin-top: 4px">
    数据量较大，图表已降采样展示（每序列最多 2,000 点；统计仍按原始点计算）
  </p>
</template>
