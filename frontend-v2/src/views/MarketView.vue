<script setup lang="ts">
// 云端市场（AUV2-T11；FIX4）：脚本市场(Hub)/设备模型市场(DMP) 双 Tab，各自源状态条/子类型/状态/排序/卡片列表/安装；
// 安装前预检（sync dry_run）/复刻为本地（新 ID + 模型可选 retarget）/解除托管（二次确认）/我的发布（本地导出入口）。
import { computed, onMounted, ref, watch } from 'vue'
import { useRoute } from 'vue-router'
import PageHead from '../components/ui/PageHead.vue'
import Button from '../components/ui/Button.vue'
import Tabs from '../components/ui/Tabs.vue'
import Chip from '../components/ui/Chip.vue'
import Tag from '../components/ui/Tag.vue'
import Badge from '../components/ui/Badge.vue'
import Search from '../components/ui/Search.vue'
import Segmented from '../components/ui/Segmented.vue'
import Drawer from '../components/ui/Drawer.vue'
import Modal from '../components/ui/Modal.vue'
import Toast from '../components/ui/Toast.vue'
import Skeleton from '../components/ui/Skeleton.vue'
import Icon from '../components/ui/Icon.vue'
import EmptyState from '../components/ui/EmptyState.vue'
import PublishDrawer from '../components/domain/PublishDrawer.vue'
import { useMarketStore } from '../stores/market'
import { countBy, modelStatus, modelSubtypes, scriptStatus, scriptSubtypes, type ModelItem, type ScriptItem } from '../lib/marketModel'
import { fmtInt } from '../lib/format'
import { useCapsStore } from '../stores/caps'
import { marketGate } from '../lib/capsModel'
import { dryRunPackages, detachPackage } from '../api/scripts'
import { cloneScriptPackage } from '../api/market'
import { cloneModel, detachModel, fetchModel, retarget } from '../api/models'
import { useToast } from '../lib/toast'

const store = useMarketStore()
const caps = useCapsStore()
/** 市场门禁（FIX2）：能力位 lua_package_market / devmodel_market；不可用时给原因并禁用入口，不把 404 当空目录。 */
const gate = computed(() => marketGate(tab.value === 'scripts' ? 'scripts' : 'models', caps.capabilities))
const route = useRoute()
const tab = ref(route.query.tab === 'models' ? 'models' : 'scripts')
const subtype = ref('all')
const status = ref('all')
const q = ref('')
const sortBy = ref<'name' | 'version'>('name')
const view = ref('cards')
const projection = ref('rs-iot-edge@3')
const { toast, showToast } = useToast(3200)
/** RV-19：动作防重（弹窗 busy / 按钮禁用）。 */
const cloning = ref(false)
const detaching = ref(false)
const installingId = ref('')
const pullingId = ref('')

onMounted(() => {
  void caps.load().then(() => {
    if (caps.allow('lua_package_market')) void store.loadScripts()
    // DMP 目录按需加载（FIX6）：未配置平台时首页落在脚本 Tab，不发起必然 400 的请求
    if (tab.value === 'models' && caps.allow('devmodel_market') && !store.modelsLoaded) void store.loadModels(projection.value)
  })
})

// 切市场：子类型/状态/搜索复位
watch(tab, (now) => {
  subtype.value = 'all'
  status.value = 'all'
  q.value = ''
  if (now === 'models' && caps.allow('devmodel_market') && !store.modelsLoaded) void store.loadModels(projection.value)
})

const tabs = computed(() => [
  { value: 'scripts', label: '脚本市场（Hub）', count: store.scriptCount },
  { value: 'models', label: '设备模型市场（DMP）', count: store.modelCount },
])

const scripts = computed(() => store.scriptCatalog.items)
const models = computed(() => store.modelCatalog.items)

const subtypes = computed(() =>
  tab.value === 'scripts' ? scriptSubtypes(scripts.value) : modelSubtypes(models.value),
)

