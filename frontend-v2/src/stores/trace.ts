// frontend-v2/src/stores/trace.ts
// 报文 trace 共享状态（AUV2-H）：GET/POST/DELETE /api/v1/inst/trace。
// active 来自服务端（GET /inst/trace）；deadlines 为本地记录（POST 返回 deadline_ms，仅当前会话精确倒计时）。
import { ref } from 'vue'
import { defineStore } from 'pinia'
import { activateTrace, fetchTraceActive, stopTrace } from '../api/instances'
import { ApiError } from '../api/http'

export const useTraceStore = defineStore('trace', () => {
  const active = ref<string[]>([])
  const deadlines = ref<Record<string, number>>({})
  const loaded = ref(false)
  const error = ref('')

  async function refresh(): Promise<void> {
    try {
      const r = await fetchTraceActive()
      active.value = Array.isArray(r?.active) ? r.active : []
      loaded.value = true
      error.value = ''
    } catch (e) {
      error.value = e instanceof ApiError || e instanceof Error ? e.message : 'trace 状态加载失败'
    }
  }

  /** 激活 60s trace；返回 deadline_ms（服务端返回优先，缺省本地 now+duration）。 */
  async function activate(instId: string, durationSecs = 60): Promise<number> {
    const r = await activateTrace(instId, durationSecs)
    const deadline = typeof r?.deadline_ms === 'number' ? r.deadline_ms : Date.now() + durationSecs * 1000
    deadlines.value = { ...deadlines.value, [instId]: deadline }
    await refresh()
    return deadline
  }

  async function stop(instId: string): Promise<void> {
    await stopTrace(instId)
    const next = { ...deadlines.value }
    delete next[instId]
    deadlines.value = next
    if (!active.value.includes(instId)) await refresh()
    else active.value = active.value.filter((x) => x !== instId)
  }

  function isActive(instId: string): boolean {
    return active.value.includes(instId)
  }

  function deadlineOf(instId: string): number | undefined {
    return deadlines.value[instId]
  }

  return { active, deadlines, loaded, error, refresh, activate, stop, isActive, deadlineOf }
})
