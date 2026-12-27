// frontend-v2/src/stores/overview.ts
// 总览 store（AUV2-T5）：只缓存总览需要的数据；失败给可行动错误，不把旧数据当成功。
import { computed, ref } from 'vue'
import { defineStore } from 'pinia'
import { fetchOverview, type OverviewData } from '../api/overview'
import { ApiError } from '../api/http'
import { createTtlLoader } from '../lib/ttl'
import {
  buildAlarmRows,
  buildChain,
  buildInstanceRows,
  buildKpis,
  type AlarmRow,
  type ChainNode,
  type InstanceRow,
  type KpiView,
} from '../lib/overviewModel'

const SPARK_MAX = 12

export const useOverviewStore = defineStore('overview', () => {
  const loading = ref(false)
  const error = ref('')
  const data = ref<OverviewData | null>(null)
  const spark = ref<number[]>([])
  const lastLoadedAt = ref<number | null>(null)

  const loader = createTtlLoader(5_000, async () => {
    loading.value = true
    error.value = ''
    try {
      const d = await fetchOverview()
      data.value = d
      const points = d.summary.devices.reduce((n, x) => n + (Number(x?.points) || 0), 0)
      spark.value = [...spark.value, points].slice(-SPARK_MAX)
      lastLoadedAt.value = Date.now()
      return true
    } catch (e) {
      // 刷新失败保留最近一次成功数据；仅首次无数据时 data 保持 null。
      error.value = e instanceof ApiError ? e.message : e instanceof Error ? e.message : '加载总览失败'
      return false
    } finally {
      loading.value = false
    }
  })
  /** RV-31：5s 短 TTL，路由返回复用缓存；刷新按钮/重试/SSE 重连传 force=true。 */
  const load = (force = false) => loader.load(force)

  const metrics = computed(() => {
    const d = data.value
    if (!d) {
      return {
        kpis: [] as KpiView[],
        chain: [] as ChainNode[],
        alarmRows: [] as AlarmRow[],
        alarmTotal: 0,
        instanceRows: [] as InstanceRow[],
      }
    }
    return {
      kpis: buildKpis(d, spark.value),
      chain: buildChain(d),
      // 总览左右卡片等高：活跃告警只展示最近 2 条（其余到告警页查看），避免左侧数据链路出现大片留白
      alarmRows: buildAlarmRows(d.alarms, 2),
      alarmTotal: d.alarms.length,
      instanceRows: buildInstanceRows(d.roster, d.packages),
    }
  })

  /** SSE state 帧：更新总览持有的 roster 运行态（metrics 随之重算）。 */
  function applyInstanceState(instId: string, state: string): void {
    const d = data.value
    if (!d || !instId || !state) return
    const hit = d.roster.find((r) => r.inst_id === instId)
    if (!hit || hit.state === state) return // 无变化不重算 metrics
    data.value = { ...d, roster: d.roster.map((r) => (r.inst_id === instId ? { ...r, state } : r)) }
  }

  return { loading, error, data, spark, lastLoadedAt, load, metrics, applyInstanceState }
})
