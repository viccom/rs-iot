<script setup lang="ts">
// 脚本（AUV2-T10；FIX4）：本地脚本（搜索/编辑/申请发布）/ 已安装托管包（源状态条/同步/角色筛选/详情抽屉）双 Tab；
// 编辑器：角色徽标+必需函数提示（保存前拦截）/校验/保存并重载/新建测试实例/运行反馈四页签；托管包 复刻/回滚/解除托管（二次确认）。
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { RouterLink, useRouter } from 'vue-router'
import PageHead from '../components/ui/PageHead.vue'
import Button from '../components/ui/Button.vue'
import Tabs from '../components/ui/Tabs.vue'
import Tag from '../components/ui/Tag.vue'
import Badge from '../components/ui/Badge.vue'
import Drawer from '../components/ui/Drawer.vue'
import Modal from '../components/ui/Modal.vue'
import Toast from '../components/ui/Toast.vue'
import Skeleton from '../components/ui/Skeleton.vue'
import Icon from '../components/ui/Icon.vue'
import PublishDrawer, { type PublishTarget } from '../components/domain/PublishDrawer.vue'
import ScriptEditor from '../components/domain/scripts/ScriptEditor.vue'
import { useScriptsStore } from '../stores/scripts'
import { useCapsStore } from '../stores/caps'
import { ApiError } from '../api/http'
import {
  TEMPLATE_BODIES,
  buildPackageRows,
  latestTsText,
  luaInstanceIds,
  parseRole,
  roleHint,
  validateMessage,
  type PackageRow,
  type ScriptRole,
} from '../lib/scriptsModel'
import { stdlibSourceTone, stdlibSyncSummary, stdlibVersionLabel } from '../lib/stdlibModel'
import { fetchRecentLogs, fetchPacketLogs, fetchRoster, reloadInstance, type LogEntry } from '../api/instances'
import { packageDetail, syncPackages } from '../api/scripts'
import { fetchAlarms } from '../api/alarms'
import { fetchRtByInst } from '../api/data'
import { parseCell, qualityView, type Quality } from '../lib/dataModel'
import { packetRow, stripDevPrefix, type PacketRow } from '../lib/realtimeModel'
import { fmtTime } from '../lib/format'
import type { Alarm } from '../api/overview'
import { useToast } from '../lib/toast'

interface PkgDetail {
  install_name?: string
  id?: string
  version?: string
  channel?: string | null
  kind?: string
  roles?: string[]
  source?: string
  trust?: string
  artifact_sha256?: string
  manifest_sha256?: string
  installed_at?: number
  modified?: boolean
  referenced_by?: string[]
  manifest?: { name?: string; description?: string; license?: string; permissions?: string[]; params?: unknown[] }
  files?: Record<string, string>
}

const store = useScriptsStore()
const router = useRouter()
const tab = ref('local')
const { toast, showToast } = useToast(3000)

const caps = useCapsStore()
onMounted(() => {
  void store.load()
  void store.loadStdlib()
  void caps.load()
})

/** `/lua/scripts` 含托管包目录（.package.json）；本地 Tab 只列真本地脚本，托管包在「已安装托管包」Tab 管理（FIX6）。 */
const localScripts = computed(() => store.scripts.filter((s) => !s.managed))
const tabs = computed(() => [
  { value: 'local', label: '本地脚本', count: localScripts.value.length },
  { value: 'packages', label: '已安装托管包', count: store.packages.length },
  { value: 'stdlib', label: '标准库 stdlib', count: store.stdlib?.files.length },
])

// ── 本地脚本搜索 ──
const q = ref('')
const filteredScripts = computed(() => {
  const needle = q.value.trim().toLowerCase()
  if (!needle) return localScripts.value
  return localScripts.value.filter((s) => `${s.name} ${s.role} ${(s.referenced_by ?? []).join(' ')}`.toLowerCase().includes(needle))
})

// ── 编辑器 ──
const editorOpen = ref(false)
const editName = ref('')
const content = ref('')
const isNew = ref(false)
const template = ref<ScriptRole>('collector')
const saving = ref(false)
const logInst = ref('')
const instances = ref<string[]>([])
const fbTab = ref<'log' | 'rt' | 'alarm' | 'pkt'>('log')
const fbLogs = ref<LogEntry[]>([])
const fbRt = ref<{ key: string; value: string; quality: string }[]>([])
const fbAlarms = ref<Alarm[]>([])
const fbPkts = ref<PacketRow[]>([])
const fbBusy = ref(false)
const fbError = ref('')

/** RV-27/RV-28：角色提示防抖 200ms，避免每次按键遍历脚本全文。 */
const hint = ref(roleHint(''))
let hintTimer: ReturnType<typeof setTimeout> | null = null
function refreshHint() {
  if (hintTimer) {
    clearTimeout(hintTimer)
    hintTimer = null
  }
  hint.value = roleHint(content.value)
}
watch(content, (v) => {
  if (hintTimer) clearTimeout(hintTimer)
  hintTimer = setTimeout(() => {
    hintTimer = null
    hint.value = roleHint(v)
  }, 200)
})
onBeforeUnmount(() => {
  if (hintTimer) clearTimeout(hintTimer)
  hintTimer = null
})

let editSeq = 0
async function createScript() {
  editSeq++
  isNew.value = true
  editName.value = ''
  content.value = TEMPLATE_BODIES.collector
  refreshHint()
  store.validate = null
  editorOpen.value = true
  fbError.value = ''
  fbLogs.value = []
  fbRt.value = []
  fbAlarms.value = []
  fbPkts.value = []
  logInst.value = ''
  instances.value = luaInstanceIds(await fetchRoster().catch(() => []))
}

