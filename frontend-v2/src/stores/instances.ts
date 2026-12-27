// frontend-v2/src/stores/instances.ts
// 实例 store（AUV2-T6）：roster + 后端 schema + 模型/设备（表单用）；保存/删除/启停。
import { computed, ref } from 'vue'
import { defineStore } from 'pinia'
import {
  deleteInstance,
  fetchDevreg,
  fetchModels,
  fetchPlugins,
  fetchRoster,
  saveInstance,
  startInstance,
  stopInstance,
} from '../api/instances'
import { ApiError } from '../api/http'
import type { RosterEntry } from '../api/overview'
import type { DeviceEntry, DeviceModel } from '../lib/devmeta'
import type { PluginField } from '../lib/pluginSchemas'
import { buildRows, resolveFields, roleOf, type Role } from '../lib/instancesModel'
import { createTtlLoader } from '../lib/ttl'

const SUPPORTED_SCHEMA_VERSION = 1

function msgOf(e: unknown, fallback: string): string {
  return e instanceof ApiError || e instanceof Error ? e.message : fallback
}

export const useInstancesStore = defineStore('instances', () => {
  const loading = ref(false)
  const error = ref('')
  const roster = ref<RosterEntry[]>([])
  const sources = ref<string[]>([])
  const sinks = ref<string[]>([])
  const schemas = ref<Record<string, PluginField[]> | null>(null)
  const models = ref<Record<string, DeviceModel>>({})
  const devreg = ref<Record<string, DeviceEntry>>({})

  const loader = createTtlLoader(15_000, async () => {
    loading.value = true
    error.value = ''
    try {
      const [r, plugins, m, d] = await Promise.all([
        fetchRoster(),
        fetchPlugins().catch(() => null),
        fetchModels().catch(() => ({})),
        fetchDevreg().catch(() => ({})),
      ])
      roster.value = r ?? []
      models.value = m ?? {}
      devreg.value = d ?? {}
      if (plugins && plugins.schema_version === SUPPORTED_SCHEMA_VERSION && Array.isArray(plugins.schemas)) {
        const map: Record<string, PluginField[]> = {}
        for (const s of plugins.schemas) if (s?.app_code && Array.isArray(s.fields)) map[s.app_code] = s.fields
        schemas.value = map
        sources.value = plugins.sources ?? []
        sinks.value = plugins.sinks ?? []
      }
      return true
    } catch (e) {
      // 刷新失败保留上次成功快照；仅首次无数据时 roster 仍为空。
      error.value = msgOf(e, '加载实例失败')
      return false
    } finally {
      loading.value = false
    }
  })
  /** RV-31：短 TTL（15s）缓存；force=true 强制重拉（重试/变更后）。 */
  const load = (force = false) => loader.load(force)

  const rows = computed(() => buildRows(roster.value))
  const roleCounts = computed<Record<Role, number>>(() => {
    const counts: Record<Role, number> = { collect: 0, transform: 0, north: 0, external: 0, system: 0 }
    for (const r of roster.value) counts[roleOf(r)] += 1
    return counts
  })

  function schemaFor(appCode: string): PluginField[] | null {
    return resolveFields(appCode, schemas.value)
  }

  /** 保存实例；返回一次性 plugin_token（仅外部实例）。 */
  async function save(instId: string, object: unknown): Promise<string | undefined> {
    const r = await saveInstance(instId, object)
    await load(true)
    return r?.plugin_token
  }

  async function remove(instId: string): Promise<void> {
    await deleteInstance(instId)
    await load(true)
  }

  async function start(instId: string): Promise<void> {
    await startInstance(instId)
    await load(true)
  }

  async function stop(instId: string): Promise<void> {
    await stopInstance(instId)
    await load(true)
  }

  /** SSE state 帧：按 inst_id 更新 roster 运行态（未知实例忽略）。 */
  function applyState(frame: { inst_id?: string; state?: string }): void {
    if (!frame?.inst_id || !frame.state) return
    const hit = roster.value.find((r) => r.inst_id === frame.inst_id)
    if (hit) hit.state = frame.state
  }
  /** 模型/设备在本页变更（如表单内新建模型）后强制重拉。 */
  const refresh = () => loader.load(true)

  return { loading, error, roster, sources, sinks, schemas, models, devreg, rows, roleCounts, load, refresh, schemaFor, save, remove, start, stop, applyState }
})