function scriptMatches(s: ScriptItem): boolean {
  if (subtype.value !== 'all' && !(s.roles ?? []).includes(subtype.value)) return false
  const st = scriptStatus(s)
  if (status.value !== 'all' && st !== status.value) return false
  const needle = q.value.trim().toLowerCase()
  return !needle || `${s.id} ${s.publisher} ${(s.roles ?? []).join(' ')}`.toLowerCase().includes(needle)
}
function modelMatches(m: ModelItem): boolean {
  if (subtype.value !== 'all' && m.category !== subtype.value) return false
  const st = modelStatus(m)
  if (status.value !== 'all' && st !== status.value) return false
  const needle = q.value.trim().toLowerCase()
  return !needle || `${m.model_code} ${m.vendor} ${m.name ?? ''} ${m.desc ?? ''} ${m.category}`.toLowerCase().includes(needle)
}

const filteredScripts = computed(() => {
  const list = scripts.value.filter(scriptMatches)
  return sortBy.value === 'name' ? [...list].sort((a, b) => a.id.localeCompare(b.id)) : [...list].sort((a, b) => b.version.localeCompare(a.version))
})
const filteredModels = computed(() => {
  const list = models.value.filter(modelMatches)
  return sortBy.value === 'name' ? [...list].sort((a, b) => a.model_code.localeCompare(b.model_code)) : [...list].sort((a, b) => b.revision - a.revision)
})

const statusCounts = computed(() =>
  tab.value === 'scripts' ? countBy(scripts.value.map(scriptStatus)) : countBy(models.value.map(modelStatus)),
)
const STATUSES = ['全部', '已安装', '可升级', '未安装', '未授权'] as const

// 详情抽屉
const detailOpen = ref(false)
const detailScript = ref<ScriptItem | null>(null)
const detailModel = ref<ModelItem | null>(null)

function openScript(s: ScriptItem) {
  preflightSeq++
  detailScript.value = s
  detailModel.value = null
  preflight.value = null
  detailOpen.value = true
}
function openModel(m: ModelItem) {
  preflightSeq++
  detailModel.value = m
  detailScript.value = null
  preflight.value = null
  detailOpen.value = true
}

// ── 安装前预检（sync dry_run：不落盘） ──
const preflight = ref<{ ok: boolean; lines: string[]; busy?: boolean } | null>(null)
let preflightSeq = 0
async function runPreflight(s: ScriptItem) {
  const seq = ++preflightSeq
  preflight.value = { ok: false, lines: ['预检中…'], busy: true }
  try {
    const r = await dryRunPackages(`${s.id}@${s.version}`)
    if (seq !== preflightSeq) return
    const apply = (r?.would_apply ?? r?.applied ?? []) as { id?: string; install_name?: string; version?: string }[]
    const fail = (r?.would_fail ?? r?.failed ?? []) as { id?: string; install_name?: string; message?: string }[]
    const lines: string[] = []
    lines.push(`包 ${s.id} @${s.version}（publisher：${s.publisher}，白名单：${s.allowed ? '通过' : '拒绝'}）`)
    lines.push(apply.length ? `将安装：${apply.map((x) => `${x.id ?? x.install_name ?? s.id} ${x.version ?? ''}`).join('、')}` : '将安装：无变更（已是最新或跳过）')
    if (fail.length) lines.push(`将失败：${fail.map((x) => `${x.id ?? x.install_name ?? s.id}（${x.message ?? '拒绝'}）`).join('；')}`)
    for (const w of r?.warnings ?? []) lines.push(`警告：${w}`)
    preflight.value = { ok: s.allowed && fail.length === 0, lines }
  } catch (e) {
    if (seq !== preflightSeq) return
    preflight.value = { ok: false, lines: [`预检失败：${e instanceof Error ? e.message : '未知错误'}`] }
  }
}

