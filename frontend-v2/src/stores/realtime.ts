// frontend-v2/src/stores/realtime.ts
// 实时事件 store（FIX2，计划 §3.3 useRealtimeStore）：封装单一 EventSource('/api/v1/events')，
// 按 kind 分发（log/packet/state/rtdata/alarm/screen/integration）；有订阅才建连，最后退订断开。
// RV-13：暴露 onReconnect 供视图在 SSE 重连后补拉断窗内丢失的增量。
import { defineStore } from 'pinia'
import { ref } from 'vue'
import { apiBase, triggerUnauthorized } from '../api/http'
import { checkToken } from '../api/system'
import { createEventBus, probeSseAuth, type RealtimeConnectionState, type RealtimeHandler } from '../lib/realtime'
import { bootstrapCookieSession } from '../lib/session'
import { useAuthStore } from './auth'

export const useRealtimeStore = defineStore('realtime', () => {
  const reconnectHandlers = new Set<() => void>()
  /** SSE 连接状态：无订阅者=idle；连接中=open 前；失败=error（Topbar 显示提示）。 */
  const status = ref<RealtimeConnectionState>('idle')

  let authProbeAt = 0
  let authProbeBusy = false
  /**
   * SSE 失败后节流自检（对齐 v1 启动自愈，不把仍有效的会话误判为失效）：
   * 1) 探测 `/events` 是否明确 401/403；网络未知（null）直接返回，不动会话。
   * 2) 401 时先用镜像 Bearer 调 `POST /user/session` 补 cookie（旧会话/只清 cookie 场景）——
   *    补成功说明会话仍有效，SSE 下一轮重连会自愈，不登出。
   * 3) 补 cookie 失败再用镜像 Bearer 校一次 `checktoken`：同时 401 才判定会话真失效并回登录。
   */
  async function checkSseAuth() {
    if (authProbeBusy || Date.now() - authProbeAt < 10_000) return
    authProbeBusy = true
    authProbeAt = Date.now()
    try {
      const probed = await probeSseAuth(`${apiBase()}/events?types=state`)
      if (probed !== false) return
      if (await bootstrapCookieSession()) return
      const token = useAuthStore().token
      if (!token) {
        triggerUnauthorized('/events')
        return
      }
      const chk = await checkToken(token)
      if (chk.unauthorized) triggerUnauthorized('/events')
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
