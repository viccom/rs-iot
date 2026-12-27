// frontend-v2/src/stores/scripts.ts
// 脚本 store（AUV2-T10）：本地脚本列表/内容/版本/校验 + 已安装托管包动作。
import { computed, ref } from 'vue'
import { defineStore } from 'pinia'
import {
  clonePackage,
  detachPackage,
  fetchStdlib,
  getScript,
  importPackage,
  listPackages,
  listScripts,
  listVersions,
  removePackage,
  rollbackPackage,
  rollbackScript,
  saveScript,
  syncStdlib,
  validateScript,
  type ImportOutcome,
  type InstalledPackage,
  type StdlibInfo,
  type StdlibSyncOutcome,
  type ValidateResult,
} from '../api/scripts'
import { ApiError } from '../api/http'
import { sortVersions, type ScriptSummary, type Version } from '../lib/scriptsModel'
import { createTtlLoader } from '../lib/ttl'

export const useScriptsStore = defineStore('scripts', () => {
  const loading = ref(false)
  const error = ref('')
  const scripts = ref<ScriptSummary[]>([])
  const packages = ref<InstalledPackage[]>([])
  const current = ref<{ name: string; content: string } | null>(null)
  const versions = ref<Version[]>([])
  const validate = ref<ValidateResult | null>(null)
  /** RV-10：打开脚本序号，丢弃过期响应。 */
  let openSeq = 0
  const stdlib = ref<StdlibInfo | null>(null)
  const stdlibError = ref('')
  const stdlibLoading = ref(false)

  const loader = createTtlLoader(15_000, async () => {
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
      packages.value = Array.isArray(p?.packages) ? p.packages : []
      return true
    } catch (e) {
      error.value = e instanceof ApiError || e instanceof Error ? e.message : '加载脚本失败'
      return false
    } finally {
      loading.value = false
    }
  })
  /** RV-31：短 TTL（15s）缓存；force=true 强制重拉（重试/变更后）。 */
  const load = (force = false) => loader.load(force)

  async function open(name: string): Promise<void> {
    const seq = ++openSeq
    validate.value = null
    const [c, v] = await Promise.all([getScript(name), listVersions(name).catch(() => ({ versions: [] }))])
    if (seq !== openSeq) return // 已被更新的 open 覆盖
    current.value = { name, content: c?.content ?? '' }
    versions.value = sortVersions(v?.versions ?? [])
  }

  async function save(name: string, content: string): Promise<void> {
    await saveScript(name, content)
    // open 与 load 相互独立（RV-30：并行，减少一次往返）
    await Promise.all([open(name), load(true)])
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
    await load(true)
  }

  async function clone(name: string, newName: string): Promise<void> {
    await clonePackage(name, newName)
    await load(true)
  }

  async function rollbackPkg(name: string, version: string): Promise<void> {
    await rollbackPackage(name, version)
    await load(true)
  }

  async function loadStdlib(): Promise<void> {
    stdlibLoading.value = true
    stdlibError.value = ''
    try {
      const r = await fetchStdlib()
      stdlib.value = { version: r?.version ?? null, files: r?.files ?? [] }
    } catch (e) {
      stdlib.value = null
      stdlibError.value = e instanceof ApiError || e instanceof Error ? e.message : '标准库加载失败'
    } finally {
      stdlibLoading.value = false
    }
  }

  async function syncStdlibLib(pin?: string): Promise<StdlibSyncOutcome> {
    const r = await syncStdlib(pin ? { pin } : {})
    await loadStdlib()
    await load(true)
    return r ?? {}
  }

  async function importPkg(file: File, opts: { subset?: string; overwrite?: boolean } = {}): Promise<ImportOutcome> {
    const r = await importPackage(file, opts)
    await load(true)
    return r ?? {}
  }

  async function removePkg(installName: string): Promise<void> {
    await removePackage(installName)
    await load(true)
  }

  const managedNames = computed(() => new Set(scripts.value.filter((s) => s.managed).map((s) => s.name)))

  return {
    loading, error, scripts, packages, current, versions, validate, stdlib, stdlibError, stdlibLoading, managedNames,
    load, open, save, check, rollback, detach, clone, rollbackPkg, loadStdlib, syncStdlibLib, importPkg, removePkg,
  }
})