// ── 复刻为本地 / 解除托管 ──
const installNameOf = (id: string) => id.replace('/', '__')
const cloneAsk = ref<{ kind: 'script' | 'model'; item: ScriptItem | ModelItem } | null>(null)
const cloneNew = ref('')
const cloneRetarget = ref(false)
function openClone(kind: 'script' | 'model', item: ScriptItem | ModelItem) {
  cloneAsk.value = { kind, item }
  cloneNew.value =
    kind === 'script' ? `${(item as ScriptItem).id.split('/').pop()}-local` : `${(item as ModelItem).model_id}-local`
  cloneRetarget.value = false
}
async function confirmClone() {
  const ask = cloneAsk.value
  if (!ask || cloning.value) return
  const newId = cloneNew.value.trim()
  if (!newId) {
    showToast('新 ID 不能为空', 'bad')
    return
  }
  cloning.value = true
  try {
    if (ask.kind === 'script') {
      const s = ask.item as ScriptItem
      await cloneScriptPackage(installNameOf(s.id), newId)
      showToast(`已复刻为本地脚本 ${newId}（原托管包 ${s.id} 保留）`)
      await store.loadScripts()
    } else {
      const m = ask.item as ModelItem
      const resp = await fetchModel(m.model_id)
      const model = Object.values(resp ?? {})[0]
      if (!model) throw new Error('未找到已安装模型详情（请先安装到本网关）')
      await cloneModel(m.model_id, newId)
      let moved = 0
      let restart = false
      if (cloneRetarget.value) {
        const r = await retarget({ from_model: m.model_id, to_model: newId })
        moved = r?.retargeted ?? 0
        restart = !!r?.restart_required
      }
      showToast(
        `已复刻为本地模型 ${newId}（原托管版本保留）` +
          (moved ? `；${moved} 台设备已 retarget${restart ? '，运行中实例需重启' : ''}` : ''),
      )
      await store.loadModels(projection.value)
    }
    cloneAsk.value = null
    detailOpen.value = false
  } catch (e) {
    showToast(e instanceof Error ? e.message : '复刻失败', 'bad')
  } finally {
    cloning.value = false
  }
}

const detachAsk = ref<{ kind: 'script' | 'model'; item: ScriptItem | ModelItem } | null>(null)
async function confirmDetach() {
  const ask = detachAsk.value
  if (!ask || detaching.value) return
  detaching.value = true
  try {
    if (ask.kind === 'script') {
      const s = ask.item as ScriptItem
      await detachPackage(installNameOf(s.id))
      showToast('已解除托管：保留原安装名与引用关系，后续远程升级不再作用，已可在本地脚本中编辑')
      await store.loadScripts()
    } else {
      const m = ask.item as ModelItem
      await detachModel(m.model_id)
      showToast(`已解除托管（原地）：保留 model_id ${m.model_id} 与引用关系；后续平台升级不再作用，模型转为本地可编辑`)
      await store.loadModels(projection.value)
    }
    detachAsk.value = null
    detailOpen.value = false
  } catch (e) {
    showToast(e instanceof Error ? e.message : '解除托管失败', 'bad')
  } finally {
    detaching.value = false
  }
}

const publishOpen = ref(false)

async function doInstallScript(s: ScriptItem) {
  if (!s.allowed) {
    showToast('publisher 不在信任白名单，安装会被拒绝', 'bad')
    return
  }
  if (installingId.value) return
  const key = `${s.id}@${s.version}`
  installingId.value = key
  try {
    const installed = await store.install(key)
    showToast(`已安装 ${installed.join(', ') || s.id}，可在采集实例中引用`)
    preflight.value = null
    detailOpen.value = false
    await store.loadScripts()
  } catch (e) {
    showToast(e instanceof Error ? e.message : '安装失败', 'bad')
  } finally {
    installingId.value = ''
  }
}

async function doPullModel(m: ModelItem) {
  if (pullingId.value) return
  pullingId.value = m.model_code
  try {
    const n = await store.pull({ projection: projection.value, models: [m.model_code] })
    showToast(`已拉取 ${m.model_code}（${n} 个模型落库）`)
  } catch (e) {
    showToast(e instanceof Error ? e.message : '拉取失败', 'bad')
  } finally {
    pullingId.value = ''
  }
}
</script>

