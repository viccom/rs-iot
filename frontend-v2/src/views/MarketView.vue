<script setup lang="ts">
// 云端市场（AUV2-T11）：脚本市场(Hub)/设备模型市场(DMP) 双 Tab，各自源状态条/子类型/状态/排序/卡片列表/安装。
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
import Toast from '../components/ui/Toast.vue'
import Skeleton from '../components/ui/Skeleton.vue'
import Icon from '../components/ui/Icon.vue'
import EmptyState from '../components/ui/EmptyState.vue'
import { useMarketStore } from '../stores/market'
import { countBy, modelStatus, modelSubtypes, scriptStatus, scriptSubtypes, type ModelItem, type ScriptItem } from '../lib/marketModel'
import { fmtInt } from '../lib/format'
import { useCapsStore } from '../stores/caps'
import { marketGate } from '../lib/capsModel'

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
const toast = ref({ show: false, message: '', tone: 'info' as 'info' | 'bad' })

function showToast(message: string, tone: 'info' | 'bad' = 'info') {
  toast.value = { show: true, message, tone }
  setTimeout(() => (toast.value.show = false), 3200)
}

onMounted(() => {
  void caps.load().then(() => {
    if (caps.allow('lua_package_market')) void store.loadScripts()
    if (caps.allow('devmodel_market')) void store.loadModels(projection.value)
  })
})

// 切市场：子类型/状态/搜索复位
watch(tab, () => {
  subtype.value = 'all'
  status.value = 'all'
  q.value = ''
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
  return !needle || `${s.id} ${s.publisher}`.toLowerCase().includes(needle)
}
function modelMatches(m: ModelItem): boolean {
  if (subtype.value !== 'all' && m.category !== subtype.value) return false
  const st = modelStatus(m)
  if (status.value !== 'all' && st !== status.value) return false
  const needle = q.value.trim().toLowerCase()
  return !needle || `${m.model_code} ${m.vendor} ${m.name ?? ''}`.toLowerCase().includes(needle)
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
  detailScript.value = s
  detailModel.value = null
  detailOpen.value = true
}
function openModel(m: ModelItem) {
  detailModel.value = m
  detailScript.value = null
  detailOpen.value = true
}

async function doInstallScript(s: ScriptItem) {
  if (!s.allowed) {
    showToast('publisher 不在信任白名单，安装会被拒绝', 'bad')
    return
  }
  try {
    const installed = await store.install(`${s.id}@${s.version}`)
    showToast(`已安装 ${installed.join(', ') || s.id}`)
  } catch (e) {
    showToast(e instanceof Error ? e.message : '安装失败', 'bad')
  }
}

async function doPullModel(m: ModelItem) {
  try {
    const n = await store.pull({ projection: projection.value, models: [m.model_code] })
    showToast(`已拉取 ${m.model_code}（${n} 个模型落库）`)
  } catch (e) {
    showToast(e instanceof Error ? e.message : '拉取失败', 'bad')
  }
}
</script>

<template>
  <PageHead title="云端市场" sub="脚本商店（Hub）与设备模型平台（DMP）· 两个市场独立 Tab、独立信任与安装语义；安装后为托管只读">
    <template #actions>
      <Button icon="upload" @click="showToast('我的发布：需在 Hub / DMP 注册发布者并获取发布凭据（云端账户待接入）')">我的发布</Button>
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

  <div v-if="store.loading" class="card card-b"><Skeleton :rows="4" /></div>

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
            <Button size="sm" variant="primary" :disabled="!gate.ok || !s.allowed || scriptStatus(s) === '已安装'" @click.stop="doInstallScript(s)">{{ scriptStatus(s) === '可升级' ? '升级' : scriptStatus(s) === '已安装' ? '已安装' : '安装' }}</Button>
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
          <td><div class="row-actions"><Button size="sm" :disabled="!gate.ok || !s.allowed || scriptStatus(s) === '已安装'" @click="doInstallScript(s)">安装</Button></div></td>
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
          <div class="mkt-actions"><Button size="sm" variant="primary" :disabled="!gate.ok || m.synced" @click.stop="doPullModel(m)">{{ m.synced ? '已安装' : '安装到本网关' }}</Button></div>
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
          <td><div class="row-actions"><Button size="sm" :disabled="!gate.ok || m.synced" @click="doPullModel(m)">拉取</Button></div></td>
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
      <p class="note">安装复用 <span class="mono">POST /lua/packages/sync</span>；安装后包目录只读（Hub 托管），可在「脚本 / 已安装托管包」复刻或解除托管。</p>
      <Button variant="primary" :disabled="!gate.ok || !detailScript.allowed || scriptStatus(detailScript) === '已安装'" @click="doInstallScript(detailScript!)">安装</Button>
    </template>
    <template v-else-if="detailModel">
      <div class="field"><label>型号</label><span class="mono">{{ detailModel.model_code }}</span></div>
      <div class="field"><label>模型 ID</label><span class="mono">{{ detailModel.model_id }}</span></div>
      <div class="field"><label>厂商</label><span>{{ detailModel.vendor }}</span></div>
      <div class="field"><label>品类</label><span>{{ detailModel.category }}</span></div>
      <div class="field"><label>点数</label><span>{{ detailModel.points }}</span></div>
      <p class="note">安装走 <span class="mono">POST /devmodel/pull</span>（只新增平台托管只读版本，不改已有设备绑定）；已有设备换版本走「设备注册 / 批量升级」。</p>
      <Button variant="primary" :disabled="!gate.ok || detailModel.synced" @click="doPullModel(detailModel!)">拉取到本网关</Button>
    </template>
  </Drawer>

  <Toast :show="toast.show" :message="toast.message" :tone="toast.tone" />
</template>
