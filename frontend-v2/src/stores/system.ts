// frontend-v2/src/stores/system.ts
// 系统级共享状态（RV-31）：GET /config 与 GET /sysinfo 在 AppShell / ConfigView / Topbar 间共享，
// 短 TTL 缓存 + 并发请求去重（in-flight promise），刷新/重试时 force 强制重拉。
import { ref } from 'vue'
import { defineStore } from 'pinia'
import { fetchConfig } from '../api/config'
import { fetchSysinfo, type SysInfo } from '../api/system'

const TTL_MS = 30_000

export const useSystemStore = defineStore('system', () => {
  const config = ref<Record<string, unknown> | null>(null)
  const sysinfo = ref<SysInfo | null>(null)
  let configAt = 0
  let infoAt = 0
  let configInflight: Promise<Record<string, unknown>> | null = null
  let infoInflight: Promise<SysInfo> | null = null

  async function loadConfig(force = false): Promise<Record<string, unknown>> {
    if (!force && config.value && Date.now() - configAt < TTL_MS) return config.value
    if (configInflight) return configInflight
    const p = fetchConfig().then((r) => {
      config.value = r ?? {}
      configAt = Date.now()
      return config.value
    })
    configInflight = p
    try {
      return await p
    } finally {
      if (configInflight === p) configInflight = null
    }
  }

  async function loadSysinfo(force = false): Promise<SysInfo> {
    if (!force && sysinfo.value && Date.now() - infoAt < TTL_MS) return sysinfo.value
    if (infoInflight) return infoInflight
    const p = fetchSysinfo().then((r) => {
      sysinfo.value = r ?? {}
      infoAt = Date.now()
      return sysinfo.value
    })
    infoInflight = p
    try {
      return await p
    } finally {
      if (infoInflight === p) infoInflight = null
    }
  }

  function invalidate(): void {
    configAt = 0
    infoAt = 0
  }

  return { config, sysinfo, loadConfig, loadSysinfo, invalidate }
})