<template>
  <PageHead title="云端市场" sub="脚本商店（Hub）与设备模型平台（DMP）· 两个市场独立 Tab、独立信任与安装语义；安装后为托管只读">
    <template #actions>
      <Button icon="upload" @click="publishOpen = true">我的发布</Button>
    </template>
  </PageHead>

  <Tabs v-model="tab" :tabs="tabs" label="市场域" />

  <!-- 源状态条 -->
  <div v-if="tab === 'scripts'" class="source-bar">
    <div class="grow">
      <div class="src-title"><Icon name="store" size="sm" />脚本市场（Hub）
        <Badge :tone="!gate.ok ? 'warn' : store.scriptError ? 'bad' : 'ok'">{{ !gate.ok ? '不可用' : store.scriptError ? '不可达' : '已连接' }}</Badge>
      </div>
      <div class="url mono cell-sub">GET /api/v1/lua/packages/catalog · channel={{ store.scriptCatalog.channel || 'stable' }} · {{ store.scriptCount }} 个条目</div>
    </div>
    <Button icon="refresh" :disabled="!gate.ok" @click="store.loadScripts()">刷新</Button>
  </div>
  <div v-else class="source-bar">
    <div class="grow">
      <div class="src-title"><Icon name="cloud" size="sm" />设备模型市场（DMP）
        <Badge :tone="!gate.ok ? 'warn' : store.modelError ? 'bad' : 'ok'">{{ !gate.ok ? '不可用' : store.modelError ? '不可达' : '已连接' }}</Badge>
      </div>
      <div class="url mono cell-sub">GET /api/v1/devmodel/catalog?projection={{ projection }} · {{ store.modelCount }} 个型号</div>
    </div>
    <label class="cell-sub" for="mk-proj">消费投影</label>
    <input id="mk-proj" v-model="projection" class="input" style="width: 150px" @change="store.loadModels(projection)" />
    <Button icon="refresh" :disabled="!gate.ok" @click="store.loadModels(projection)">刷新</Button>
  </div>

  <div v-if="!gate.ok" class="note warn" role="alert">{{ gate.reason }}</div>
  <div v-else-if="tab === 'scripts' && store.scriptError" class="note warn" role="alert">
    Hub 不可达：检查 catalog_url / 网络（{{ store.scriptError }}）。<Button size="sm" @click="store.loadScripts()">重试</Button>
  </div>
  <div v-else-if="tab === 'models' && store.modelErrorCode === 'catalog_invalid'" class="note warn" role="alert">
    未配置设备模型平台（服务端 <span class="mono">devmodel_catalog_url</span> 为空）：本地模型与设备注册请到「设备模型」页管理；配置 DMP 目录源并重启后此处可浏览云端型号。
  </div>
  <div v-else-if="tab === 'models' && store.modelError" class="note warn" role="alert">
    平台不可达：检查 DMP 地址与消费投影（{{ store.modelError }}）。<Button size="sm" @click="store.loadModels(projection)">重试</Button>
  </div>

  <div class="toolbar">
    <Chip v-for="st in STATUSES" :key="st" :pressed="status === (st === '全部' ? 'all' : st)" :count="statusCounts[st] ?? 0" @click="status = st === '全部' ? 'all' : st">{{ st }}</Chip>
    <span class="spacer" />
    <select v-model="sortBy" class="mini-select" aria-label="排序">
      <option value="name">名称</option>
      <option value="version">最新</option>
    </select>
    <Segmented v-model="view" :options="[{ value: 'cards', label: '卡片' }, { value: 'list', label: '列表' }]" label="视图" />
    <Search v-model="q" placeholder="搜索名称 / 发布者" label="搜索市场" />
  </div>

  <div class="toolbar" style="margin-bottom: 12px">
    <span class="cell-sub">{{ tab === 'scripts' ? '角色' : '品类' }}</span>
    <Chip v-for="s in subtypes" :key="s.value" :pressed="subtype === s.value" :count="s.count" @click="subtype = s.value">{{ s.label }}</Chip>
  </div>

  <div v-if="tab === 'scripts' ? store.scriptLoading && scripts.length === 0 : store.modelLoading && models.length === 0" class="card card-b"><Skeleton :rows="4" /></div>

  <template v-else-if="tab === 'scripts'">
    <div v-if="filteredScripts.length === 0"><EmptyState title="没有匹配的脚本包" message="切换状态/角色或清空搜索；Hub 未配置时目录为空" /></div>
    <div v-else-if="view === 'cards'" class="mkt-grid">
      <article v-for="s in filteredScripts" :key="s.id" class="mkt-card" :class="{ blocked: !s.allowed }" @click="openScript(s)">
        <div class="mkt-top">
          <span class="mkt-icon">{{ s.roles[0]?.slice(0, 3).toUpperCase() || 'PKG' }}</span>
          <div><div class="mkt-name">{{ s.id.split('/').pop() }}</div><div class="mkt-id">{{ s.id }}</div></div>
          <Badge :tone="scriptStatus(s) === '已安装' ? 'ok' : scriptStatus(s) === '未授权' ? 'bad' : 'info'">{{ scriptStatus(s) }}</Badge>
        </div>
        <div class="mkt-meta"><Tag>{{ s.roles.join(' / ') || '—' }}</Tag><span>v{{ s.version }}</span><span class="mono">{{ s.channel }}</span><span>{{ fmtInt(s.size) }} B</span></div>
        <div class="mkt-foot">
          <span class="cell-sub">商店 · {{ s.publisher }}</span>
          <div class="mkt-actions">
            <Button v-if="scriptStatus(s) === '已安装' || scriptStatus(s) === '可升级'" size="sm" icon="copy" @click.stop="openClone('script', s)">复刻本地</Button>
            <Button size="sm" variant="primary" :disabled="!gate.ok || !s.allowed || scriptStatus(s) === '已安装' || !!installingId" @click.stop="doInstallScript(s)">{{ scriptStatus(s) === '可升级' ? '升级' : scriptStatus(s) === '已安装' ? '已安装' : '安装' }}</Button>
          </div>
        </div>
      </article>
    </div>
    <div v-else class="card"><div class="table-wrap"><table>
      <thead><tr><th>名称</th><th>发布者</th><th>版本</th><th>角色</th><th>状态</th><th style="text-align: right">操作</th></tr></thead>
      <tbody>
        <tr v-for="s in filteredScripts" :key="s.id">
          <td class="mono cell-main">{{ s.id }}</td><td>{{ s.publisher }}</td><td class="mono">{{ s.version }}</td>
          <td class="cell-sub">{{ s.roles.join(' / ') }}</td>
          <td><Badge :tone="scriptStatus(s) === '已安装' ? 'ok' : scriptStatus(s) === '未授权' ? 'bad' : 'info'">{{ scriptStatus(s) }}</Badge></td>
          <td><div class="row-actions">
            <Button v-if="scriptStatus(s) === '已安装' || scriptStatus(s) === '可升级'" size="sm" icon="copy" @click="openClone('script', s)">复刻本地</Button>
            <Button size="sm" :disabled="!gate.ok || !s.allowed || scriptStatus(s) === '已安装' || !!installingId" @click="doInstallScript(s)">安装</Button>
          </div></td>
        </tr>
      </tbody>
    </table></div></div>
  </template>

  <template v-else>
    <div v-if="filteredModels.length === 0"><EmptyState title="没有匹配的型号" message="切换状态/品类或清空搜索；DMP 未配置时目录为空" /></div>
    <div v-else-if="view === 'cards'" class="mkt-grid">
      <article v-for="m in filteredModels" :key="m.model_id" class="mkt-card" @click="openModel(m)">
        <div class="mkt-top">
          <span class="mkt-icon">{{ m.category.slice(0, 3).toUpperCase() }}</span>
          <div><div class="mkt-name">{{ m.name || m.model_code }}</div><div class="mkt-id">{{ m.model_id }}</div></div>
          <Badge :tone="m.synced ? 'ok' : 'info'">{{ modelStatus(m) }}</Badge>
        </div>
        <div class="mkt-meta"><Tag>{{ m.category }}</Tag><span>rev {{ m.revision }}</span><span>{{ m.vendor }}</span><span>{{ m.points }} 点</span></div>
        <div class="mkt-foot">
          <span class="cell-sub">设备模型平台</span>
          <div class="mkt-actions">
            <Button v-if="m.synced" size="sm" icon="copy" @click.stop="openClone('model', m)">复刻本地</Button>
            <Button size="sm" variant="primary" :disabled="!gate.ok || m.synced || !!pullingId" @click.stop="doPullModel(m)">{{ m.synced ? '已安装' : '安装到本网关' }}</Button>
          </div>
        </div>
      </article>
    </div>
    <div v-else class="card"><div class="table-wrap"><table>
      <thead><tr><th>型号</th><th>厂商</th><th>品类</th><th class="num">修订</th><th class="num">点数</th><th>状态</th><th style="text-align: right">操作</th></tr></thead>
      <tbody>
        <tr v-for="m in filteredModels" :key="m.model_id">
          <td><span class="mono cell-main">{{ m.model_code }}</span><div class="cell-sub">{{ m.model_id }}</div></td>
          <td>{{ m.vendor }}</td><td class="cell-sub">{{ m.category }}</td><td class="num">{{ m.revision }}</td><td class="num">{{ m.points }}</td>
          <td><Badge :tone="m.synced ? 'ok' : 'info'">{{ modelStatus(m) }}</Badge></td>
          <td><div class="row-actions">
            <Button v-if="m.synced" size="sm" icon="copy" @click="openClone('model', m)">复刻本地</Button>
            <Button size="sm" :disabled="!gate.ok || m.synced || !!pullingId" @click="doPullModel(m)">拉取</Button>
          </div></td>
        </tr>
      </tbody>
    </table></div></div>
  </template>

  <Drawer :open="detailOpen" :title="detailScript ? detailScript.id : detailModel ? detailModel.model_code : '详情'" icon="store" width="normal" @close="detailOpen = false">
    <template v-if="detailScript">
      <div class="field"><label>发布者</label><span>{{ detailScript.publisher }}</span></div>
      <div class="field"><label>版本</label><span class="mono">{{ detailScript.version }} · {{ detailScript.channel }}</span></div>
      <div class="field"><label>角色</label><span>{{ detailScript.roles.join(' / ') }}</span></div>
      <div class="field"><label>大小</label><span>{{ fmtInt(detailScript.size) }} B</span></div>
      <div class="field"><label>已安装版本</label><span class="mono">{{ detailScript.installed_version || '—' }}</span></div>
      <p class="note">安装复用 <span class="mono">POST /lua/packages/sync</span>；安装前预检走 <span class="mono">sync dry_run</span>（不落盘）；安装后包目录只读（Hub 托管），可复刻或解除托管。</p>
      <div v-if="preflight" class="int-test" :class="{ ok: preflight.ok, bad: !preflight.ok }" data-testid="preflight-box">
        <div v-for="(l, i) in preflight.lines" :key="i">{{ l }}</div>
      </div>
      <div class="toolbar" style="margin-top: 12px">
        <Button v-if="scriptStatus(detailScript) !== '已安装' && scriptStatus(detailScript) !== '可升级'" :disabled="!gate.ok || !detailScript.allowed || !!preflight?.busy" @click="runPreflight(detailScript!)">安装前预检</Button>
        <Button v-if="!preflight" variant="primary" :disabled="!gate.ok || !detailScript.allowed || scriptStatus(detailScript) === '已安装' || !!installingId" @click="doInstallScript(detailScript!)">{{ scriptStatus(detailScript) === '可升级' ? '升级' : '安装' }}</Button>
        <Button v-else variant="primary" :disabled="!preflight.ok || !!preflight.busy || !!installingId" @click="doInstallScript(detailScript!)">确认安装</Button>
        <template v-if="scriptStatus(detailScript) === '已安装' || scriptStatus(detailScript) === '可升级'">
          <Button icon="copy" @click="openClone('script', detailScript!)">复刻为本地</Button>
          <Button variant="danger" icon="unlink" @click="detachAsk = { kind: 'script', item: detailScript! }">解除托管</Button>
        </template>
      </div>
    </template>
    <template v-else-if="detailModel">
      <div class="field"><label>型号</label><span class="mono">{{ detailModel.model_code }}</span></div>
      <div class="field"><label>模型 ID</label><span class="mono">{{ detailModel.model_id }}</span></div>
      <div class="field"><label>厂商</label><span>{{ detailModel.vendor }}</span></div>
      <div class="field"><label>品类</label><span>{{ detailModel.category }}</span></div>
      <div class="field"><label>点数</label><span>{{ detailModel.points }}</span></div>
      <p class="note">安装走 <span class="mono">POST /devmodel/pull</span>（只新增平台托管只读版本，不改已有设备绑定）；已有设备换版本走「设备注册 / 批量升级」。</p>
      <div class="toolbar" style="margin-top: 12px">
        <Button variant="primary" :disabled="!gate.ok || detailModel.synced || !!pullingId" @click="doPullModel(detailModel!)">拉取到本网关</Button>
        <template v-if="detailModel.synced">
          <Button icon="copy" @click="openClone('model', detailModel!)">复刻为本地</Button>
          <Button variant="danger" icon="unlink" @click="detachAsk = { kind: 'model', item: detailModel! }">解除托管</Button>
        </template>
      </div>
    </template>
  </Drawer>

  <!-- 复刻为本地（保留原包） -->
  <Modal
    :open="!!cloneAsk"
    :title="cloneAsk ? `复刻为本地${cloneAsk.kind === 'script' ? '脚本' : '模型'} · ${cloneAsk.kind === 'script' ? (cloneAsk.item as ScriptItem).id : (cloneAsk.item as ModelItem).name || (cloneAsk.item as ModelItem).model_code}` : '复刻为本地'"
    icon="copy"
    :busy="cloning"
    confirm-text="确认复刻"
    @cancel="cloneAsk = null"
    @confirm="confirmClone"
  >
    <template v-if="cloneAsk?.kind === 'script'">
      <p class="cell-sub" style="font-size: 13px">
        复制 <span class="mono">{{ (cloneAsk.item as ScriptItem).id }} @{{ (cloneAsk.item as ScriptItem).version }}</span> 为新本地脚本并去掉托管 sidecar（<span class="mono">.package.json</span>）；<b>原托管包保留</b>，仍可继续接收后续升级。新副本与远端解除关系，可自由编辑。
      </p>
      <div class="field"><label for="mk-clone-id">新脚本名（本地目录名）</label><input id="mk-clone-id" v-model="cloneNew" class="input" /></div>
    </template>
    <template v-else-if="cloneAsk?.kind === 'model'">
      <p class="cell-sub" style="font-size: 13px">
        复制本机已安装版本 <span class="mono">{{ (cloneAsk.item as ModelItem).model_id }}</span> 的点表 / 参数 / 通讯档案为新的本地 model_id，并去掉 provenance；<b>原平台托管版本保留</b>，仍可继续接收平台升级。
      </p>
      <div class="field"><label for="mk-clone-id">新模型 ID</label><input id="mk-clone-id" v-model="cloneNew" class="input" /></div>
      <label class="rt-opt" style="margin-top: 8px">
        <input v-model="cloneRetarget" type="checkbox" />
        <span>同时把引用该模型的设备切到本地副本（POST /api/v1/devreg/retarget）</span>
      </label>
    </template>
  </Modal>

  <!-- 解除托管（原地）危险确认 -->
  <Modal
    :open="!!detachAsk"
    :title="detachAsk ? `解除托管（原地） · ${detachAsk.kind === 'script' ? (detachAsk.item as ScriptItem).id : (detachAsk.item as ModelItem).model_id}` : '解除托管'"
    icon="unlink"
    danger
    :busy="detaching"
    confirm-text="确认解除托管"
    @cancel="detachAsk = null"
    @confirm="confirmDetach"
  >
    <p class="cell-sub" style="font-size: 13px">
      <template v-if="detachAsk?.kind === 'script'">保留原安装名与所有实例引用关系，删除 <span class="mono">.package.json</span> sidecar，脚本转为本地可编辑；原 Hub 包后续升级不再作用于它。</template>
      <template v-else>保留原 model_id 与所有设备引用关系，仅清除 provenance（<span class="mono">POST /api/v1/sync/detach</span>）；原平台版本后续升级不再作用于它，模型变为本地可编辑。</template>
    </p>
    <p class="note warn" style="margin-top: 10px">这是高级动作：原托管版本后续升级不再作用于它；保留原 ID 与引用关系，不会生成副本。需要保留托管版本同时修改时，请改用「复刻为本地」。</p>
  </Modal>

  <PublishDrawer :open="publishOpen" :target="null" @close="publishOpen = false" />

  <Toast :show="toast.show" :message="toast.message" :tone="toast.tone" />
</template>