/** RV-12：编辑加载序号，防快速切换脚本时陈旧响应覆盖；失败给出提示不弹空编辑器。 */
async function editScript(name: string) {
  const seq = ++editSeq
  isNew.value = false
  editName.value = name
  try {
    await store.open(name)
    if (seq !== editSeq) return
    content.value = store.current?.content ?? ''
    refreshHint()
    editorOpen.value = true
    fbError.value = ''
    fbLogs.value = []
    fbRt.value = []
    fbAlarms.value = []
    fbPkts.value = []
    logInst.value = store.scripts.find((s) => s.name === name)?.referenced_by?.[0] ?? ''
    const ids = luaInstanceIds(await fetchRoster().catch(() => []))
    if (seq === editSeq) instances.value = ids
  } catch (e) {
    if (seq === editSeq) showToast(e instanceof Error ? e.message : '脚本加载失败', 'bad')
  }
}

function applyTemplate() {
  if (!isNew.value) return
  content.value = TEMPLATE_BODIES[template.value]
}

async function doValidate() {
  try {
    const r = await store.check(editName.value, content.value)
    showToast(r.ok ? `校验通过${r.role ? ` · role=${r.role}` : ''}` : validateMessage(r.errors), r.ok ? 'info' : 'bad')
  } catch (e) {
    showToast(e instanceof Error ? e.message : '校验失败', 'bad')
  }
}

async function doSave(reload = false) {
  if (!editName.value.trim()) {
    showToast('脚本名不能为空', 'bad')
    return
  }
  if (!/^[A-Za-z0-9_-]+$/.test(editName.value)) {
    showToast('脚本名只允许字母/数字/_/-', 'bad')
    return
  }
  const h = roleHint(content.value)
  if (!h.role) {
    showToast('脚本头部需声明 -- @role collector | transform | mqtt-north', 'bad')
    return
  }
  if (!h.ok) {
    showToast(h.text, 'bad')
    return
  }
  saving.value = true
  try {
    await store.save(editName.value, content.value)
    isNew.value = false
    if (reload && logInst.value) {
      try {
        await reloadInstance(logInst.value)
        showToast(`已保存 ${editName.value} 并重载实例 ${logInst.value}`)
      } catch (e) {
        showToast(`已保存 ${editName.value}；重载未执行：${e instanceof Error ? e.message : '重载失败'}`, 'bad')
      }
    } else {
      showToast('已保存（覆盖前自动存版本快照）')
    }
  } catch (e) {
    showToast(e instanceof Error ? e.message : '保存失败', 'bad')
  } finally {
    saving.value = false
  }
}

async function doRollback(ts: number) {
  try {
    await store.rollback(editName.value, ts)
    content.value = store.current?.content ?? content.value
    showToast(`已回滚到 ${latestTsText(ts)}`)
  } catch (e) {
    showToast(e instanceof Error ? e.message : '回滚失败', 'bad')
  }
}

function openTestInstance() {
  const role = parseRole(content.value) || 'transform'
  const app = role === 'collector' ? 'luaClient' : role === 'mqtt-north' ? 'luaNorth' : 'luaTransform'
  const roleTab = role === 'collector' ? 'collect' : role === 'mqtt-north' ? 'north' : 'transform'
  editorOpen.value = false
  const query: Record<string, string> = { new: app, role: roleTab }
  if (editName.value) query.script = editName.value
  void router.push({ name: 'instances', query })
}

async function loadFeedback() {
  if (!logInst.value) return
  fbBusy.value = true
  fbError.value = ''
  try {
    if (fbTab.value === 'log') {
      fbLogs.value = await fetchRecentLogs(logInst.value, 50)
    } else if (fbTab.value === 'rt') {
      const raw = await fetchRtByInst(logInst.value)
      const rows: { key: string; value: string; quality: string }[] = []
      for (const [devid, fields] of Object.entries(raw ?? {})) {
        for (const [field, cell] of Object.entries(fields ?? {})) {
          const info = parseCell(cell)
          if (!info) continue
          // /rtdatas?inst_id= 的 field 是 "devId.tag"，展示键只保留一个设备前缀
          const tag = stripDevPrefix(field, devid)
          rows.push({ key: `${devid}.${tag}`, value: String(info.value), quality: qualityView(info.quality as Quality, info.reason) || 'good' })
        }
      }
      fbRt.value = rows.slice(0, 100)
    } else if (fbTab.value === 'alarm') {
      fbAlarms.value = await fetchAlarms({ source: logInst.value })
    } else {
      fbPkts.value = (await fetchPacketLogs(logInst.value, 100)).map((e) => packetRow({ ts: e.ts, fields: e.fields, message: e.message }))
    }
  } catch (e) {
    fbError.value = e instanceof Error ? e.message : '加载反馈失败'
  } finally {
    fbBusy.value = false
  }
}

watch([logInst, fbTab], () => {
  if (editorOpen.value && logInst.value) void loadFeedback()
})

// ── 包动作 ──
const pkgRows = computed(() => buildPackageRows(store.packages as unknown as Record<string, unknown>[]))
const pkgRoleFilter = ref('all')
const pkgRoleCounts = computed(() => {
  const counts: Record<string, number> = { all: pkgRows.value.length }
  for (const p of pkgRows.value) {
    const role = p.roleList?.[0] || '—'
    counts[role] = (counts[role] ?? 0) + 1
  }
  return counts
})
const pkgRoleChips = computed(() => Object.keys(pkgRoleCounts.value))
const filteredPkgRows = computed(() => {
  if (pkgRoleFilter.value === 'all') return pkgRows.value
  return pkgRows.value.filter((p) => (p.roleList?.[0] || '—') === pkgRoleFilter.value)
})

