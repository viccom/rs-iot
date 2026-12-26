<script setup lang="ts">
// 设备抽屉（AUV2-T7）：实时表 + 行内下置 + 行内单点历史 + 多选带入历史页。
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import Drawer from '../../ui/Drawer.vue'
import Button from '../../ui/Button.vue'
import Search from '../../ui/Search.vue'
import EmptyState from '../../ui/EmptyState.vue'
import TrendChart, { type Series } from './TrendChart.vue'
import { useDataStore } from '../../../stores/data'
import { isWritable, qualityView, numericValue, type HistoryPoint } from '../../../lib/dataModel'
import { useRealtimeStore } from '../../../stores/realtime'
import type { RtdataFrame } from '../../../lib/realtimeModel'
import { fmtInt } from '../../../lib/format'

const props = defineProps<{ open: boolean; devid: string; devicePoints: number }>()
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
const histBusy = ref(false)
const histPoints = ref<HistoryPoint[]>([])
const histMeta = ref('')

const rows = computed(() => {
  const out: { field: string; value: string; ts: string; quality: string; writable: boolean; bool: boolean }[] = []
  for (const [field, c] of Object.entries(store.cells)) {
    const derived = !store.tags[`${props.devid}.${field}`]
    if (derivedOnly.value && !derived) continue
    if (q.value && !field.toLowerCase().includes(q.value.toLowerCase())) continue
    out.push({
      field,
      value: typeof c.value === 'number' ? String(c.value) : String(c.value),
      ts: c.localTime,
      quality: qualityView(c.quality, c.reason),
      writable: isWritable(store.tags, props.devid, field),
      bool: typeof c.value === 'boolean',
    })
  }
  return out.sort((a, b) => a.field.localeCompare(b.field))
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
  async ([open]) => {
    if (!open) return
    q.value = ''
    derivedOnly.value = false
    selected.value = new Set()
    panel.value = null
    writeResult.value = null
    await store.loadDevice(props.devid)
  },
)

function openWrite(field: string) {
  panel.value = { kind: 'write', field }
  const cur = store.cells[field]?.value
  writeValue.value = typeof cur === 'boolean' ? String(cur) : cur === null || cur === undefined ? '' : String(cur)
  writeResult.value = null
}

async function doWrite(field: string) {
  writeBusy.value = true
  writeResult.value = null
  try {
    const cur = store.cells[field]?.value
    const value: unknown = typeof cur === 'boolean' ? writeValue.value === 'true' : Number(writeValue.value)
    if (typeof value === 'number' && !Number.isFinite(value)) throw new Error('写入值必须是数字')
    const r = await store.write(props.devid, field, value, ack.value)
    writeResult.value = { ok: true, text: `已投递${r?.acked ? '并收到回执' : ''}${r?.request_id ? ` · request_id=${r.request_id}` : ''}` }
    await store.loadDevice(props.devid)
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
  try {
    const end = Math.floor(Date.now() / 1000)
    await store.runHistory([{ dev_id: props.devid, tag: field, start: end - secs, end, limit: 10000 }])
    histPoints.value = store.historyResults[0]?.points ?? []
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

const histSeries = computed<Series[]>(() => [{ name: panel.value?.field ?? 'value', points: histPoints.value }])

function viewHistory() {
  emit('viewHistory', { devid: props.devid, vars: [...selected.value] })
}
</script>

<template>
  <Drawer :open="open" :title="`设备 · ${devid}`" :sub="`${devicePoints} 点 · 实时数据`" icon="cpu" width="wider" @close="emit('close')">
    <div class="toolbar">
      <Search v-model="q" placeholder="搜索变量" label="搜索变量" size="sm" />
      <label class="rt-opt"><input v-model="derivedOnly" type="checkbox" />仅看派生点</label>
      <span class="spacer" />
      <Button size="sm" icon="refresh" @click="store.loadDevice(devid)">刷新</Button>
    </div>

    <div class="table-wrap">
      <table>
        <thead>
          <tr>
            <th class="rt-checkcell"><input type="checkbox" aria-label="全选" :checked="allSelected" @change="toggleAll" /></th>
            <th>变量</th>
            <th>数值</th>
            <th>时间戳</th>
            <th>质量</th>
            <th style="text-align: right">操作</th>
          </tr>
        </thead>
        <tbody>
          <template v-for="r in rows" :key="r.field">
            <tr>
              <td class="rt-checkcell"><input type="checkbox" class="rt-check" :checked="selected.has(r.field)" :aria-label="`选择 ${r.field}`" @change="toggle(r.field)" /></td>
              <td><span class="mono">{{ r.field }}</span></td>
              <td class="num">{{ r.value }}</td>
              <td class="cell-sub">{{ r.ts }}</td>
              <td><span :class="r.quality ? 'q-bad' : 'q-good'">{{ r.quality || 'good' }}</span></td>
              <td>
                <div class="rt-act">
                  <button type="button" class="btn" :disabled="!r.writable" :title="r.writable ? '' : '只读点（模型 rw=r）不可下置'" @click="openWrite(r.field)">下置</button>
                  <button type="button" class="btn" @click="openHist(r.field, 60)">历史</button>
                </div>
              </td>
            </tr>
            <tr v-if="panel && panel.field === r.field" class="rt-panel-row">
              <td colspan="6">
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
          <tr v-if="rows.length === 0"><td colspan="6"><EmptyState title="没有匹配变量" message="清空搜索或取消「仅看派生点」" /></td></tr>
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
