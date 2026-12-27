<script setup lang="ts">
// 外部集成（AUV2-T12；FIX2；FIX4）：卡片网格 + 统一详情抽屉（概览/配置/运行/日志/清单）；manifest 驱动；
// 集成插件规范抽屉 / 集成机制说明 / 测试连接（重拉探针与安全门禁）。
// FIX2：manifest.panels 为 PanelSpec[]（id/label/type/endpoint）——拉取全部面板按声明式类型渲染
//   （table/kv/未知降级 JSON）；SSE integration 帧刷新详情与列表；能力位 integrations_actions 控制动作可用。
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import PageHead from '../components/ui/PageHead.vue'
import Button from '../components/ui/Button.vue'
import Badge from '../components/ui/Badge.vue'
import Tag from '../components/ui/Tag.vue'
import Tabs from '../components/ui/Tabs.vue'
import Drawer from '../components/ui/Drawer.vue'
import Modal from '../components/ui/Modal.vue'
import Toast from '../components/ui/Toast.vue'
import Skeleton from '../components/ui/Skeleton.vue'
import {
  fetchIntegration,
  fetchIntegrationLogs,
  fetchIntegrationPanel,
  fetchIntegrations,
  putIntegrationConfig,
  runIntegrationAction,
  type IntegrationDetail,
} from '../api/integrations'
import {
  actionView,
  colLabel,
  configPayload,
  configSubmitKeys,
  flattenFields,
  kvRowsOf,
  panelList,
  panelType,
  sanitizeConfigValues,
  stateView,
  tableColumns,
  tableRowsOf,
  tunnelSubdomain,
  type IntegrationStatus,
  type PanelSpec,
} from '../lib/integrationsModel'
import { ApiError } from '../api/http'
import { fmtTime } from '../lib/format'
import { useRealtimeStore } from '../stores/realtime'
import { useCapsStore } from '../stores/caps'
import type { LogEntry } from '../api/instances'
import { useToast } from '../lib/toast'

const rt = useRealtimeStore()
const caps = useCapsStore()
const actionsAllowed = computed(() => caps.allow('integrations_actions'))

const loading = ref(true)
const error = ref('')
const items = ref<IntegrationStatus[]>([])
const q = ref('')
const stateFilter = ref('all')

const { toast, showToast } = useToast(3200)

async function load() {
  loading.value = true
  error.value = ''
  try {
    items.value = (await fetchIntegrations())?.integrations ?? []
  } catch (e) {
    // 刷新失败保留上次成功列表；仅首次无数据时保持空数组。
    error.value = e instanceof ApiError || e instanceof Error ? e.message : '集成清单加载失败'
  } finally {
    loading.value = false
  }
}

const filtered = computed(() => {
  const needle = q.value.trim().toLowerCase()
  return items.value.filter((i) => {
    if (stateFilter.value !== 'all' && i.state !== stateFilter.value) return false
    return !needle || `${i.id} ${i.name} ${i.description ?? ''}`.toLowerCase().includes(needle)
  })
})

const states = computed(() => [...new Set(items.value.map((i) => i.state))])

// ── 详情抽屉 ──
const detailOpen = ref(false)
const detail = ref<IntegrationDetail | null>(null)
const detailLoading = ref(false)
const detailError = ref('')
const tab = ref('overview')
const logs = ref<LogEntry[]>([])
const panelMap = ref<Record<string, unknown>>({})
const configValues = ref<Record<string, unknown>>({})
const clears = ref<Record<string, boolean>>({})
const saving = ref(false)
const actionConfirm = ref<string>('')
const actionBusy = ref(false)
const logLevel = ref('all')
const logQ = ref('')
const specOpen = ref(false)
const testState = ref<{ state: 'idle' | 'ok' | 'bad'; lines: string[] }>({ state: 'idle', lines: [] })

/** 集成插件规范抽屉示例 manifest（原型 intSpecHtml）。 */
const SPEC_EXAMPLE = {
  schema_version: 1,
  id: 'mole-reverse-proxy',
  name: 'mole 反代客户端',
  runtime: { mode: 'managed | delegated | remote', binary: 'moleagent-client', detect: '/api/version' },
  capabilities: ['reverse-proxy'],
  config_schema: [{ section: '连接（mole server）', fields: [{ key: 'server_url', label: '服务器地址', type: 'string', required: true }, { key: 'server_token', label: '访问令牌', type: 'secret', required: true }] }],
  secrets: ['server_token'],
  probes: [{ id: 'client', state: 'ok' }, { id: 'server', state: 'ok' }],
  actions: [{ id: 'enable', label: '启用并建隧道' }, { id: 'disable', label: '停用并撤销隧道', confirm: true, danger: true }],
  panels: [{ id: 'tunnels', label: '隧道', type: 'table', endpoint: '/api/v1/integrations/{id}/view/tunnels' }],
  logs: { filter: { target: 'integration:mole-reverse-proxy' } },
}
const specJson = JSON.stringify(SPEC_EXAMPLE, null, 2)
function openSpec() {
  specOpen.value = true
}
function copySpec() {
  copyText(specJson, '集成清单示例')
}