const syncing = ref(false)
async function doSync() {
  syncing.value = true
  try {
    const r = await syncPackages({})
    const applied = (r?.applied ?? r?.would_apply ?? []).length
    const skipped = (r?.skipped ?? []).length
    const failed = (r?.failed ?? r?.would_fail ?? []).length
    showToast(`同步完成：更新 ${applied} · 跳过 ${skipped} · 失败 ${failed}${(r?.warnings ?? []).length ? ` · 警告 ${(r?.warnings ?? []).length}` : ''}`)
    await store.load(true)
  } catch (e) {
    showToast(e instanceof Error ? e.message : '同步失败', 'bad')
  } finally {
    syncing.value = false
  }
}

// 包详情抽屉（结构化）
const detailOpen = ref(false)
const detailBusy = ref(false)
const detailError = ref('')
const detail = ref<PkgDetail | null>(null)
const detailName = ref('')
let detailSeq = 0
async function doDetail(name: string) {
  const seq = ++detailSeq
  detailName.value = name
  detail.value = null
  detailError.value = ''
  detailOpen.value = true
  detailBusy.value = true
  try {
    const r = (await packageDetail(name)) as PkgDetail
    if (seq === detailSeq) detail.value = r
  } catch (e) {
    if (seq === detailSeq) detailError.value = e instanceof Error ? e.message : '包详情加载失败'
  } finally {
    if (seq === detailSeq) detailBusy.value = false
  }
}
const detailFiles = computed(() => Object.entries(detail.value?.files ?? {}))
async function reloadReferenced() {
  const insts = detail.value?.referenced_by ?? []
  if (insts.length === 0) {
    showToast('该包当前未被实例引用')
    return
  }
  let ok = 0
  for (const id of insts) {
    try {
      await reloadInstance(id)
      ok += 1
    } catch {
      /* 单个失败不阻断，结果汇总在 toast */
    }
  }
  showToast(`已重载 ${ok}/${insts.length} 个引用实例`)
}

// 复刻 / 回滚 / 解除托管（二次确认）
const cloneOpen = ref(false)
const cloneTarget = ref('')
const cloneNew = ref('')
const rbOpen = ref(false)
const rbTarget = ref('')
const rbVersion = ref('')
const detachAsk = ref('')
const cloning = ref(false)
const rbBusy = ref(false)
const detaching = ref(false)

function askClone(name: string) {
  cloneTarget.value = name
  cloneNew.value = `${name}-local`
  cloneOpen.value = true
}
async function doClone() {
  if (cloning.value) return
  cloning.value = true
  try {
    await store.clone(cloneTarget.value, cloneNew.value)
    cloneOpen.value = false
    showToast(`已复刻为本地脚本 ${cloneNew.value}`)
  } catch (e) {
    showToast(e instanceof Error ? e.message : '复刻失败', 'bad')
  } finally {
    cloning.value = false
  }
}
function askRollback(name: string, version: string) {
  rbTarget.value = name
  rbVersion.value = version
  rbOpen.value = true
}
async function doRollbackPkg() {
  if (rbBusy.value) return
  rbBusy.value = true
  try {
    await store.rollbackPkg(rbTarget.value, rbVersion.value)
    rbOpen.value = false
    showToast(`已回滚 ${rbTarget.value} → ${rbVersion.value}`)
  } catch (e) {
    showToast(e instanceof Error ? e.message : '回滚失败', 'bad')
  } finally {
    rbBusy.value = false
  }
}
async function confirmDetach() {
  const name = detachAsk.value
  if (!name || detaching.value) return
  detaching.value = true
  try {
    await store.detach(name)
    detachAsk.value = ''
    detailOpen.value = false
    showToast('已解除托管（原地，保留安装名与引用）')
  } catch (e) {
    showToast(e instanceof Error ? e.message : '解除托管失败', 'bad')
  } finally {
    detaching.value = false
  }
}

// ── C Lua 标准库（GET /lua/stdlib · POST /lua/stdlib/sync） ──
const stdlibPin = ref<'locked' | 'auto'>('locked')
const stdlibSyncing = ref(false)
const stdlibResult = ref('')
const stdlibAllowed = computed(() => caps.allow('lua_stdlib_sync'))
async function doSyncStdlib() {
  if (!stdlibAllowed.value) {
    showToast('能力位 lua_stdlib_sync 不可用（需 lua-http feature）', 'bad')
    return
  }
  stdlibSyncing.value = true
  stdlibResult.value = ''
  try {
    const r = await store.syncStdlibLib(stdlibPin.value === 'auto' ? 'auto' : undefined)
    stdlibResult.value = stdlibSyncSummary(r)
    showToast(`标准库已同步：${stdlibVersionLabel(r?.report?.version ?? store.stdlib?.version)}`)
  } catch (e) {
    showToast(e instanceof Error ? e.message : '标准库同步失败', 'bad')
  } finally {
    stdlibSyncing.value = false
  }
}

// ── D 本地包导入 / 移除（POST /lua/packages/import · POST /lua/packages/{install_name}/remove） ──
const importOpen = ref(false)
const importFile = ref<File | null>(null)
const importFileName = ref('')
const importSubset = ref('')
const importOverwrite = ref(false)
const importError = ref('')
const importResult = ref('')
const importing = ref(false)
function openImport() {
  importFile.value = null
  importFileName.value = ''
  importSubset.value = ''
  importOverwrite.value = false
  importError.value = ''
  importResult.value = ''
  importOpen.value = true
}
function onImportFile(e: Event) {
  const input = e.target as HTMLInputElement
  const f = input.files?.[0] ?? null
  if (f && f.size > 8 * 1024 * 1024) {
    importFile.value = null
    importFileName.value = ''
    importError.value = `文件过大（${(f.size / 1024 / 1024).toFixed(1)} MiB），导入上限 8 MiB`
    input.value = ''
    return
  }
  importError.value = ''
  importFile.value = f
  importFileName.value = f ? `${f.name} · ${Math.ceil(f.size / 1024)} KB` : ''
}
async function submitImport() {
  if (!importFile.value) {
    importError.value = '请先选择 .luapkg 或 .luabundle 文件'
    importResult.value = ''
    return
  }
  importing.value = true
  importError.value = ''
  importResult.value = ''
  try {
    const r = await store.importPkg(importFile.value, { subset: importSubset.value, overwrite: importOverwrite.value })
    const inst = Array.isArray(r.installed) ? r.installed.length : r.installed ? 1 : 0
    const failed = Array.isArray(r.failed) ? r.failed.length : r.failed ? 1 : 0
    const warns = r.warnings ?? []
    importResult.value = `trust=${r.trust ?? '—'} · installed=${inst} · failed=${failed} · warnings=${warns.length}${warns.length ? `（${warns.join('；')}）` : ''}`
    showToast(`已导入本地包（${r.trust ?? 'import'} · POST /api/v1/lua/packages/import）`)
  } catch (e) {
    importError.value = e instanceof Error ? e.message : '导入失败'
  } finally {
    importing.value = false
  }
}

