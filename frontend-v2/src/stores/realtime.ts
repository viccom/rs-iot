// frontend-v2/src/stores/realtime.ts
// 实时事件 store（FIX2，计划 §3.3 useRealtimeStore）：封装单一 EventSource('/api/v1/events')，
// 按 kind 分发（log/packet/state/rtdata/alarm/screen/integration）；有订阅才建连，最后退订断开。
// RV-13：暴露 onReconnect 供视图在 SSE 重连后补拉断窗内丢失的增量。
import { defineStore } from 'pinia'
import { createEventBus, type RealtimeHandler } from '../lib/realtime'

export const useRealtimeStore = defineStore('realtime', () => {
  const reconnectHandlers = new Set<() => void>()
  const bus = createEventBus({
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

  return { subscribe, onReconnect }
})