/** 测试连接（FIX4）：重拉 GET /integrations/{id}，把探针与安全门禁结果落到测试盒（真实后端口径，不伪造）。 */
async function testConnection() {
  if (!detail.value) return
  try {
    const nd = await fetchIntegration(detail.value.manifest.id)
    detail.value = nd
    const lines = (nd.status.probes ?? []).map(
      (p) => `${p.state === 'ok' ? '✓' : '✗'} ${p.id}：${p.summary || p.detail || p.state}`,
    )
    const passed = nd.status.security?.all_passed
    lines.push(`${passed ? '✓' : '✗'} 安全门禁：${passed ? '通过' : '未通过'}`)
    testState.value = {
      state: (nd.status.probes ?? []).every((p) => p.state === 'ok') && passed !== false ? 'ok' : 'bad',
      lines,
    }
  } catch (e) {
    testState.value = { state: 'bad', lines: [e instanceof Error ? `测试连接失败：${e.message}` : '测试连接失败'] }
  }
}

const fields = computed(() => flattenFields(detail.value?.manifest.config_schema))
const actions = computed(() => (detail.value?.manifest.actions ?? detail.value?.status.actions ?? []).map(actionView))
const tabs = computed(() => [
  { value: 'overview', label: '概览' },
  { value: 'config', label: '配置' },
  { value: 'runtime', label: '运行' },
  { value: 'logs', label: '日志' },
  { value: 'manifest', label: '清单' },
])
/** manifest.panels：后端为 PanelSpec[]（FIX2/C2）；旧字符串 id 由 panelList 归一。 */
const panels = computed<PanelSpec[]>(() => panelList(detail.value?.manifest.panels ?? detail.value?.status.panels))

const filteredLogs = computed(() => {
  const needle = logQ.value.trim().toLowerCase()
  return logs.value.filter((l) => {
    const lv = (l.level ?? 'info').toLowerCase()
    if (logLevel.value !== 'all' && lv !== logLevel.value) return false
    if (needle && !`${l.target ?? ''} ${l.message ?? ''}`.toLowerCase().includes(needle)) return false
    return true
  })
})

/** 原生管理面地址（仅展示，不由 rs-iot 代理流量）：mole client_rest / vnt2 web_addr。 */
const nativeAddr = computed(() => {
  const c = (detail.value?.config ?? {}) as Record<string, unknown>
  const v = c.client_rest ?? c.web_addr
  if (typeof v !== 'string' || !v) return ''
  return /^https?:\/\//.test(v) ? v : `http://${v}`
})

/** 原型的安全/边界说明（只对两类已知集成展示；未知集成不编造）。 */
const INT_NOTES: Record<string, { security: string; boundary: string }> = {
  'mole-reverse-proxy': {
    security: '安全前置（ADR D6）：TLS + 非默认强凭据 + 有效 Token + RBAC；任一未满足时「启用」被拒，只允许只读或本机访问。',
    boundary: '仅当网关无公网 / NAT 后使用本能力；网关已有公网时 1Panel 泛域名反代更简单（ADR R5）。',
  },
  'vnt2-vpn': {
    security: 'vnt2_web 是节点本机管理面（默认监听 loopback 127.0.0.1:19099）；vnts2 网络级 API 不在此集成范围。mole 反代与 vnt2 组网互不依赖，可各自独立启用。',
    boundary: 'vnt2_web 是节点本地管理面（多实例，file_name 定位）；vnts2 平台 API 是网络级管理面，二者不通用。mole 反代与 vnt2 组网互不依赖。',
  },
}
const intNote = computed(() => INT_NOTES[detail.value?.manifest.id ?? ''] ?? null)

async function loadPanels(integrationId?: string) {
  const id = integrationId ?? detail.value?.manifest.id
  if (!id) {
    panelMap.value = {}
    return
  }
  const next: Record<string, unknown> = {}
  await Promise.all(
    panels.value.map(async (p) => {
      const data = await fetchIntegrationPanel(id, p.id).catch(() => null)
      if (data !== null) next[p.id] = data
    }),
  )
  panelMap.value = next
}

/** select / textarea 字段写入（configValues 是 unknown 值域，模板直接 v-model 过不了类型检查）。 */
function setConfigField(key: string, e: Event) {
  configValues.value[key] = (e.target as HTMLSelectElement | HTMLTextAreaElement).value
}

let detailSeq = 0
let logsSeq = 0
/** manifest 声明的 secret 键集合（manifest.secrets + schema 中 type=secret）。 */
function secretKeysOf(manifest: IntegrationDetail['manifest']): Set<string> {
  const keys = new Set<string>(manifest.secrets ?? [])
  for (const sec of manifest.config_schema ?? []) for (const f of sec.fields ?? []) if (f.type === 'secret') keys.add(f.key)
  return keys
}
async function openDetail(id: string) {
  const seq = ++detailSeq
  logsSeq++
  detailOpen.value = true
  detailLoading.value = true
  detailError.value = ''
  detail.value = null
  tab.value = 'overview'
  logs.value = []
  panelMap.value = {}
  logLevel.value = 'all'
  logQ.value = ''
  testState.value = { state: 'idle', lines: [] }
  try {
    const d = await fetchIntegration(id)
    if (seq !== detailSeq) return
    detail.value = d
    // RV-02：只回填 manifest 表单键（剔除后端响应里的 *_configured 等脱敏回显字段，避免回传未知键 400）
    configValues.value = sanitizeConfigValues(d.config ?? {}, d.manifest)
    clears.value = {}
    // secret 不回显：清空输入（secrets 列表 + schema 里 type=secret 的字段都算）
    for (const s of secretKeysOf(d.manifest)) if (s in configValues.value) configValues.value[s] = ''
    await loadPanels(id)
  } catch (e) {
    if (seq === detailSeq) detailError.value = e instanceof Error ? e.message : '集成详情加载失败'
  } finally {
    if (seq === detailSeq) detailLoading.value = false
  }
}

