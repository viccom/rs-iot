// frontend-v2/src/stores/scripts.ts
// 脚本 store（AUV2-T10）：本地脚本列表/内容/版本/校验 + 已安装托管包动作。
import { computed, ref } from 'vue'
import { defineStore } from 'pinia'
import {
  clonePackage,
  detachPackage,
  getScript,
  listPackages,
  listScripts,
  listVersions,
  rollbackPackage,
  rollbackScript,
  saveScript,
  validateScript,
  type InstalledPackage,
  type ValidateResult,
} from '../api/scripts'
import { ApiError } from '../api/http'
import { sortVersions, type ScriptSummary, type Version } from '../lib/scriptsModel'

export const useScriptsStore = defineStore('scripts', () => {
  const loading = ref(false)
  const error = ref('')
  const scripts = ref<ScriptSummary[]>([])
  const packages = ref<InstalledPackage[]>([])
  const current = ref<{ name: string; content: string } | null>(null)
  const versions = ref<Version[]>([])
  const validate = ref<ValidateResult | null>(null)

  async function load(): Promise<void> {
    loading.value = true
    error.value = ''
    try {
      const [s, p] = await Promise.all([
        listScripts(),
        listPackages().catch(() => ({ packages: [] as InstalledPackage[] })),
      ])
      const list = Array.isArray(s?.scripts) ? s.scripts : []
      scripts.value = list.map((x) =>
        typeof x === 'string'
          ? { name: x, role: '', version_count: 0, latest_ts: 0, referenced_by: [], managed: false }
          : x,
      )
      packages.value = p?.packages ?? []
    } catch (e) {
      error.value = e instanceof ApiError || e instanceof Error ? e.message : '加载脚本失败'
    } finally {
      loading.value = false
    }
  }

  async function open(name: string): Promise<void> {
    validate.value = null
    const [c, v] = await Promise.all([getScript(name), listVersions(name).catch(() => ({ versions: [] }))])
    current.value = { name, content: c?.content ?? '' }
    versions.value = sortVersions(v?.versions ?? [])
  }

  async function save(name: string, content: string): Promise<void> {
    await saveScript(name, content)
    await open(name)
    await load()
  }

  async function check(name: string, content: string): Promise<ValidateResult> {
    const r = await validateScript({ name, content })
    validate.value = r
    return r
  }

  async function rollback(name: string, ts: number): Promise<void> {
    await rollbackScript(name, ts)
    await open(name)
  }

  async function detach(name: string): Promise<void> {
    await detachPackage(name)
    await load()
  }

  async function clone(name: string, newName: string): Promise<void> {
    await clonePackage(name, newName)
    await load()
  }

  async function rollbackPkg(name: string, version: string): Promise<void> {
    await rollbackPackage(name, version)
    await load()
  }

  const managedNames = computed(() => new Set(scripts.value.filter((s) => s.managed).map((s) => s.name)))

  return { loading, error, scripts, packages, current, versions, validate, managedNames, load, open, save, check, rollback, detach, clone, rollbackPkg }
})
