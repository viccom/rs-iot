<script setup lang="ts">
// 外部集成（AUV2-T12；FIX2）：卡片网格 + 统一详情抽屉（概览/配置/运行/日志/清单）；manifest 驱动。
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
  flattenFields,
  kvRowsOf,
  panelList,
  panelType,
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

const rt = useRealtimeStore()
const caps = useCapsStore()
const actionsAllowed = computed(() => caps.allow('integrations_actions'))

const loading = ref(true)
const error = ref('')
const items = ref<IntegrationStatus[]>([])
const q = ref('')
const stateFilter = ref('all')

const toast = ref({ show: false, message: '', tone: 'info' as 'info' | 'bad' })
function showToast(message: string, tone: 'info' | 'bad' = 'info') {
  toast.value = { show: true, message, tone }
  setTimeout(() => (toast.value.show = false), 3200)
}

async function load() {
  loading.value = true
  error.value = ''
  try {
    items.value = (await fetchIntegrations())?.integrations ?? []
  } catch (e) {
    items.value = []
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

async function openDetail(id: string) {
  detailOpen.value = true
  detailLoading.value = true
  tab.value = 'overview'
  logs.value = []
  panelMap.value = {}
  logLevel.value = 'all'
  logQ.value = ''
  try {
    detail.value = await fetchIntegration(id)
    configValues.value = { ...(detail.value.config ?? {}) }
    clears.value = {}
    // secret 不回显：清空输入（secrets 列表 + schema 里 type=secret 的字段都算）
    const secretKeys = new Set<string>(detail.value.manifest.secrets ?? [])
    for (const sec of detail.value.manifest.config_schema ?? []) for (const f of sec.fields ?? []) if (f.type === 'secret') secretKeys.add(f.key)
    for (const s of secretKeys) if (s in configValues.value) configValues.value[s] = ''
    await loadPanels(id)
  } catch (e) {
    showToast(e instanceof Error ? e.message : '集成详情加载失败', 'bad')
  } finally {
    detailLoading.value = false
  }
}

/** SSE integration 帧后刷新详情（不覆盖正在编辑的配置）。 */
async function refreshDetail() {
  const id = detail.value?.manifest.id
  if (!id) return
  try {
    const nd = await fetchIntegration(id)
    detail.value = nd
    await loadPanels(id)
  } catch {
    /* 保留旧快照 */
  }
}

watch(tab, async (t) => {
  if (!detail.value) return
  if (t === 'logs') {
    logs.value = (await fetchIntegrationLogs(detail.value.manifest.id).catch(() => ({ logs: [] }))).logs ?? []
  }
})

async function saveConfig() {
  if (!detail.value) return
  saving.value = true
  try {
    const payload = configPayload(configValues.value, clears.value)
    const r = await putIntegrationConfig(detail.value.manifest.id, payload)
    if (r.config) configValues.value = { ...r.config }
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
  const done = () => showToast(`已复制${label}：${text}`)
  if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
    navigator.clipboard.writeText(text).then(done, done)
  } else done()
}

let unsubRt: (() => void) | null = null
onMounted(() => {
  void caps.load()
  void load()
  unsubRt = rt.subscribe('integration', (raw) => {
    const f = raw as { id?: string; event?: string; action?: string; ok?: boolean; error?: string; summary?: string }
    if (!f?.id) return
    showToast(
      `${f.id}${f.action ? ` · ${f.action}` : ''}：${f.ok ? f.summary || '完成' : f.error || '失败'}`,
      f.ok ? 'info' : 'bad',
    )
    if (detailOpen.value && detail.value?.manifest.id === f.id) void refreshDetail()
    void fetchIntegrations()
      .then((r) => {
        items.value = r?.integrations ?? items.value
      })
      .catch(() => {})
  })
})
onBeforeUnmount(() => unsubRt?.())
</script>

<template>
  <PageHead title="外部集成" sub="受管外部程序（mole 反代 / vnt2 VPN / 未来其他程序）· 声明式清单驱动的统一配置面；默认关，无配置零行为变化">
    <template #actions><Button icon="refresh" @click="load()">刷新</Button></template>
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
  <div v-else-if="loading" class="card card-b"><Skeleton :rows="4" /></div>
  <div v-else class="int-grid">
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
    <article class="int-card future" @click="showToast('新增集成：新增 provider + manifest 后自动出现在这里（后端能力，前端占位）')">
      <span class="int-plus">+</span>
      <span>新增集成</span>
      <span class="cell-sub">新增 provider + manifest 即可</span>
    </article>
  </div>

  <Drawer :open="detailOpen" :title="detail ? `${detail.status.name} · ${detail.status.id}` : '集成详情'" icon="plug" width="int" @close="detailOpen = false">
    <div v-if="detailLoading" class="card-b"><Skeleton :rows="4" /></div>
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

  <Modal :open="!!actionConfirm" :title="`确认执行 ${actionConfirm}`" icon="alert" danger confirm-text="执行" :busy="actionBusy" @cancel="actionConfirm = ''" @confirm="doAction(actionConfirm)">
    <p class="cell-sub">危险动作：可能有外部副作用（断连/重建隧道等）。目标：<span class="mono">{{ detail?.manifest.id }}</span></p>
  </Modal>

  <Toast :show="toast.show" :message="toast.message" :tone="toast.tone" />
</template>
