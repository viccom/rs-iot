// frontend-v2/src/stores/realtime.ts
// 实时事件 store（FIX2，计划 §3.3 useRealtimeStore）：封装单一 EventSource('/api/v1/events')，
// 按 kind 分发（log/packet/state/rtdata/alarm/screen/integration）；有订阅才建连，最后退订断开。
import { defineStore } from 'pinia'
import { createEventBus, type RealtimeHandler } from '../lib/realtime'

export const useRealtimeStore = defineStore('realtime', () => {
  const bus = createEventBus()

  /** 订阅某类帧，返回退订函数；视图在 onMounted 订阅、onBeforeUnmount 退订。 */
  function subscribe(kind: string, fn: RealtimeHandler): () => void {
    return bus.subscribe(kind, fn)
  }

  return { subscribe }
})
