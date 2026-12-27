// frontend-v2/src/stores/caps.ts
// 能力位 store（FIX2）：GET /plugins 的 capabilities 一次拉取（懒加载）；缺失按允许。
import { ref } from 'vue'
import { defineStore } from 'pinia'
import { apiFetch } from '../api/http'
import { capsAllow, type CapabilityKey } from '../lib/capsModel'

export const useCapsStore = defineStore('caps', () => {
  const loaded = ref(false)
  const capabilities = ref<Record<string, boolean>>({})

  let inflight: Promise<void> | null = null
  async function load(): Promise<void> {
    // RV-20：成功才置 loaded（失败可重试）；并发调用复用同一 in-flight 请求。
    if (loaded.value) return
    if (inflight) return inflight
    inflight = (async () => {
      try {
        const r = await apiFetch<{ capabilities?: Record<string, boolean> }>('/plugins')
        capabilities.value = r?.capabilities ?? {}
        loaded.value = true
      } catch {
        capabilities.value = {}
      } finally {
        inflight = null
      }
    })()
    return inflight
  }

  function allow(key: CapabilityKey): boolean {
    return capsAllow(capabilities.value, key)
  }

  return { loaded, capabilities, load, allow }
})