/** SSE integration 帧后刷新详情（不覆盖正在编辑的配置）。 */
async function refreshDetail() {
  const id = detail.value?.manifest.id
  if (!id) return
  const seq = detailSeq
  try {
    const nd = await fetchIntegration(id)
    if (seq !== detailSeq || detail.value?.manifest.id !== id) return
    detail.value = nd
    await loadPanels(id)
  } catch {
    /* 保留旧快照 */
  }
}

watch(tab, async (t) => {
  if (!detail.value) return
  const id = detail.value.manifest.id
  if (t === 'logs') {
    const seq = ++logsSeq
    const r = await fetchIntegrationLogs(id).catch(() => ({ logs: [] }))
    if (seq === logsSeq && detail.value?.manifest.id === id) logs.value = r.logs ?? []
  }
})

async function saveConfig() {
  if (!detail.value) return
  saving.value = true
  try {
    const manifest = detail.value.manifest
    const keys = configSubmitKeys(manifest)
    const payload = configPayload(configValues.value, clears.value, keys)
    const r = await putIntegrationConfig(manifest.id, payload)
    if (r.config) {
      const cleaned = sanitizeConfigValues(r.config, manifest)
      configValues.value = { ...cleaned }
      for (const s of secretKeysOf(manifest)) if (s in configValues.value) configValues.value[s] = ''
    }
    clears.value = {}
    showToast('配置已保存（secret 只写不回显）')
  } catch (e) {
    showToast(e instanceof Error ? e.message : '保存失败', 'bad')
  } finally {
    saving.value = false
  }
}

const tries = ref(0)
async function askAction(id: string) {
  if (!actionsAllowed.value) {
    showToast('集成动作不可用：能力位 integrations_actions=false', 'bad')
    return
  }
  const spec = actions.value.find((a) => a.id === id)
  if (!spec || !spec.available) {
    showToast(spec?.reason || '动作不可用', 'bad')
    return
  }
  if (spec.danger) {
    actionConfirm.value = id
    return
  }
  await doAction(id)
}

async function doAction(id: string) {
  if (!detail.value) return
  actionBusy.value = true
  try {
    await runIntegrationAction(detail.value.manifest.id, id)
    showToast(`动作 ${id} 完成`)
    detail.value = await fetchIntegration(detail.value.manifest.id)
    await loadPanels(detail.value.manifest.id)
  } catch (e) {
    const status = e instanceof ApiError ? e.status : 0
    const hint = status === 409 ? '前置条件不满足' : status === 502 ? '上游失败' : ''
    showToast(`${hint}${e instanceof Error ? e.message : '动作失败'}`, 'bad')
    tries.value++
  } finally {
    actionBusy.value = false
    actionConfirm.value = ''
  }
}

// ── 面板（声明式 table / kv / 未知降级 JSON） ──
function rowsOf(p: PanelSpec): Record<string, unknown>[] {
  return tableRowsOf(panelMap.value[p.id])
}
function kvOf(p: PanelSpec): { key: string; value: string }[] {
  return kvRowsOf(panelMap.value[p.id])
}
function subdomainOf(p: PanelSpec): string {
  return tunnelSubdomain(panelMap.value[p.id])
}
function unavailableOf(p: PanelSpec): string {
  const d = panelMap.value[p.id] as Record<string, unknown> | undefined
  return typeof d?.unavailable === 'string' ? d.unavailable : ''
}
function isTunnelPanel(p: PanelSpec, rows: Record<string, unknown>[]): boolean {
  return p.id === 'tunnels' || (rows.length > 0 && rows.every((r) => typeof r.name === 'string' && 'domain' in r))
}
function cellText(v: unknown): string {
  if (v === true) return 'true'
  if (v === false) return 'false'
  if (v === null || v === undefined) return '—'
  if (typeof v === 'object') return JSON.stringify(v)
  return String(v)
}
function tunnelTone(r: Record<string, unknown>): 'ok' | 'off' | 'warn' {
  const st = String(r.state ?? '')
  if (st === 'connected' || r.enabled === true) return 'ok'
  if (st === 'offline' || r.enabled === false) return 'off'
  return 'warn'
}
function tunnelLabel(r: Record<string, unknown>): string {
  const st = String(r.state ?? '')
  if (st === 'connected') return '已连接'
  if (st === 'offline') return '离线'
  return stateView(st).label
}
function actionFor(id: string) {
  return actions.value.find((a) => a.id === id) ?? null
}