const removeAsk = ref('')
const removeBlock = ref('')
const removeBlockRefs = ref<string[]>([])
const removing = ref(false)
function askRemove(p: PackageRow) {
  const refs = (p.refs || '').split(',').map((x) => x.trim()).filter(Boolean)
  if (refs.length) {
    removeBlock.value = p.install_name
    removeBlockRefs.value = refs
    return
  }
  removeAsk.value = p.install_name
}
async function confirmRemove() {
  const name = removeAsk.value
  if (!name) return
  removing.value = true
  try {
    await store.removePkg(name)
    removeAsk.value = ''
    showToast(`已移除 ${name}（POST /lua/packages/{install_name}/remove）`)
  } catch (e) {
    removeAsk.value = ''
    if (e instanceof ApiError && e.code === 'referenced') {
      const rb = (e.details as { referenced_by?: string[] } | undefined)?.referenced_by ?? []
      removeBlock.value = name
      removeBlockRefs.value = rb
    } else {
      showToast(e instanceof Error ? e.message : '移除失败', 'bad')
    }
  } finally {
    removing.value = false
  }
}

// 申请发布（本地导出：打包 .luapkg）
const publishOpen = ref(false)
const publishTarget = ref<PublishTarget | null>(null)
function openPublish(name: string) {
  publishTarget.value = { kind: 'script', id: name }
  publishOpen.value = true
}
</script>

