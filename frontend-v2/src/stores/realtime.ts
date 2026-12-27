// frontend-v2/src/stores/realtime.ts
// 实时事件 store（FIX2，计划 §3.3 useRealtimeStore）：封装单一 EventSource('/api/v1/events')，
// 按 kind 分发（log/packet/state/rtdata/alarm/screen/integration）；有订阅才建连，最后退订断开。
// RV-13：暴露 onReconnect 供视图在 SSE 重连后补拉断窗内丢失的增量。
import { defineStore } from 'pinia'
import { ref } from 'vue'
import { apiBase, triggerUnauthorized } from '../api/http'
import { createEventBus, probeSseAuth, type RealtimeConnectionState, type RealtimeHandler } from '../lib/realtime'

export const useRealtimeStore = defineStore('realtime', () => {
  const reconnectHandlers = new Set<() => void>()
  /** SSE 连接状态：无订阅者=idle；连接中=open 前；失败=error（Topbar 显示提示）。 */
  const status = ref<RealtimeConnectionState>('idle')

  let authProbeAt = 0
  let authProbeBusy = false
  /** SSE 失败后节流探测一次：仅明确 401/403 才走统一会话失效，网络抖动只保留「实时中断」提示。 */
  async function checkSseAuth() {
    if (authProbeBusy || Date.now() - authProbeAt < 10_000) return
    authProbeBusy = true
    authProbeAt = Date.now()
    try {
      const ok = await probeSseAuth(`${apiBase()}/events?types=state`)
      if (ok === false) triggerUnauthorized('/events')
    } finally {
      authProbeBusy = false
    }
  }

  const bus = createEventBus({
    onState: (s) => {
      status.value = s
      if (s === 'error') void checkSseAuth()
    },
    onReconnect: () => {
      for (const fn of [...reconnectHandlers]) {
        try {
          fn()
        } catch (e) {
          console.error('[realtime] reconnect handler error', e)
        }
      }
    },
  })

  /** 订阅某类帧，返回退订函数；视图在 onMounted 订阅、onBeforeUnmount 退订。 */
  function subscribe(kind: string, fn: RealtimeHandler): () => void {
    return bus.subscribe(kind, fn)
  }

  /** SSE 断线重连成功后回调（返回退订函数）。 */
  function onReconnect(fn: () => void): () => void {
    reconnectHandlers.add(fn)
    return () => reconnectHandlers.delete(fn)
  }

  return { subscribe, onReconnect, status }
})
