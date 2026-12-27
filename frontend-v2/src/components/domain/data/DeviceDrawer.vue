<script setup lang="ts">
// 设备抽屉（AUV2-T7；FIX3）：头部元信息（模型/归属/点位/最近更新/告警）+ 实时表（描述/单位/派生标记/写后闪烁）+ 行内下置 + 单点历史 + 多选带入历史页。
import { computed, markRaw, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import Drawer from '../../ui/Drawer.vue'
import Button from '../../ui/Button.vue'
import Search from '../../ui/Search.vue'
import EmptyState from '../../ui/EmptyState.vue'
import Skeleton from '../../ui/Skeleton.vue'
import TrendChart, { type Series } from './TrendChart.vue'
import { useDataStore } from '../../../stores/data'
import { isWritable, qualityView, numericValue, type HistoryPoint } from '../../../lib/dataModel'
import { parseWriteValue } from '../../../lib/controlModel'
import { useRealtimeStore } from '../../../stores/realtime'
import type { RtdataFrame } from '../../../lib/realtimeModel'
import { fmtAgo, fmtInt, fmtValue } from '../../../lib/format'
import { useNow } from '../../../lib/now'

interface DrawerMeta {
  inst: string
  modelId: string
  modelName: string
  protocol: string
  managed: boolean
}

const props = defineProps<{
  open: boolean
  devid: string
  device?: { points: number; last_ts?: number; online: boolean } | null
  meta?: DrawerMeta | null
  alarmCount?: number
}>()
const devicePoints = computed(() => props.device?.points ?? 0)
/** 30s ticker：刷新抽屉「最近更新」相对时间。 */
const now = useNow(30_000)
const emit = defineEmits<{ close: []; viewHistory: [payload: { devid: string; vars: string[] }] }>()

const store = useDataStore()
const rt = useRealtimeStore()
let unsubRt: (() => void) | null = null
// 抽屉打开期间订阅 SSE rtdata 帧 → 当前设备 cells 实时刷新（FIX2）
watch(
  () => props.open,
  (open) => {
    unsubRt?.()
    unsubRt = null
    if (open) unsubRt = rt.subscribe('rtdata', (raw) => store.applyRtFrame(raw as RtdataFrame))
  },
  { immediate: true },
)
onBeforeUnmount(() => unsubRt?.())
const q = ref('')
const derivedOnly = ref(false)
const selected = ref<Set<string>>(new Set())
const panel = ref<{ kind: 'write' | 'hist'; field: string } | null>(null)
const writeValue = ref('')
const ack = ref(true)
const writeBusy = ref(false)
const writeResult = ref<{ ok: boolean; text: string } | null>(null)
const flash = ref<string | null>(null)
const histBusy = ref(false)
// shallowRef：行内历史可回 10000+ 点，避免整数组被深度代理（与 store.historyResults 同口径）。
const histPoints = shallowRef<HistoryPoint[]>([])
const histMeta = ref('')
const loadError = ref('')
/** 明细快照加载中（切设备时清空旧 cells，避免旧设备字段残留/串台）。 */
const detailLoading = ref(false)
/** RV-12：详情加载请求序号（防陈旧响应）。 */
let loadSeq = 0
/** RV-27：写后闪烁定时器句柄（卸载/重开时清理）。 */
let flashTimer: ReturnType<typeof setTimeout> | null = null

/** 静态列信息缓存：仅当设备切换或该字段的 tags 条目变化时失效（不用对象身份，避免每次 load() 击穿）。 */
interface FieldMeta {
  desc: string
  unit: string
  writable: boolean
  derived: boolean
}
const metaCache = new Map<string, FieldMeta & { sig: string }>()
let metaDevid = ''
function metaOf(field: string): FieldMeta {
  if (metaDevid !== props.devid) {
    metaCache.clear()
    metaDevid = props.devid
  }
  const t = store.tags[`${props.devid}.${field}`]
  // 以该字段 tags 条目的内容签名做失效判据：内容不变时（哪怕 tags 对象被整体替换）不重算。
  const sig = t ? `${t.rw ?? ''}|${t.desc ?? ''}|${t.unit ?? ''}` : 'none'
  const hit = metaCache.get(field)
  if (hit && hit.sig === sig) return hit
  const m: FieldMeta = {
    desc: typeof t?.desc === 'string' ? t.desc : '',
    unit: typeof t?.unit === 'string' ? t.unit : '',
    writable: isWritable(store.tags, props.devid, field),
    derived: !t,
  }
  metaCache.set(field, { ...m, sig })
  return m
}

/** 字段排序缓存：rtdata 每帧只重算值/质量，不重排全字段。 */
let orderDevid = ''
let orderKeys = new Set<string>()
let orderFields: string[] = []

const rows = computed(() => {
  const keys = Object.keys(store.cells)
  if (orderDevid !== props.devid || keys.length !== orderFields.length || keys.some((k) => !orderKeys.has(k))) {
    orderDevid = props.devid
    orderFields = [...keys].sort((a, b) => a.localeCompare(b))
    orderKeys = new Set(orderFields)
  }
  const qLower = q.value.toLowerCase()
  const out: {
    field: string
    desc: string
    unit: string
    value: string
    ts: string
    quality: string
    writable: boolean
    bool: boolean
    derived: boolean
  }[] = []
  for (const field of orderFields) {
    const c = store.cells[field]
    if (!c) continue
    const m = metaOf(field)
    if (derivedOnly.value && !m.derived) continue
    if (qLower && !field.toLowerCase().includes(qLower)) continue
    out.push({
      field,
      desc: m.desc,
      unit: m.unit,
      value: fmtValue(c.value),
      ts: c.localTime,
      quality: qualityView(c.quality, c.reason),
      writable: m.writable,
      bool: typeof c.value === 'boolean' || c.value === 'true' || c.value === 'false',
      derived: m.derived,
    })
  }
  return out
})

const allSelected = computed(() => rows.value.length > 0 && rows.value.every((r) => selected.value.has(r.field)))

function toggleAll() {
  selected.value = allSelected.value ? new Set() : new Set(rows.value.map((r) => r.field))
}
function toggle(field: string) {
  const s = new Set(selected.value)
  if (s.has(field)) s.delete(field)
  else s.add(field)
  selected.value = s
}

watch(
  () => [props.open, props.devid] as const,
  async ([open, devid]) => {
    if (!open) return
    const seq = ++loadSeq
    q.value = ''
    derivedOnly.value = false
    selected.value = new Set()
    panel.value = null
    writeResult.value = null
    loadError.value = ''
    histMeta.value = ''
    detailLoading.value = true
    try {
      await store.loadDevice(devid)
    } catch (e) {
      if (seq !== loadSeq) return
      loadError.value = e instanceof Error ? e.message : '设备明细加载失败'
    } finally {
      if (seq === loadSeq) detailLoading.value = false
    }
  },
)

async function refreshDevice() {
  const seq = ++loadSeq
  loadError.value = ''
  detailLoading.value = true
  try {
    await store.loadDevice(props.devid)
  } catch (e) {
    if (seq !== loadSeq) return
    loadError.value = e instanceof Error ? e.message : '设备明细加载失败'
  } finally {
    if (seq === loadSeq) detailLoading.value = false
  }
}

function openWrite(field: string) {
  panel.value = { kind: 'write', field }
  flash.value = null
  const cur = store.cells[field]?.value
  writeValue.value = typeof cur === 'boolean' || cur === 'true' || cur === 'false' ? String(cur) : cur === null || cur === undefined ? '' : String(cur)
  writeResult.value = null
}

async function doWrite(field: string) {
  writeBusy.value = true
  writeResult.value = null
  try {
    const cur = store.cells[field]?.value
    const { dataType } = store.tagMeta(props.devid, field)
    const parsed = parseWriteValue(writeValue.value, dataType, cur)
    if (!parsed.ok) throw new Error(parsed.error)
    const r = await store.write(props.devid, field, parsed.value, ack.value)
    writeResult.value = { ok: true, text: `已投递${r?.acked ? '并收到回执' : ''}${r?.request_id ? ` · request_id=${r.request_id}` : ''}` }
    // 写入已成功：回读失败不回滚成功结果（RV-12）
    try {
      await store.loadDevice(props.devid)
    } catch {
      /* 回读失败保留成功回执，后续可手动刷新 */
    }
    // 写后数值闪烁 1.5s（原型 rtFlash）
    flash.value = field
    if (flashTimer) clearTimeout(flashTimer)
    flashTimer = setTimeout(() => {
      flashTimer = null
      if (flash.value === field) flash.value = null
    }, 1500)
  } catch (e) {
    writeResult.value = { ok: false, text: e instanceof Error ? e.message : '写入失败' }
  } finally {
    writeBusy.value = false
  }
}

async function openHist(field: string, secs: number) {
  panel.value = { kind: 'hist', field }
  histBusy.value = true
  histPoints.value = []
  histMeta.value = ''
  try {
    const end = Math.floor(Date.now() / 1000)
    await store.runHistory([{ dev_id: props.devid, tag: field, start: end - secs, end, limit: 10000 }])
    if (panel.value?.kind !== 'hist' || panel.value.field !== field) return // 切换字段/收起后丢弃
    if (store.historyError) {
      histMeta.value = `历史查询失败：${store.historyError}` // RV-12：失败不伪装成无数据
      return
    }
    histPoints.value = markRaw(store.historyResults[0]?.points ?? [])
    const vals = histPoints.value.map((p) => numericValue(p.value)).filter((v): v is number => v !== null)
    if (vals.length) {
      const sum = vals.reduce((a, b) => a + b, 0)
      histMeta.value = `min ${Math.min(...vals).toFixed(2)} · avg ${(sum / vals.length).toFixed(2)} · max ${Math.max(...vals).toFixed(2)} · 末值 ${vals.at(-1)?.toFixed(2)} · ${fmtInt(vals.length)} 点`
    } else {
      histMeta.value = '该窗口无历史点（可能未归档或死区过滤）'
    }
  } catch (e) {
    histMeta.value = e instanceof Error ? e.message : '历史查询失败'
  } finally {
    histBusy.value = false
  }
}

onBeforeUnmount(() => {
  if (flashTimer) clearTimeout(flashTimer)
  flashTimer = null
})

const histSeries = computed<Series[]>(() => [{ name: panel.value?.field ?? 'value', points: histPoints.value }])

function viewHistory() {
  emit('viewHistory', { devid: props.devid, vars: [...selected.value] })
}
</script>

<template>
  <Drawer
    :open="open"
    :title="`设备 · ${devid}`"
    :sub="meta ? `${meta.modelName} · ${meta.modelId} · 归属 ${meta.inst} · ${meta.protocol}` : `${devicePoints} 点 · 实时数据`"
    icon="cpu"
    width="wider"
    @close="emit('close')"
  >
    <div v-if="loadError" class="note warn" role="alert">{{ loadError }}<Button size="sm" @click="refreshDevice()">重试</Button></div>
    <div class="stat-list">
      <div><div class="k">设备 ID</div><div class="v mono">{{ devid }}</div></div>
      <div><div class="k">模型</div><div class="v mono">{{ meta?.modelId || '—' }}</div></div>
      <div><div class="k">归属实例</div><div class="v mono">{{ meta?.inst || '—' }}</div></div>
      <div><div class="k">点位数</div><div class="v">{{ devicePoints }}</div></div>
      <div><div class="k">最近更新</div><div class="v">{{ fmtAgo(device?.last_ts, now) }}</div></div>
      <div><div class="k">告警</div><div class="v"><span v-if="alarmCount" class="badge bad">{{ alarmCount }} 条</span><span v-else>无</span></div></div>
    </div>
    <div class="toolbar" style="margin-top: 12px">
      <Search v-model="q" placeholder="搜索变量名 / 描述" label="搜索变量" size="sm" />
      <label class="rt-opt"><input v-model="derivedOnly" type="checkbox" />仅看派生点</label>
      <span class="spacer" />
      <span class="cell-sub">{{ rows.length }} / {{ Object.keys(store.cells).length }} 点</span>
      <Button size="sm" icon="refresh" @click="refreshDevice()">刷新</Button>
    </div>

    <div v-if="detailLoading" class="card card-b"><Skeleton :rows="4" /></div>
    <div v-else-if="!loadError" class="table-wrap">
      <table>
        <thead>
          <tr>
            <th class="rt-checkcell"><input type="checkbox" aria-label="全选" :checked="allSelected" @change="toggleAll" /></th>
            <th>变量名</th>
            <th>描述</th>
            <th class="num">数值</th>
            <th>时间戳</th>
            <th>质量</th>
            <th style="text-align: right">操作</th>
          </tr>
        </thead>
        <tbody>
          <template v-for="r in rows" :key="r.field">
            <tr :class="{ 'rt-derived-row': r.derived }">
              <td class="rt-checkcell"><input type="checkbox" class="rt-check" :checked="selected.has(r.field)" :aria-label="`选择 ${r.field}`" @change="toggle(r.field)" /></td>
              <td><span class="mono">{{ r.field }}</span></td>
              <td>{{ r.desc }}<span v-if="r.derived" class="tag managed" style="margin-left: 6px">派生</span></td>
              <td class="num" :class="{ 'rt-flash': flash === r.field }">{{ r.value }} <span class="cell-sub">{{ r.unit }}</span></td>
              <td class="cell-sub">{{ r.ts }}</td>
              <td><span :class="r.quality ? 'q-bad' : 'q-good'">{{ r.quality || 'good' }}</span></td>
              <td>
                <div class="rt-act">
                  <Button size="sm" icon="send" :disabled="!r.writable" :title="r.writable ? '' : '只读点：模型未声明可写，或为脚本派生点'" @click="openWrite(r.field)">下置</Button>
                  <Button size="sm" icon="line-chart" @click="openHist(r.field, 60)">历史</Button>
                </div>
              </td>
            </tr>
            <tr v-if="panel && panel.field === r.field" class="rt-panel-row">
              <td colspan="7">
                <div v-if="panel.kind === 'write'" class="rt-panel write">
                  <div class="rt-panel-h"><b>下置 · {{ r.field }}</b><span class="spacer" /><button type="button" class="btn sm" @click="panel = null">收起</button></div>
                  <div class="rt-panel-b rt-write">
                    <div>
                      <div class="rt-wrow"><span class="k">目标</span><span class="mono">{{ devid }}</span></div>
                      <div class="rt-wrow"><span class="k">地址</span><span class="mono cell-sub">{{ store.tagMeta(devid, r.field).addr || '未声明' }}</span></div>
                      <div class="rt-wrow"><span class="k">当前值</span><span class="mono">{{ r.value }}</span></div>
                      <div class="rt-wrow">
                        <span class="k">写入值</span>
                        <select v-if="r.bool" v-model="writeValue" class="input" aria-label="写入值">
                          <option value="true">true</option><option value="false">false</option>
                        </select>
                        <input v-else v-model="writeValue" class="input" aria-label="写入值" />
                      </div>
                      <div class="rt-wrow"><span class="k">回执</span><label class="rt-opt"><input v-model="ack" type="checkbox" />等待写回执（最长 12s）</label></div>
                      <Button size="sm" variant="primary" icon="send" :disabled="writeBusy" @click="doWrite(r.field)">{{ writeBusy ? '执行中…' : '执行' }}</Button>
                    </div>
                    <div class="rt-result" :class="{ ok: writeResult?.ok, bad: writeResult && !writeResult.ok }">
                      {{ writeResult ? writeResult.text : '结果区：成功/失败/超时（504）会显示在这里' }}
                    </div>
                  </div>
                </div>
                <div v-else class="rt-panel hist">
                  <div class="rt-panel-h">
                    <b>历史 · {{ r.field }}</b>
                    <button type="button" class="btn sm" @click="openHist(r.field, 60)">60s</button>
                    <button type="button" class="btn sm" @click="openHist(r.field, 300)">300s</button>
                    <button type="button" class="btn sm" @click="openHist(r.field, 600)">600s</button>
                    <span class="spacer" />
                    <button type="button" class="btn sm" @click="panel = null">收起</button>
                  </div>
                  <div class="rt-panel-b rt-hist">
                    <div class="rt-hist-head"><span class="rt-hist-stats">{{ histBusy ? '查询中…' : histMeta }}</span></div>
                    <div class="rt-hist-chart"><TrendChart :series="histSeries" :height="120" /></div>
                  </div>
                </div>
              </td>
            </tr>
          </template>
          <tr v-if="rows.length === 0"><td colspan="7"><EmptyState title="没有匹配变量" message="清空搜索或取消「仅看派生点」" /></td></tr>
        </tbody>
      </table>
    </div>

    <template #footer>
      <span class="cell-sub" style="margin-right: auto">已选 {{ selected.size }} 个变量</span>
      <Button :disabled="selected.size === 0" icon="line-chart" @click="viewHistory()">查看历史（{{ selected.size }}）</Button>
      <Button @click="emit('close')">关闭</Button>
    </template>
  </Drawer>
</template>