function copyText(text: string, label: string) {
  if (!text) return
  if (typeof navigator === 'undefined' || !navigator.clipboard?.writeText) {
    showToast(`复制失败：当前环境不支持剪贴板 API，请手动复制${label}`, 'bad')
    return
  }
  navigator.clipboard.writeText(text).then(
    () => {
      showToast(`已复制${label}`)
    },
    () => {
      showToast(`复制失败：浏览器未授权或剪贴板不可用，请手动复制${label}`, 'bad')
    },
  )
}

let unsubRt: (() => void) | null = null
let sseTimer: ReturnType<typeof setTimeout> | null = null
let lastSseKey = ''
let lastSseAt = 0
async function refreshFromSse() {
  sseTimer = null
  if (detailOpen.value && detail.value?.manifest.id) await refreshDetail()
  try {
    const r = await fetchIntegrations()
    items.value = r?.integrations ?? items.value
  } catch {
    /* 保留旧列表 */
  }
}
onMounted(() => {
  void caps.load()
  void load()
  unsubRt = rt.subscribe('integration', (raw) => {
    const f = raw as { id?: string; event?: string; action?: string; ok?: boolean; error?: string; summary?: string }
    if (!f?.id) return
    // RV-24：同一事件 1s 内重复帧只提示一次；刷新合并为 250ms 去抖
    const key = `${f.id}|${f.event ?? ''}|${f.action ?? ''}|${f.ok}|${f.summary ?? ''}|${f.error ?? ''}`
    const now = Date.now()
    if (key !== lastSseKey || now - lastSseAt > 1000) {
      lastSseKey = key
      lastSseAt = now
      showToast(
        `${f.id}${f.action ? ` · ${f.action}` : ''}：${f.ok ? f.summary || '完成' : f.error || '失败'}`,
        f.ok ? 'info' : 'bad',
      )
    }
    if (sseTimer) clearTimeout(sseTimer)
    sseTimer = setTimeout(() => void refreshFromSse(), 250)
  })
})
onBeforeUnmount(() => {
  unsubRt?.()
  if (sseTimer) clearTimeout(sseTimer)
  sseTimer = null
})
</script>

