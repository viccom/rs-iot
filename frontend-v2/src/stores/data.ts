// frontend-v2/src/stores/data.ts
// 数据页 store（AUV2-T7）：设备摘要 + 单设备明细 + 标签/归属/模型（下置与派生判断）。
import { computed, ref, shallowRef } from 'vue'
import { defineStore } from 'pinia'
import {
  cellsOfDevice,
  fetchDevices,
  fetchDevreg,
  fetchHistoryBatch,
  fetchModels,
  fetchRoster,
  fetchSummary,
  fetchTags,
  sendCommand,
  type HistoryBatchResult,
} from '../api/data'
import { ApiError } from '../api/http'
import type { RosterEntry, RtSummary, SummaryDevice } from '../api/overview'
import type { DeviceEntry, DeviceModel } from '../lib/devmeta'
import type { HistoryQuery, TagMap } from '../lib/dataModel'
import { ownerInstOf, parseCell, type CellInfo } from '../lib/dataModel'
import { applyRtdataToCells, type RtdataFrame } from '../lib/realtimeModel'
import { createTtlLoader } from '../lib/ttl'

export const useDataStore = defineStore('data', () => {
  const loading = ref(false)
  const error = ref('')
  const summary = ref<SummaryDevice[]>([])
  const cells = ref<Record<string, CellInfo>>({})
  /** 最近 loadDevice 的设备（SSE rtdata 帧只作用于此设备）。 */
  const activeDev = ref('')
  const tags = ref<TagMap>({})
  const roster = ref<RosterEntry[]>([])
  const models = ref<Record<string, DeviceModel>>({})
  const devreg = ref<Record<string, DeviceEntry>>({})
  // 历史点只整体替换、从不逐点改；shallowRef 避免大数组被深层代理。
  const historyResults = shallowRef<HistoryBatchResult[]>([])
  const historyBusy = ref(false)
  const historyError = ref('')
  /** RV-10：历史查询序号，丢弃过期响应。 */
  let historySeq = 0
  let deviceSeq = 0

  const loader = createTtlLoader(10_000, async () => {
    loading.value = true
    error.value = ''
    try {
      const [sum, t, r, m, d] = await Promise.all([
        fetchSummary(),
        fetchTags().catch(() => ({}) as TagMap),
        fetchRoster().catch(() => []),
        fetchModels().catch(() => ({})),
        fetchDevreg().catch(() => ({})),
      ])
      summary.value = Array.isArray(sum?.devices) ? sum.devices : []
      tags.value = t && typeof t === 'object' ? t : {}
      roster.value = Array.isArray(r) ? r : []
      models.value = m ?? {}
      devreg.value = d ?? {}
      return true
    } catch (e) {
      // 刷新失败保留上次成功快照；仅首次无数据时 summary 仍为空。
      error.value = e instanceof ApiError || e instanceof Error ? e.message : '加载实时数据失败'
      return false
    } finally {
      loading.value = false
    }
  })
  /** RV-31：10s 短 TTL，返回数据页复用摘要/标签；刷新/重试传 force=true。 */
  const load = (force = false) => loader.load(force)

  async function loadDevice(devid: string): Promise<void> {
    const seq = ++deviceSeq
    activeDev.value = devid
    // 切设备先清空旧明细，避免上一台设备的字段残留/串台；加载期间由视图显示 loading。
    cells.value = {}
    const raw = await fetchDevices(devid)
    if (seq !== deviceSeq || activeDev.value !== devid) return // RV-10：丢弃过期设备响应
    // GET /rtdatas?dev_id= 是扁平 {"dev.field": cell}；归一为 {"field": cell}
    const dev = cellsOfDevice(raw, devid)
    const out: Record<string, CellInfo> = {}
    for (const [field, cell] of Object.entries(dev)) {
      const info = parseCell(cell)
      if (info) out[field] = info
    }
    cells.value = out
  }

  /** 模型声明的协议地址与类型（下置用）。 */
  function tagMeta(devid: string, field: string): { addr?: string; dataType?: string } {
    const entry = devreg.value[devid]
    const model = entry ? models.value[entry.model] : undefined
    const t = model?.tags?.find((x) => x.name === field)
    return { addr: t?.addr ?? undefined, dataType: t?.data_type }
  }

  function ownerOf(devid: string): string | null {
    return ownerInstOf(roster.value, devid)
  }

  async function write(devid: string, field: string, value: unknown, ack: boolean) {
    const inst = ownerOf(devid)
    if (!inst) throw new Error('无法解析该设备的归属实例，不能下置')
    const { addr } = tagMeta(devid, field)
    if (!addr) throw new Error('该点缺少协议地址（模型未声明 addr），不能下置')
    // RV-03：后端按 tag（展开后点表）解析写入目标；OPC UA 只认 node_id/tag，Modbus/S7 参数化地址也需 tag 展开。
    return sendCommand(inst, devid, { tag: field, value }, ack)
  }

  async function runHistory(queries: HistoryQuery[]): Promise<void> {
    const seq = ++historySeq
    historyBusy.value = true
    historyError.value = ''
    try {
      const res = await fetchHistoryBatch(queries)
      if (seq !== historySeq) return
      historyResults.value = Array.isArray(res?.results) ? res.results : []
    } catch (e) {
      if (seq !== historySeq) return
      historyResults.value = []
      historyError.value = e instanceof ApiError || e instanceof Error ? e.message : '历史查询失败'
    } finally {
      if (seq === historySeq) historyBusy.value = false
    }
  }

  /** 清除历史查询结果（RV-15：切设备时清空旧结果，避免跨设备残留）。 */
  function clearHistory(): void {
    historySeq += 1
    historyResults.value = []
    historyError.value = ''
    historyBusy.value = false
  }

  /** SSE rtdata 帧 → 当前设备 cells（未打开设备/不命中则忽略）。 */
  function applyRtFrame(frame: RtdataFrame): void {
    cells.value = applyRtdataToCells(cells.value, activeDev.value, frame ?? {})
  }

  const totalPoints = computed(() => summary.value.reduce((n, d) => n + d.points, 0))

  return {
    loading,
    error,
    summary,
    cells,
    activeDev,
    tags,
    roster,
    models,
    devreg,
    historyResults,
    historyBusy,
    historyError,
    totalPoints,
    load,
    loadDevice,
    tagMeta,
    ownerOf,
    write,
    runHistory,
    clearHistory,
    applyRtFrame,
  }
})

export type { RtSummary }
