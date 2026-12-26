// frontend-v2/src/stores/caps.ts
// 能力位 store（FIX2）：GET /plugins 的 capabilities 一次拉取（懒加载）；缺失按允许。
import { ref } from 'vue'
import { defineStore } from 'pinia'
import { apiFetch } from '../api/http'
import { capsAllow, type CapabilityKey } from '../lib/capsModel'

export const useCapsStore = defineStore('caps', () => {
  const loaded = ref(false)
  const capabilities = ref<Record<string, boolean>>({})

  async function load(): Promise<void> {
    if (loaded.value) return
    loaded.value = true
    try {
      const r = await apiFetch<{ capabilities?: Record<string, boolean> }>('/plugins')
      capabilities.value = r?.capabilities ?? {}
    } catch {
      capabilities.value = {}
    }
  }

  function allow(key: CapabilityKey): boolean {
    return capsAllow(capabilities.value, key)
  }

  return { loaded, capabilities, load, allow }
})