<template>
  <PageHead title="脚本和包" sub="本地脚本与已安装托管包 · 脱离平台本地脚本照常运行；云端脚本请到「市场」浏览安装">
    <template #actions>
      <RouterLink class="btn" :to="{ name: 'market' }"><Icon name="store" />浏览脚本市场</RouterLink>
      <Button variant="primary" icon="plus" @click="createScript()">新建脚本</Button>
    </template>
  </PageHead>

  <Tabs v-model="tab" :tabs="tabs" label="脚本页签" />

  <div v-if="store.error" class="note warn" role="alert">{{ store.error }}<Button size="sm" @click="store.load(true)">重试</Button></div>
  <div v-if="store.loading && store.scripts.length === 0 && store.packages.length === 0" class="card card-b"><Skeleton :rows="4" /></div>

  <template v-else-if="tab === 'local'">
    <div class="toolbar">
      <input v-model="q" class="search" placeholder="搜索脚本" aria-label="搜索脚本" />
      <span class="spacer" />
      <span class="cell-sub">共 {{ filteredScripts.length }} 个本地脚本</span>
    </div>
    <div class="card">
      <div class="table-wrap">
        <table>
          <thead><tr><th>脚本</th><th>角色</th><th class="num">快照数</th><th>最近快照</th><th>引用实例</th><th>来源</th><th style="text-align: right">操作</th></tr></thead>
          <tbody>
            <tr v-for="s in filteredScripts" :key="s.name">
              <td class="mono cell-main">{{ s.name }}</td>
              <td><Tag>{{ s.role || '—' }}</Tag></td>
              <td class="num">{{ s.version_count }}</td>
              <td class="cell-sub">{{ latestTsText(s.latest_ts) }}</td>
              <td class="mono cell-sub">{{ (s.referenced_by ?? []).join(', ') || '—' }}</td>
              <td><Badge :tone="s.managed ? 'info' : 'off'">{{ s.managed ? 'Hub 托管' : '本地' }}</Badge></td>
              <td>
                <div class="row-actions">
                  <Button size="sm" icon="edit" @click="editScript(s.name)">编辑</Button>
                  <Button size="sm" icon="upload" @click="openPublish(s.name)">申请发布</Button>
                </div>
              </td>
            </tr>
            <tr v-if="filteredScripts.length === 0"><td colspan="7"><div class="muted-box">没有匹配的本地脚本；新建后在实例（luaClient/luaTransform/luaNorth）里引用</div></td></tr>
          </tbody>
        </table>
      </div>
    </div>
    <p class="note" style="margin-top: 12px">
      本地脚本是<b>脱离平台也能运行</b>的保底路径：直接在网关上编写、版本快照、热加载，不依赖脚本商店。
      保存走 <span class="mono">POST /lua/script/save</span>（覆盖前自动存版本快照）；<span class="mono">validate</span> 仅编译不执行（语法错误带行号）；
      历史版本 <span class="mono">/lua/script/versions</span> + 回滚 <span class="mono">/lua/script/rollback</span>。托管包目录只读（后端 409 package_managed）。
    </p>
  </template>

  <template v-else-if="tab === 'packages'">
    <div class="source-bar">
      <div class="grow">
        <div class="src-title"><Icon name="package" size="sm" />已安装的托管包 <Badge tone="ok">签名目录</Badge></div>
        <div class="url mono cell-sub">GET /api/v1/lua/packages · 同步走 POST /api/v1/lua/packages/sync（验签 + 逐文件 sha256）</div>
      </div>
      <Button icon="upload" title="POST /api/v1/lua/packages/import · .luapkg / .luabundle" @click="openImport()">导入本地包</Button>
      <Button :disabled="syncing" icon="cloud-download" @click="doSync()">{{ syncing ? '同步中…' : '同步' }}</Button>
    </div>
    <div class="toolbar">
      <button
        v-for="r in pkgRoleChips"
        :key="r"
        type="button"
        class="chip"
        :aria-pressed="pkgRoleFilter === r ? 'true' : 'false'"
        @click="pkgRoleFilter = r"
      >
        {{ r === 'all' ? '全部' : r }} <span class="n">{{ pkgRoleCounts[r] ?? 0 }}</span>
      </button>
    </div>
    <div class="card">
      <div class="table-wrap">
        <table>
          <thead><tr><th>包</th><th>版本</th><th>渠道</th><th>角色</th><th>信任</th><th>引用</th><th>修改</th><th style="text-align: right">操作</th></tr></thead>
          <tbody>
            <tr v-for="p in filteredPkgRows" :key="p.install_name">
              <td><span class="mono cell-main">{{ p.install_name }}</span><div class="cell-sub">{{ p.id }}</div></td>
              <td class="mono">{{ p.version }}</td>
              <td><Tag>{{ p.channel || 'stable' }}</Tag></td>
              <td class="cell-sub">{{ p.roles || '—' }}</td>
              <td class="cell-sub">{{ p.trust || '—' }}</td>
              <td class="mono cell-sub">{{ p.refs || '—' }}</td>
              <td><Badge :tone="p.modified ? 'warn' : 'off'">{{ p.modified ? '已修改' : '未改' }}</Badge></td>
              <td>
                <div class="row-actions">
                  <Button size="sm" icon="eye" @click="doDetail(p.install_name)">详情</Button>
                  <Button size="sm" icon="copy" @click="askClone(p.install_name)">复刻</Button>
                  <Button size="sm" icon="archive" @click="askRollback(p.install_name, p.version)">回滚</Button>
                  <Button size="sm" icon="unlink" @click="detachAsk = p.install_name">解除托管</Button>
                  <Button size="sm" variant="danger" icon="trash" @click="askRemove(p)">移除</Button>
                </div>
              </td>
            </tr>
            <tr v-if="filteredPkgRows.length === 0"><td colspan="8"><div class="muted-box">尚未安装托管包，请到云端市场浏览安装</div></td></tr>
          </tbody>
        </table>
      </div>
    </div>
    <p class="note" style="margin-top: 12px">
      托管包由商店签名分发，本地<b>只读</b>；要修改请用详情里的<b>复刻为本地</b>（生成新脚本名副本、保留原托管包），或高级动作<b>解除托管（原地）</b>（保留原安装名与引用关系，之后不再接收远程升级）。参数在<b>实例</b>上配置，不写回包。
      「导入本地包」走 <span class="mono">POST /api/v1/lua/packages/import</span>（.luapkg → trust=unsigned_import；.luabundle → signed_bundle，可带 packages 子集 / overwrite_modified）；行内「移除」走 <span class="mono">POST /api/v1/lua/packages/{install_name}/remove</span>，被实例引用 409 <span class="mono">referenced</span>（附 referenced_by）。
    </p>
  </template>

  <template v-else>
    <div class="source-bar">
      <div class="grow">
        <div class="src-title">
          <Icon name="layers" size="sm" />Lua 标准库 · _stdlib
          <Badge :tone="store.stdlib?.version ? 'ok' : 'off'">{{ stdlibVersionLabel(store.stdlib?.version) }}</Badge>
        </div>
        <div class="url mono cell-sub">GET /api/v1/lua/stdlib · POST /api/v1/lua/stdlib/sync · upstream https://rsiot.github.io/lualib/</div>
      </div>
      <div><div class="cell-sub">文件</div><div>{{ store.stdlib?.files.length ?? 0 }}</div></div>
      <div>
        <div class="cell-sub">pin</div>
        <select v-model="stdlibPin" class="mini-select" aria-label="同步 pin">
          <option value="locked">锁定当前版本</option>
          <option value="auto">跟随 latest（auto）</option>
        </select>
      </div>
      <Button
        variant="primary"
        icon="cloud-download"
        :disabled="stdlibSyncing || !stdlibAllowed"
        :title="stdlibAllowed ? '' : '能力位 lua_stdlib_sync 不可用（需 lua-http feature）'"
        @click="doSyncStdlib()"
      >
        {{ stdlibSyncing ? '同步中…' : '同步标准库' }}
      </Button>
    </div>
    <p v-if="!stdlibAllowed" class="note warn" role="alert">能力位 <span class="mono">lua_stdlib_sync</span> 不可用（需 lua-http feature）：标准库同步按钮已禁用。</p>
    <div v-if="store.stdlibError" class="note warn" role="alert">{{ store.stdlibError }}<Button size="sm" @click="store.loadStdlib()">重试</Button></div>
    <div v-else-if="store.stdlibLoading && !store.stdlib" class="card card-b"><Skeleton :rows="3" /></div>
    <template v-else>
      <p v-if="stdlibResult" class="note" role="status">同步完成（POST /api/v1/lua/stdlib/sync）：{{ stdlibResult }}</p>
      <div class="card">
        <div class="table-wrap">
          <table>
            <thead><tr><th>文件</th><th>路径</th><th>版本</th><th>来源</th></tr></thead>
            <tbody>
              <tr v-for="f in store.stdlib?.files ?? []" :key="f.path">
                <td class="mono cell-main">{{ f.name }}</td>
                <td class="mono cell-sub">{{ f.path }}</td>
                <td class="mono">{{ f.ver || '—' }}</td>
                <td><Badge :tone="stdlibSourceTone(f.source)">{{ f.source }}</Badge></td>
              </tr>
              <tr v-if="(store.stdlib?.files.length ?? 0) === 0"><td colspan="4"><div class="muted-box">标准库为空（无种子文件）</div></td></tr>
            </tbody>
          </table>
        </div>
      </div>
      <p class="note" style="margin-top: 12px">
        标准库随二进制种子文件（<span class="mono">seed</span>）内置，<span class="mono">synced</span> 文件由
        <span class="mono">POST /api/v1/lua/stdlib/sync</span> 更新（ed25519 验签 + 逐文件 sha256 + <span class="mono">_stdlib/</span> 原子替换，失败本地不动）。
        pin 缺省锁定本地已装版本（<span class="mono">"auto"</span> 显式跟随 latest，持久化 <span class="mono">lua_stdlib_pin</span>）；同步需 lua-http + 能力位
        <span class="mono">lua_stdlib_sync</span>（缺失时按钮禁用并给原因）。成功后批量 VM 级热加载运行中 Lua 实例（失败回退旧 VM），非运行实例记 skipped 不复活；返回
        report{added,updated,removed,version} 与 reloaded。
      </p>
    </template>
  </template>

  <!-- 编辑器抽屉 -->
  <Drawer :open="editorOpen" :title="isNew ? '新建脚本' : `脚本 · ${editName}`" icon="code" width="script" @close="editorOpen = false">
    <div v-if="!isNew && store.managedNames.has(editName)" class="note warn">该目录是 Hub 托管包（含 .package.json），只读；编辑请先「复刻为本地」或「解除托管」。</div>
    <div class="sec-title">基本信息</div>
    <div class="field">
      <label for="sc-name">脚本名</label>
      <input id="sc-name" v-model="editName" class="input" :readonly="!isNew" placeholder="[A-Za-z0-9_-]" />
    </div>
    <div v-if="isNew" class="field">
      <label for="sc-tpl">模板</label>
      <select id="sc-tpl" v-model="template" class="input" @change="applyTemplate()">
        <option value="collector">采集 collector</option>
        <option value="transform">加工 transform</option>
        <option value="north">北向 mqtt-north</option>
        <option value="blank">空白</option>
      </select>
    </div>
    <div class="field">
      <label>角色</label>
      <span>
        <span v-if="hint.role" class="tag managed">{{ hint.role }}</span>
        <span v-else class="badge bad">未声明 @role</span>
        <span class="cell-sub" style="margin-left: 8px">{{ hint.text }}</span>
      </span>
      <span class="help">角色由头部 <span class="mono">-- @role</span> 自动解析（不是独立持久化字段）</span>
    </div>

    <div class="sec-title">Lua 编辑器 <span class="cell-sub">CodeMirror 6（Lua 高亮）</span></div>
    <ScriptEditor v-model="content" :readonly="!isNew && store.managedNames.has(editName)" />

    <div class="toolbar" style="margin-top: 10px">
      <Button size="sm" icon="check" @click="doValidate()">校验</Button>
      <Button size="sm" icon="upload" :disabled="saving || (!isNew && store.managedNames.has(editName))" @click="doSave(false)">保存</Button>
      <Button v-if="logInst" size="sm" icon="refresh" :disabled="saving || (!isNew && store.managedNames.has(editName))" @click="doSave(true)">保存并重载</Button>
      <span v-if="store.validate" class="cell-sub">
        {{ store.validate.ok ? '校验通过' : validateMessage(store.validate.errors) }}
      </span>
    </div>

    <div class="sec-title">历史版本 <span class="cell-sub">GET /lua/script/versions → {ts, size} 时间戳快照</span></div>
    <div v-for="v in store.versions" :key="v.ts" class="ver-row">
      <span class="mono">{{ latestTsText(v.ts) }}</span>
      <span class="cell-sub">{{ v.size }} B</span>
      <span class="spacer" />
      <Button size="sm" @click="doRollback(v.ts)">回滚到此版本</Button>
    </div>
    <p v-if="store.versions.length === 0" class="cell-sub">尚无历史版本（首次保存后生成）</p>

    <div class="sec-title">实时运行反馈 <span class="cell-sub">关联实例后展示：日志 / 实时数据 / 告警 / 通讯报文</span></div>
    <div class="toolbar">
      <label for="sc-inst" class="cell-sub">关联实例</label>
      <select id="sc-inst" v-model="logInst" class="mini-select">
        <option value="">（未关联）</option>
        <option v-for="i in instances" :key="i" :value="i">{{ i }}</option>
      </select>
      <Button size="sm" icon="plus" @click="openTestInstance()">新建测试实例</Button>
    </div>
    <div class="tabs" role="tablist" aria-label="运行反馈页签" style="margin-top: 4px">
      <button
        v-for="t in [{ value: 'log', label: '日志' }, { value: 'rt', label: '实时数据' }, { value: 'alarm', label: '告警' }, { value: 'pkt', label: '通讯报文' }]"
        :key="t.value"
        type="button"
        role="tab"
        class="tab"
        :aria-selected="fbTab === t.value ? 'true' : 'false'"
        @click="fbTab = t.value as 'log' | 'rt' | 'alarm' | 'pkt'"
      >
        {{ t.label }}
      </button>
    </div>
    <div v-if="!logInst" class="muted-box" style="margin-top: 8px">
      {{ isNew ? '保存脚本后尚未关联运行实例' : '脚本已保存，尚未关联运行实例' }}。关联实例后展示日志、实时数据、告警与通讯报文；也可点上方「新建测试实例」。
    </div>
    <template v-else>
      <p v-if="fbError" class="note warn" role="alert">{{ fbError }}</p>
      <p v-if="fbBusy" class="cell-sub">加载中…</p>
      <div v-if="fbTab === 'log'" class="stream" style="max-height: 190px">
        <div v-for="(l, i) in fbLogs.slice(0, 50)" :key="i" class="log-row">
          <span class="ts">{{ fmtTime(l.ts) }}</span>
          <span :class="`lv ${(l.level ?? 'info').toLowerCase()}`">{{ (l.level ?? 'INFO').toUpperCase() }}</span>
          <span class="msg">{{ l.message }}</span>
        </div>
        <div v-if="fbLogs.length === 0" class="muted-box">该实例暂无日志</div>
      </div>
      <div v-else-if="fbTab === 'rt'" class="table-wrap">
        <table>
          <thead><tr><th>变量</th><th class="num">数值</th><th>质量</th></tr></thead>
          <tbody>
            <tr v-for="r in fbRt" :key="r.key"><td class="mono">{{ r.key }}</td><td class="num">{{ r.value }}</td><td class="cell-sub">{{ r.quality }}</td></tr>
            <tr v-if="fbRt.length === 0"><td colspan="3"><div class="muted-box">该实例当前无实时点位（加工/北向/系统实例无直接设备点位）</div></td></tr>
          </tbody>
        </table>
      </div>
      <div v-else-if="fbTab === 'alarm'" class="table-wrap">
        <table>
          <thead><tr><th>等级</th><th>键</th><th>消息</th></tr></thead>
          <tbody>
            <tr v-for="a in fbAlarms" :key="a.key">
              <td><Badge :tone="a.level === 'error' ? 'bad' : a.level === 'warn' ? 'warn' : 'info'">{{ a.level === 'error' ? 'P1' : a.level === 'warn' ? 'P3' : 'P4' }}</Badge></td>
              <td class="mono">{{ a.key }}</td>
              <td>{{ a.message }}</td>
            </tr>
            <tr v-if="fbAlarms.length === 0"><td colspan="3"><div class="muted-box">该实例当前无活跃告警</div></td></tr>
          </tbody>
        </table>
      </div>
      <div v-else class="table-wrap">
        <table>
          <thead><tr><th>向</th><th class="num">长</th><th>报文（hex）</th><th>ASCII</th><th>时间</th></tr></thead>
          <tbody>
            <tr v-for="(p, i) in fbPkts.slice(0, 50)" :key="i">
              <td class="mono">{{ p.dir }}</td><td class="num">{{ p.len }} B</td>
              <td class="mono cell-sub" :title="p.hex">{{ p.hex }}</td>
              <td class="mono cell-sub">{{ p.ascii }}</td><td class="cell-sub">{{ p.ts }}</td>
            </tr>
            <tr v-if="fbPkts.length === 0"><td colspan="5"><div class="muted-box">该实例无通讯报文（加工/北向/系统实例不收发报文；采集实例需先在实例详情激活抓样）</div></td></tr>
          </tbody>
        </table>
      </div>
    </template>
    <p class="note" style="margin-top: 10px">
      边界：本地脚本当前没有浏览器内执行/试运行；<span class="mono">validate</span> 仅编译不执行（语法错误带行号），角色契约缺失只作 warning——保存前由头部 <span class="mono">@role</span> 与必需函数启发式拦截，权威拒载仍由实例启动期 dry-run 承担。
    </p>

    <template #footer>
      <Button @click="editorOpen = false">关闭</Button>
    </template>
  </Drawer>

  <!-- 托管包详情（结构化抽屉） -->
  <Drawer
    :open="detailOpen"
    :title="detail ? `${detail.manifest?.name || detail.install_name}` : '包详情'"
    :sub="detail ? `${detail.install_name} · ${detail.version || ''} ${detail.channel ? '· ' + detail.channel : ''}` : detailName"
    icon="package"
    width="normal"
    @close="detailOpen = false"
  >
    <div v-if="detailBusy" class="card-b"><Skeleton :rows="4" /></div>
    <div v-else-if="detailError" class="note warn" role="alert">{{ detailError }}<Button size="sm" @click="doDetail(detailName)">重试</Button></div>
    <template v-else-if="detail">
      <div class="sec-title">声明</div>
      <div class="field"><label>本地状态</label><span><Badge tone="ok">已安装 {{ detail.version }}</Badge> <Badge v-if="detail.modified" tone="warn">本地已修改</Badge></span></div>
      <div class="field"><label>包</label><span class="mono cell-sub">{{ detail.id }} · {{ detail.kind }}</span></div>
      <div class="field"><label>角色 / 权限</label><span><Tag v-for="r in detail.roles ?? []" :key="r">{{ r }}</Tag> <Tag v-for="p in detail.manifest?.permissions ?? []" :key="p">{{ p }}</Tag></span></div>
      <div class="field"><label>来源 / 信任</label><span><Badge tone="ok">{{ detail.trust || '签名目录' }}</Badge> <span class="cell-sub">{{ detail.source || '' }}</span></span></div>
      <div class="field"><label>引用实例</label><span class="mono cell-sub">{{ (detail.referenced_by ?? []).join('、') || '—（未被实例引用）' }}</span></div>
      <div class="sec-title">说明</div>
      <p class="cell-sub" style="font-size: 13px">{{ detail.manifest?.description || '（manifest 未提供描述）' }}</p>
      <div class="sec-title">文件完整性 <span class="cell-sub">manifest {{ (detail.manifest_sha256 || '').slice(0, 8) }}… · artifact {{ (detail.artifact_sha256 || '').slice(0, 8) }}…</span></div>
      <div v-for="[path, hash] in detailFiles" :key="path" style="display: flex; justify-content: space-between; gap: 12px; padding: 4px 0">
        <span class="mono cell-sub">{{ path }}</span><span class="hash mono cell-sub">{{ String(hash).slice(0, 12) }}…</span>
      </div>
      <p v-if="detailFiles.length === 0" class="cell-sub">无文件清单</p>
      <p class="note" style="margin-top: 10px">托管包只读；参数在实例上配置，不写回包。可「复刻为本地」（新脚本名副本，原包保留）或「解除托管（原地）」（保留安装名与引用）。</p>
    </template>
    <template #footer>
      <Button @click="detailOpen = false">关闭</Button>
      <template v-if="detail">
        <Button icon="refresh" @click="reloadReferenced()">重载引用实例</Button>
        <Button variant="danger" icon="unlink" @click="detachAsk = detail.install_name || detailName">解除托管</Button>
        <Button variant="primary" icon="copy" @click="askClone(detail.install_name || detailName)">复刻为本地</Button>
      </template>
    </template>
  </Drawer>

  <PublishDrawer :open="publishOpen" :target="publishTarget" @close="publishOpen = false" />

  <Modal :open="cloneOpen" title="复刻为本地" icon="copy" :busy="cloning" confirm-text="复刻" @cancel="cloneOpen = false" @confirm="doClone">
    <p class="cell-sub" style="font-size: 13px">复制整包为新本地脚本并去掉 .package.json；原托管包保留，仍可接收升级。</p>
    <div class="field"><label for="cl-new">新脚本名</label><input id="cl-new" v-model="cloneNew" class="input" /></div>
  </Modal>

  <Modal :open="rbOpen" title="回滚托管包版本" icon="archive" :busy="rbBusy" confirm-text="回滚" @cancel="rbOpen = false" @confirm="doRollbackPkg">
    <div class="field"><label for="rb-ver">目标版本</label><input id="rb-ver" v-model="rbVersion" class="input" /></div>
  </Modal>

  <Modal
    :open="!!detachAsk"
    :title="`解除托管（原地） · ${detachAsk}`"
    icon="unlink"
    danger
    :busy="detaching"
    confirm-text="确认解除托管"
    @cancel="detachAsk = ''"
    @confirm="confirmDetach"
  >
    <p class="cell-sub" style="font-size: 13px">
      保留原安装名 <span class="mono">{{ detachAsk }}</span> 与所有实例引用关系，删除 <span class="mono">.package.json</span> sidecar，脚本转为本地可编辑；原 Hub 包后续升级不再作用于它。
    </p>
    <p class="note warn" style="margin-top: 10px">这是高级动作：原托管版本后续升级不再作用于它；保留原安装名与引用关系，不会生成副本。需要保留托管版本同时修改时，请改用「复刻为本地」。</p>
  </Modal>

  <!-- D 导入本地包 -->
  <Modal
    :open="importOpen"
    title="导入本地包"
    icon="upload"
    confirm-text="导入并验签"
    :busy="importing"
    @cancel="importOpen = false"
    @confirm="submitImport"
  >
    <p class="cell-sub" style="font-size: 13px">
      POST /api/v1/lua/packages/import（raw body）· <span class="mono">.luapkg</span> 单包 → <span class="mono">trust=unsigned_import</span>；
      <span class="mono">.luabundle</span> 签名包集 → <span class="mono">trust=signed_bundle</span>（query 可带 packages=id@ver 子集与 overwrite_modified）。
      导入不走 Hub 目录，不校验 publisher 白名单。
    </p>
    <label class="drop-zone" for="pkg-file" style="margin-top: 12px">
      <Icon name="upload" />
      <input id="pkg-file" type="file" accept=".luapkg,.luabundle" @change="onImportFile" />
      <span>选择 .luapkg 或 .luabundle 文件（≤ 8 MiB）</span>
      <span class="mono cell-sub">{{ importFileName || '未选择文件' }}</span>
    </label>
    <div class="field">
      <label for="pkg-subset">bundle 子集（可选）</label>
      <input id="pkg-subset" v-model="importSubset" class="input mono" placeholder="id@ver,id@ver（仅 .luabundle）" />
    </div>
    <div class="field">
      <label for="pkg-overwrite">覆盖本地修改</label>
      <label class="rt-opt" style="display: flex; align-items: center; gap: 6px; font-size: 12px">
        <input id="pkg-overwrite" v-model="importOverwrite" type="checkbox" /> overwrite_modified=true
      </label>
    </div>
    <p v-if="importError" class="note warn" role="alert">{{ importError }}</p>
    <p v-if="importResult" class="note" role="status">导入完成：{{ importResult }}（POST /api/v1/lua/packages/import）</p>
  </Modal>

  <!-- D 移除被引用阻断说明 -->
  <Modal
    :open="!!removeBlock"
    :title="`无法移除 ${removeBlock}`"
    icon="alert"
    confirm-text="知道了"
    @cancel="removeBlock = ''"
    @confirm="removeBlock = ''"
  >
    <p class="cell-sub" style="font-size: 13px">
      该托管包仍被实例引用：409 <span class="mono">referenced</span>（referenced_by: <b>{{ removeBlockRefs.join(', ') || '—' }}</b>）。
      请先在实例中解除引用，或改用「复刻为本地」/「解除托管」，再执行移除。
    </p>
    <p class="cell-sub" style="margin-top: 6px">POST /api/v1/lua/packages/{install_name}/remove → 409 referenced</p>
  </Modal>

  <!-- D 移除确认 -->
  <Modal
    :open="!!removeAsk"
    :title="`移除托管包 · ${removeAsk}`"
    icon="trash"
    danger
    confirm-text="移除"
    :busy="removing"
    @cancel="removeAsk = ''"
    @confirm="confirmRemove"
  >
    <p class="cell-sub" style="font-size: 13px">
      将删除安装目录 <span class="mono">scripts/{{ removeAsk }}</span>（POST /api/v1/lua/packages/{{ removeAsk }}/remove）。版本缓存保留（可重装）；仅删除本地安装，不影响 Hub 目录。
    </p>
  </Modal>

  <Toast :show="toast.show" :message="toast.message" :tone="toast.tone" />
</template>