<template>
  <PageHead title="外部集成" sub="受管外部程序（反代 / VPN / 未来集成）· 同一套集成清单驱动卡片、配置、启停、状态与日志">
    <template #actions>
      <Button icon="book" @click="openSpec()">集成插件规范</Button>
      <Button icon="refresh" @click="load()">刷新状态</Button>
    </template>
  </PageHead>

  <p class="note" style="margin-bottom: 12px">
    集成编排<b>控制面外部程序</b>，不是数据面采集 Source；配置里的 secret（server_token / node_token）明文只写不回显，留空=保持，显式清除用 clear_* 开关。
  </p>

  <div class="toolbar">
    <span class="cell-sub">状态</span>
    <button type="button" class="chip" :aria-pressed="stateFilter === 'all' ? 'true' : 'false'" @click="stateFilter = 'all'">全部 {{ items.length }}</button>
    <button v-for="s in states" :key="s" type="button" class="chip" :aria-pressed="stateFilter === s ? 'true' : 'false'" @click="stateFilter = s">
      {{ stateView(s).label }} {{ items.filter((i) => i.state === s).length }}
    </button>
    <span class="spacer" />
    <input v-model="q" class="search" placeholder="搜索集成 / 名称" aria-label="搜索集成" />
  </div>

  <div v-if="error" class="note warn" role="alert">{{ error }}<Button size="sm" @click="load()">重试</Button></div>
  <div v-if="loading && items.length === 0" class="card card-b"><Skeleton :rows="4" /></div>
  <div v-else-if="items.length > 0 || !error" class="int-grid">
    <article v-for="i in filtered" :key="i.id" class="int-card" @click="openDetail(i.id)">
      <div class="int-head">
        <span class="int-mark">{{ i.mark || i.name.slice(0, 2) }}</span>
        <div class="int-title">
          <div class="int-name">{{ i.name }}</div>
          <div class="int-id">{{ i.id }} · {{ i.version || '—' }}</div>
        </div>
        <Badge :tone="stateView(i.state).tone">{{ stateView(i.state).label }}</Badge>
      </div>
      <div class="int-desc">{{ i.description || '—' }}</div>
      <div class="int-meta">
        <Tag>{{ i.category || '程序' }}</Tag><span>{{ i.runtime_mode || '—' }}</span>
        <span v-if="i.capabilities?.length">{{ i.capabilities.join(' / ') }}</span>
      </div>
      <div class="int-summary">{{ i.summary || '无运行摘要' }}</div>
      <div class="int-foot">
        <Badge :tone="i.security?.all_passed ? 'ok' : 'warn'">安全门禁 {{ i.security?.all_passed ? '通过' : '未通过' }}</Badge>
        <span class="cell-sub">{{ i.configured ? '已配置' : '未配置' }}</span>
        <span class="spacer" />
        <Button size="sm">配置</Button>
      </div>
    </article>
    <article class="int-card future" @click="openSpec()">
      <span class="int-plus">+</span>
      <span>新增集成插件</span>
      <span class="cell-sub">按集成清单注册配置 schema、探针、动作与面板；新增程序不改导航与页面壳</span>
    </article>
  </div>

  <div class="card" style="margin-top: 16px">
    <div class="card-h">集成插件机制 <span class="sub">一套壳层 + 声明式清单，后续程序零改导航</span></div>
    <div class="card-b">
      <div class="int-flow">
        <div class="int-step"><b><span class="n">1</span>集成清单（manifest）</b>声明 <span class="mono">config_schema</span> / secrets / 探针 / 动作 / 面板 / 日志过滤；与数据面插件 schema 同字段词汇。mole 与 vnt2 各是一份清单。</div>
        <div class="int-step"><b><span class="n">2</span>统一壳层渲染</b>卡片网格 + 详情抽屉（概览 / 配置 / 运行 / 日志 / 清单）；配置表单由 schema 自动生成，secret 只写不回显，危险动作二次确认。</div>
        <div class="int-step"><b><span class="n">3</span>可选自定义面板</b>声明式 <span class="mono">table / kv / checklist / subdomain / form</span> 或构建期内置组件；不加载远端 JS。新增程序只加 provider + 清单。</div>
      </div>
    </div>
  </div>

  <Drawer :open="detailOpen" :title="detail ? `${detail.status.name} · ${detail.status.id}` : '集成详情'" icon="plug" width="int" @close="detailOpen = false">
    <div v-if="detailLoading" class="card-b"><Skeleton :rows="4" /></div>
    <div v-else-if="detailError" class="note warn" role="alert">{{ detailError }}<Button size="sm" @click="detailOpen = false">关闭</Button></div>
    <template v-else-if="detail">
      <Tabs v-model="tab" :tabs="tabs" label="集成详情页签" />

      <section v-if="tab === 'overview'">
        <div class="field"><label>状态</label><Badge :tone="stateView(detail.status.state).tone">{{ stateView(detail.status.state).label }}</Badge></div>
        <div class="field"><label>版本</label><span class="mono">{{ detail.status.version || '—' }}</span></div>
        <div class="field"><label>分类</label><span>{{ detail.status.category || detail.manifest.category || '—' }}</span></div>
        <div class="field"><label>运行方式</label><span>{{ detail.status.runtime_mode || detail.manifest.runtime?.mode || '—' }}</span></div>
        <div class="field"><label>原生控制台</label><span class="mono">{{ nativeAddr || '—' }}</span></div>
        <div class="field"><label>摘要</label><span>{{ detail.status.summary || '—' }}</span></div>
        <div class="field"><label>配置</label><span>{{ detail.status.configured ? '已配置' : '未配置' }}</span></div>
        <div class="sec-title">安全门禁</div>
        <div class="int-sec">
          <div v-for="it in detail.status.security?.items ?? []" :key="it.id" class="int-sec-row" :class="{ ok: it.passed, bad: !it.passed }">
            <span class="ic">{{ it.passed ? '✓' : '✗' }}</span><span>{{ it.label }}</span><span class="cell-sub">{{ it.detail || '' }}</span>
          </div>
          <p v-if="!(detail.status.security?.items ?? []).length" class="cell-sub">该集成未声明安全门禁项</p>
        </div>
        <p v-if="intNote" class="note">{{ intNote.security }}</p>
        <div class="sec-title">探针</div>
        <div class="int-sec">
          <div v-for="p in detail.status.probes ?? []" :key="p.id" class="int-sec-row" :class="{ ok: p.state === 'ok', bad: p.state !== 'ok' }">
            <span class="ic">{{ p.state === 'ok' ? '✓' : '!' }}</span><span class="mono">{{ p.id }}</span><span class="cell-sub">{{ p.summary || p.detail || p.state }}</span>
          </div>
        </div>
        <p v-if="intNote" class="note warn">{{ intNote.boundary }}</p>
      </section>

      <section v-else-if="tab === 'config'">
        <!-- 字段类型按后端词汇渲染：string/number/bool/select/textarea/secret；
             secret 与 schema 里重复声明的键统一走下方 secrets 区（只写不回显），这里跳过避免渲染两次。 -->
        <div v-for="f in fields" :key="f.key" class="field">
          <template v-if="!(detail.manifest.secrets ?? []).includes(f.key)">
            <label :for="`int-${f.key}`">{{ f.label }}<span v-if="f.required" class="cell-sub"> *</span></label>
            <select
              v-if="f.type === 'select'"
              :id="`int-${f.key}`"
              class="input"
              :value="String(configValues[f.key] ?? '')"
              @change="setConfigField(f.key, $event)"
            >
              <option v-for="o in f.options ?? []" :key="o" :value="o">{{ o }}</option>
            </select>
            <textarea
              v-else-if="f.type === 'textarea'"
              :id="`int-${f.key}`"
              class="payload"
              rows="3"
              :placeholder="f.help || ''"
              :value="String(configValues[f.key] ?? '')"
              @input="setConfigField(f.key, $event)"
            />
            <input v-else-if="f.type === 'secret'" :id="`int-${f.key}`" v-model="configValues[f.key]" class="input" type="password" placeholder="留空=保持原值" autocomplete="new-password" />
            <input v-else-if="f.type !== 'bool'" :id="`int-${f.key}`" v-model="configValues[f.key]" class="input" :type="f.type === 'number' ? 'number' : 'text'" :placeholder="f.help || ''" />
            <label v-else class="rt-opt"><input :id="`int-${f.key}`" v-model="configValues[f.key]" type="checkbox" />{{ f.help || '启用' }}</label>
            <span v-if="f.help" class="help">{{ f.help }}</span>
          </template>
        </div>
        <template v-for="s in detail.manifest.secrets ?? []" :key="s">
          <div class="field">
            <label :for="`int-${s}`">{{ s }}（secret）</label>
            <input :id="`int-${s}`" v-model="configValues[s]" class="input" type="password" placeholder="留空=保持原值" autocomplete="new-password" />
          </div>
          <label class="rt-opt"><input v-model="clears[`clear_${s}`]" type="checkbox" />清除 {{ s }}</label>
        </template>
        <div class="toolbar" style="margin-top: 12px">
          <Button variant="primary" icon="check" :disabled="saving" @click="saveConfig()">保存配置</Button>
          <Button icon="radio" @click="testConnection()">测试连接</Button>
        </div>
        <div class="int-test" :class="{ ok: testState.state === 'ok', bad: testState.state === 'bad' }" data-testid="int-test-box">
          <template v-if="testState.lines.length">
            <div v-for="(l, i) in testState.lines" :key="i">{{ l }}</div>
          </template>
          <template v-else>尚未测试连接（点「测试连接」重新拉取探针与安全门禁）</template>
        </div>
        <p class="note">secret 明文只写不回显（响应把 server_token/node_token 替换成 *_configured 布尔）。</p>
      </section>

      <section v-else-if="tab === 'runtime'">
        <div class="int-actions">
          <Button
            v-for="a in actions"
            :key="a.id"
            size="sm"
            :variant="a.danger ? 'danger' : 'default'"
            :disabled="actionBusy || !a.available || !actionsAllowed"
            :title="!actionsAllowed ? '集成动作不可用：能力位 integrations_actions=false' : a.reason"
            @click="askAction(a.id)"
          >
            {{ a.label }}
          </Button>
        </div>
        <p v-if="!actionsAllowed" class="note warn">集成动作不可用：能力位 integrations_actions=false（当前构建未编入 lua-http）</p>
        <p v-else-if="actions.some((a) => !a.available)" class="note warn">
          不可用动作：{{ actions.filter((a) => !a.available).map((a) => `${a.label}（${a.reason || '前置不满足'}）`).join('；') }}
        </p>

        <p v-if="panels.length === 0" class="cell-sub">该集成未声明面板</p>
        <template v-for="p in panels" :key="p.id">
          <div class="sec-title">{{ p.label || p.id }}</div>
          <template v-if="panelType(p) === 'kv'">
            <div v-if="kvOf(p).length" class="stat-list">
              <div v-for="kv in kvOf(p)" :key="kv.key"><div class="k">{{ kv.key }}</div><div class="v mono">{{ kv.value }}</div></div>
            </div>
            <p v-else class="muted-box">该面板当前无数据（{{ p.label || p.id }}）</p>
          </template>
          <template v-else-if="panelType(p) === 'table'">
            <div v-if="subdomainOf(p)" class="int-subdomain">
              <span class="cell-sub">派生公网子域名</span>
              <span class="mono">{{ subdomainOf(p) }}</span>
              <Button size="sm" icon="copy" @click="copyText(subdomainOf(p), '子域名')">复制</Button>
            </div>
            <p v-if="unavailableOf(p)" class="note warn">{{ unavailableOf(p) }}</p>
            <div v-if="rowsOf(p).length" class="table-wrap">
              <table v-if="isTunnelPanel(p, rowsOf(p))">
                <thead><tr><th>隧道</th><th>状态</th><th>域名</th><th>目标</th><th>节点</th><th style="text-align: right">操作</th></tr></thead>
                <tbody>
                  <tr v-for="(r, i) in rowsOf(p)" :key="String(r.name) + i">
                    <td class="mono cell-main">{{ r.name }}</td>
                    <td><Badge :tone="tunnelTone(r)">{{ tunnelLabel(r) }}</Badge></td>
                    <td class="mono cell-sub">{{ r.domain }}</td>
                    <td class="mono cell-sub">{{ r.target }}</td>
                    <td class="mono cell-sub">{{ r.node_id }}</td>
                    <td>
                      <div class="row-actions">
                        <Button v-if="actionFor('restart_tunnel')" size="sm" icon="refresh" :disabled="actionBusy || !actionFor('restart_tunnel')!.available" :title="actionFor('restart_tunnel')!.reason" @click="askAction('restart_tunnel')">重启</Button>
                        <Button v-if="actionFor('disable')" size="sm" variant="danger" icon="unlink" :disabled="actionBusy || !actionFor('disable')!.available" :title="actionFor('disable')!.reason" @click="askAction('disable')">撤销</Button>
                      </div>
                    </td>
                  </tr>
                </tbody>
              </table>
              <table v-else>
                <thead><tr><th v-for="c in tableColumns(rowsOf(p))" :key="c">{{ colLabel(c) }}</th></tr></thead>
                <tbody>
                  <tr v-for="(r, i) in rowsOf(p)" :key="i">
                    <td v-for="c in tableColumns(rowsOf(p))" :key="c">
                      <Badge v-if="c === 'online'" :tone="r[c] ? 'ok' : 'off'">{{ r[c] ? '在线' : '离线' }}</Badge>
                      <Badge v-else-if="c === 'state'" :tone="stateView(String(r[c] ?? '')).tone">{{ stateView(String(r[c] ?? '')).label }}</Badge>
                      <Badge v-else-if="c === 'enabled'" :tone="r[c] ? 'ok' : 'off'">{{ r[c] ? '启用' : '停用' }}</Badge>
                      <span v-else class="mono cell-sub">{{ cellText(r[c]) }}</span>
                    </td>
                  </tr>
                </tbody>
              </table>
            </div>
            <p v-else-if="!unavailableOf(p)" class="muted-box">该面板当前无数据（{{ p.label || p.id }}）</p>
          </template>
          <template v-else>
            <pre v-if="panelMap[p.id] != null" class="preview" style="max-height: 300px; overflow: auto">{{ JSON.stringify(panelMap[p.id], null, 2) }}</pre>
            <p v-else class="muted-box">面板数据不可用（{{ p.label || p.id }}）</p>
          </template>
        </template>
      </section>

      <section v-else-if="tab === 'logs'">
        <div class="toolbar">
          <button
            v-for="l in [{ value: 'all', label: '全部' }, { value: 'info', label: 'INFO' }, { value: 'warn', label: 'WARN' }, { value: 'error', label: 'ERROR' }]"
            :key="l.value"
            type="button"
            class="chip"
            :aria-pressed="logLevel === l.value ? 'true' : 'false'"
            @click="logLevel = l.value"
          >
            {{ l.label }}
          </button>
          <input v-model="logQ" class="search" placeholder="搜索日志" aria-label="搜索集成日志" />
        </div>
        <div class="stream" style="max-height: 420px">
          <div v-for="(l, i) in filteredLogs" :key="i" class="log-row">
            <span class="ts">{{ fmtTime(l.ts) }}</span>
            <span :class="`lv ${(l.level ?? 'info').toLowerCase()}`">{{ (l.level ?? 'INFO').toUpperCase() }}</span>
            <span class="msg">{{ l.message }}</span>
          </div>
          <div v-if="filteredLogs.length === 0" class="muted-box" style="margin: 10px">暂无该集成日志（target=integration:{{ detail.manifest.id }}）</div>
        </div>
      </section>

      <section v-else>
        <pre class="preview" style="max-height: 520px; overflow: auto">{{ JSON.stringify(detail.manifest, null, 2) }}</pre>
      </section>
    </template>

    <template #footer>
      <Button @click="detailOpen = false">关闭</Button>
    </template>
  </Drawer>

  <!-- 集成插件规范（原型 int-spec-drawer） -->
  <Drawer :open="specOpen" title="集成插件规范" sub="Integration manifest · 前端统一渲染 + 后端 provider 契约（方案）" icon="book" width="intspec" @close="specOpen = false">
    <div class="note">外部集成是<b>控制面编排</b>，不是数据面采集 Source / bridge 插件。目标：新增外部程序（mole、vnt2、未来其他）只提供<b>集成清单 manifest + 后端 provider</b>，前端壳层（卡片 / 配置 / 状态 / 动作 / 日志）自动复用，不改导航与布局。</div>
    <div class="sec-title">1. 页面与状态</div>
    <p class="cell-sub" style="font-size: 13px; line-height: 1.8">
      导航固定在「系统 / 外部集成」。页面 = 状态筛选 + 集成卡片网格 + 未来集成占位卡片；点卡片开统一宽抽屉，Tab 为 <b>概览 / 配置 / 运行 / 日志 / 清单</b>。状态枚举：<span class="mono">disabled · not_configured · starting · running · degraded · offline · auth_failed · update · error</span>；badge 映射：running→运行中、stopped→已停止、not_configured→未配置、update→可更新、error→异常。
    </p>
    <div class="sec-title">2. 集成清单（manifest）字段</div>
    <div class="table-wrap"><table>
      <thead><tr><th>字段</th><th>说明</th></tr></thead>
      <tbody>
        <tr><td class="mono">id / name / mark / category / description</td><td>稳定 id（kebab-case）、展示名、短标记、分类、2 行描述</td></tr>
        <tr><td class="mono">runtime.mode</td><td><span class="mono">managed</span>（rs-iot 拉起并监督）/ <span class="mono">delegated</span>（warden/systemd/独立服务已管，只配置+探测）/ <span class="mono">remote</span>（只调远端 API）</td></tr>
        <tr><td class="mono">capabilities</td><td>能力标签（公网反代 / 子域名 / L3 组网 / P2P …）</td></tr>
        <tr><td class="mono">config_schema</td><td>分段字段表：key / label / type（string / secret / number / bool / select / textarea）/ default / options / required / help；<b>与数据面插件 schema 同字段词汇</b></td></tr>
        <tr><td class="mono">secrets</td><td>需存 <span class="mono">db/secrets</span> 的 key 列表；API 只返回「已配置 / 未配置」，不回显明文；清空用显式 clear，不靠空串猜意图</td></tr>
        <tr><td class="mono">probes</td><td>健康探测（HTTP / 进程 / 文件 / 端口）；失败映射 <span class="mono">offline / auth_failed / degraded</span>，不抛 500</td></tr>
        <tr><td class="mono">actions</td><td>动作 id / label / confirm / danger；统一启用 / 停用 / 重启 / 检查更新 / 自更新；危险动作二次确认</td></tr>
        <tr><td class="mono">panels</td><td>可选自定义面板：<span class="mono">table / kv / checklist / subdomain / form</span> 声明式类型，或前端构建期内置组件注册 id；<b>不加载远端 JS</b></td></tr>
        <tr><td class="mono">logs</td><td>日志过滤（如 <span class="mono">target=integration:&lt;id&gt;</span>），复用既有日志环 / SSE，不另造存储</td></tr>
      </tbody>
    </table></div>
    <div class="sec-title">3. 后端接口建议（方案，落地以实现为准）</div>
    <div class="table-wrap"><table>
      <thead><tr><th>方法 / 路径</th><th>用途</th></tr></thead>
      <tbody>
        <tr><td class="mono">GET /api/v1/integrations</td><td>集成注册表 + 每项状态摘要（state / version / latest / probes / 安全门禁）</td></tr>
        <tr><td class="mono">GET /api/v1/integrations/{id}</td><td>单项 manifest、非敏感配置、状态与可选面板摘要</td></tr>
        <tr><td class="mono">PUT /api/v1/integrations/{id}/config</td><td>写配置 + secrets（write-only；空 secret 保持不变，显式 clear）；返回校验结果</td></tr>
        <tr><td class="mono">POST /api/v1/integrations/{id}/actions/{action}</td><td>启用 / 停用 / 重启 / 检查更新 / 自更新 / 插件动作；统一 <span class="mono">{code, message, details}</span> 错误</td></tr>
        <tr><td class="mono">GET /api/v1/integrations/{id}/logs</td><td>按 level / q 查集成日志（并入 log ring）</td></tr>
        <tr><td class="mono">GET /api/v1/integrations/{id}/view/{panel}</td><td>插件自定义面板数据（mole 隧道、vnt2 对端 / 路由 / 生效配置）</td></tr>
        <tr><td class="mono">SSE integration 帧（可选）</td><td>状态 / 版本 / 面板数据变更推送；无 SSE 时轮询降级</td></tr>
      </tbody>
    </table></div>
    <div class="sec-title">4. 前端渲染与安全规则</div>
    <ul class="cascade" style="color: var(--iot-text-2)">
      <li>配置表单由 <span class="mono">config_schema</span> 自动生成；未知字段 / 未知面板类型降级显示，不崩页面（前向兼容）。</li>
      <li>secret 输入 <span class="mono">autocomplete="new-password"</span>、只写不回显；状态、日志、错误信息脱敏。</li>
      <li>停用、撤销隧道、自更新、删除实例等动作二次确认；按钮在安全门禁不通过或状态不允许时禁用并给原因。</li>
      <li>不加载远端 JS / 远端页面；自定义面板只能是白名单声明式类型或随前端构建的组件。原生管理台地址仅展示，不由 rs-iot 代理流量。</li>
      <li>需要管理员权限（JWT）；动作审计与现有系统日志共用一条链。</li>
    </ul>
    <div class="sec-title">5. 新增一个集成（未来程序）</div>
    <p class="cell-sub" style="font-size: 13px; line-height: 1.8">
      ① 后端实现 provider（manifest + 状态探测 + 动作 + 可选面板数据）；② 注册进统一 registry（<span class="mono">/api/v1/integrations</span>）；③ 如无自定义面板，直接复用通用 table/kv；如需专用面板，在声明式类型或前端内置组件中注册；④ 加 provider 单测与至少一条状态/动作 e2e。导航、卡片、配置表单、secret 处理、日志与确认弹窗无需改动。
    </p>
    <div class="sec-title">6. 与现有架构关系</div>
    <p class="cell-sub" style="font-size: 13px; line-height: 1.8">
      mole 反代由 <span class="mono">src/netop/</span> 独立域实现，前端作为 <span class="mono">mole-reverse-proxy</span> 集成卡片；vnt2 组网消费本机 <span class="mono">vnt2_web</span> API，不碰 vnts2 网络级 API。两者互不依赖。统一 <span class="mono">/api/v1/integrations</span> 聚合层为薄适配器。
    </p>
    <div class="sec-title">示例 manifest（mole，节选）</div>
    <pre class="preview" style="max-height: 320px; overflow: auto">{{ specJson }}</pre>
    <template #footer>
      <Button @click="specOpen = false">关闭</Button>
      <Button icon="copy" @click="copySpec()">复制示例清单</Button>
    </template>
  </Drawer>

  <Modal :open="!!actionConfirm" :title="`确认执行 ${actionConfirm}`" icon="alert" danger confirm-text="执行" :busy="actionBusy" @cancel="actionConfirm = ''" @confirm="doAction(actionConfirm)">
    <p class="cell-sub">危险动作：可能有外部副作用（断连/重建隧道等）。目标：<span class="mono">{{ detail?.manifest.id }}</span></p>
  </Modal>

  <Toast :show="toast.show" :message="toast.message" :tone="toast.tone" />
</template>
