<script setup lang="ts">
// 实例新建/编辑抽屉（AUV2-T6；FIX1 A1/A2；FIX3）：基本信息（角色过滤插件/宿主形态/外部自由 app_code）→
// 分段参数（后端 schema 优先；string[] 逗号输入拆数组）→ 设备绑定双模式（已有绑定含 interval_ms；
// 按模型新建：批量生成/单台 + 可编辑待新建行 + 绑定默认值对齐原型）。
import { computed, nextTick, reactive, ref, watch } from 'vue'
import Drawer from '../../ui/Drawer.vue'
import Button from '../../ui/Button.vue'
import Segmented from '../../ui/Segmented.vue'
import {
  appsForRole,
  bindDefaults,
  defaultParams,
  type ParamMap,
  expandBatch,
  findDuplicateDevids,
  isStepParam,
  resolveFields,
  roleOf,
  roleOfApp,
  type Role,
} from '../../../lib/instancesModel'
import { PLUGIN_SCHEMAS } from '../../../lib/pluginSchemas'
import { isPlatformManaged, type DeviceEntry, type DeviceModel } from '../../../lib/devmeta'
import type { RosterEntry } from '../../../api/overview'
import type { PluginField } from '../../../lib/pluginSchemas'

const props = defineProps<{
  open: boolean
  mode: 'create' | 'edit'
  entry: RosterEntry | null
  sources: string[]
  sinks: string[]
  remoteSchemas: Record<string, PluginField[]> | null
  models: Record<string, DeviceModel>
  devreg: Record<string, DeviceEntry>
  /** 实例表单内「新建本地模型」成功后回传的新模型 id（自动选中）。 */
  pickModelId?: string
  /** 预填（脚本页「新建测试实例」带入 app_code/role/script）。 */
  preset?: { appCode: string; role: Role; config?: Record<string, unknown> } | null
  /** 已有实例 ID（RV-06：新建时拦截重复 ID，避免 inst/set upsert 静默覆盖）。 */
  existingIds?: string[]
}>()
const emit = defineEmits<{
  close: []
  submit: [payload: { instId: string; config: Record<string, unknown>; newDevices: DeviceEntry[]; reload: boolean }]
  'request-new-model': []
  'goto-market': []
}>()

interface NewDeviceRow {
  devid: string
  model: string
  params: ParamMap
  slave_id: string
  collect_group: string
  interval_ms: string
}

const form = reactive({
  inst_id: '',
  inst_name: '',
  app_code: 'modbusClient',
  role: 'collect' as Role,
  host_kind: 'builtin' as 'builtin' | 'external',
  auto_start: true,
  config: {} as Record<string, unknown>,
  advanced: '',
  advancedMode: false,
})

const bind = reactive({
  mode: 'existing' as 'existing' | 'model',
  rows: [] as { devid: string; slave_id: string; collect_group: string; interval_ms: string }[],
  modelId: '',
  pattern: 'dev_{n}',
  count: 1,
  start: 1,
  step: 100,
  params: {} as ParamMap,
  newDevices: [] as NewDeviceRow[],
})

const invalid = ref('')
/** reset() 期间置位：抑制 role/app_code watcher 覆盖预填/编辑配置。 */
let resetting = false

/** string[] 字段的原始输入文本（逗号分隔）；避免 :value 回写打断输入中的逗号。 */
const arrInputs = reactive<Record<string, string>>({})

function joinArr(v: unknown): string {
  if (Array.isArray(v)) return v.join(',')
  return v === undefined || v === null ? '' : String(v)
}
function splitArr(raw: string): string[] {
  return raw.split(',').map((x) => x.trim()).filter(Boolean)
}
function syncArrInputs() {
  for (const k of Object.keys(arrInputs)) delete arrInputs[k]
  for (const f of fields.value ?? []) if (f.type === 'string[]') arrInputs[f.key] = joinArr(form.config[f.key])
}
function onArrInput(f: PluginField, e: Event) {
  const raw = (e.target as HTMLInputElement).value
  arrInputs[f.key] = raw
  const arr = splitArr(raw)
  if (arr.length) form.config[f.key] = arr
  else delete form.config[f.key]
}
/** 提交前按字段类型归一：string[] 字符串 → 数组（历史数据可能是整串）；number 空串 → 删键。 */
function normalizeFieldTypes(config: Record<string, unknown>) {
  for (const f of fields.value ?? []) {
    if (!(f.key in config)) continue
    const v = config[f.key]
    if (f.type === 'string[]' && typeof v === 'string') {
      const arr = splitArr(v)
      if (arr.length) config[f.key] = arr
      else delete config[f.key]
    } else if (f.type === 'number' && (v === '' || v === null)) delete config[f.key]
  }
}

const allApps = computed(() => {
  const all = new Set([...(props.sources ?? []), ...(props.sinks ?? [])])
  return [...all].sort()
})
const isExternal = computed(() => form.role === 'external' || form.host_kind === 'external')
/** 插件下拉按角色过滤（FIX3）：北向取 sinks、其余取 sources 中同角色插件；外部为自由填写。 */
const pluginOptions = computed(() => {
  const list = appsForRole(form.role, props.sources ?? [], props.sinks ?? [])
  const base = list.length ? list : allApps.value
  // 预填/编辑态的 app_code 可能不在当前 sources 清单（如 /plugins 未载入）——补进选项，避免下拉空白
  if (form.role !== 'external' && form.app_code && !base.includes(form.app_code)) return [...base, form.app_code].sort()
  return base
})

const fields = computed(() => resolveFields(form.app_code, props.remoteSchemas))
// RV-05：外部插件实例（sidecar）同样需要 devices 点表下发，纳入设备绑定表单。
const isCollectLike = computed(() => form.role === 'collect' || form.role === 'transform' || form.role === 'external')
const models = computed(() => Object.values(props.models ?? {}))
const devices = computed(() => Object.values(props.devreg ?? {}))
// 按 model_id 在值里找（/devmodels 的 map 键不保证等于 model_id，例如旧测试/别名键）。
const selectedModel = computed<DeviceModel | null>(() => models.value.find((m) => m.model_id === bind.modelId) ?? null)
const stepParams = computed(() => (selectedModel.value?.params ?? []).filter(isStepParam))

/** 新建时的默认插件：按角色取（北向 sinks / 其余 sources）；外部为空（自由填 app_code）。 */
function defaultAppFor(role: Role): string {
  const pool = appsForRole(role, props.sources ?? [], props.sinks ?? [])
  return pool[0] ?? allApps.value[0] ?? 'modbusClient'
}

function defaultsFor(appCode: string): Record<string, unknown> {
  const fs = resolveFields(appCode, props.remoteSchemas) ?? PLUGIN_SCHEMAS[appCode] ?? []
  const out: Record<string, unknown> = {}
  for (const f of fs) if (f.default !== undefined) out[f.key] = f.default
  return out
}

function reset() {
  resetting = true
  const e = props.entry
  const p = props.mode === 'create' ? props.preset : null
  form.inst_id = e?.inst_id ?? ''
  form.inst_name = e?.inst_name ?? ''
  form.role = e ? roleOf(e) : (p?.role ?? 'collect')
  form.host_kind = e?.host_kind === 'external' ? 'external' : 'builtin'
  form.app_code = e?.app_code ?? (form.role === 'external' ? '' : (p?.appCode ?? defaultAppFor(form.role)))
  form.auto_start = e?.auto_start ?? true
  const baseConfig = (e?.app_config as Record<string, unknown>) ?? defaultsFor(form.app_code)
  form.config = p?.config ? { ...baseConfig, ...p.config } : baseConfig
  form.advancedMode = fields.value === null
  form.advanced = JSON.stringify(form.config, null, 2)
  bind.mode = 'existing'
  bind.rows = (e?.devices ?? []).map((d) => {
    const b = (d.bind ?? {}) as Record<string, string>
    return {
      devid: d.devid,
      slave_id: String(b.slave_id ?? ''),
      collect_group: String(b.collect_group ?? ''),
      interval_ms: String(b.interval_ms ?? ''),
    }
  })
  bind.modelId = models.value[0]?.model_id ?? ''
  bind.params = defaultParams(models.value[0])
  bind.newDevices = []
  bind.pattern = 'dev_{n}'
  bind.count = 1
  bind.start = 1
  bind.step = 100
  invalid.value = ''
  syncArrInputs()
  void nextTick(() => {
    resetting = false
  })
}

watch(
  () => props.open,
  (open) => {
    if (open) reset()
  },
  { immediate: true },
)

watch(
  () => form.app_code,
  (code, old) => {
    if (resetting || !props.open || props.mode === 'edit' || code === old) return
    form.config = defaultsFor(code)
    form.advancedMode = fields.value === null
    form.advanced = JSON.stringify(form.config, null, 2)
    syncArrInputs()
  },
)

watch(
  () => form.role,
  (role, old) => {
    if (resetting || !props.open || props.mode === 'edit' || role === old) return
    form.app_code = role === 'external' ? '' : defaultAppFor(role)
  },
)

watch(selectedModel, (m) => {
  if (m) bind.params = defaultParams(m)
})

// 表单可能在 devmodels 还在路上时打开：模型列表到达后补默认选中，避免「按模型新建」下拉空白。
watch(models, (list) => {
  if (!bind.modelId && list.length) {
    bind.modelId = list[0].model_id
    bind.params = defaultParams(list[0])
  }
})

// 实例表单内「新建本地模型」完成后回传的新模型 id → 自动选中。
watch(
  () => props.pickModelId,
  (id) => {
    if (!id) return
    const m = models.value.find((x) => x.model_id === id)
    if (m) {
      bind.modelId = id
      bind.params = defaultParams(m)
    }
  },
)

function addRow() {
  bind.rows.push({ devid: devices.value[0]?.devid ?? '', slave_id: '', collect_group: '', interval_ms: '' })
}

function paramsOfModel(modelId: string): string[] {
  return models.value.find((m) => m.model_id === modelId)?.params ?? []
}

function newDeviceRow(devid: string, modelId: string, params: ParamMap): NewDeviceRow {
  const def = bindDefaults(form.app_code, form.config)
  return {
    devid,
    model: modelId,
    params: { ...params },
    slave_id: def.slave_id ?? '',
    collect_group: def.collect_group ?? '',
    interval_ms: def.interval_ms ?? '',
  }
}

function genBatch() {
  const m = selectedModel.value
  if (!m) {
    invalid.value = '请先选择设备模型'
    return
  }
  invalid.value = ''
  const rows = expandBatch({
    pattern: bind.pattern || 'dev_{n}',
    count: Math.max(1, Math.min(Number(bind.count) || 1, 50)),
    start: Number(bind.start) || 1,
    params: bind.params,
    stepParams: stepParams.value,
    step: Number(bind.step) || 0,
  })
  for (const r of rows) bind.newDevices.push(newDeviceRow(r.devid, m.model_id, r.params))
}

function addOne() {
  const m = selectedModel.value
  if (!m) {
    invalid.value = '请先选择设备模型'
    return
  }
  invalid.value = ''
  const used = new Set([...bind.newDevices.map((d) => d.devid), ...Object.keys(props.devreg ?? {})])
  let n = bind.newDevices.length + 1
  while (used.has(`dev_new${n}`)) n += 1
  bind.newDevices.push(newDeviceRow(`dev_new${n}`, m.model_id, { ...bind.params }))
}

function bindObjOf(row: { slave_id: string; collect_group: string; interval_ms: string }): Record<string, string> {
  const b: Record<string, string> = {}
  if (row.slave_id) b.slave_id = row.slave_id
  if (row.collect_group) b.collect_group = row.collect_group
  if (row.interval_ms) b.interval_ms = row.interval_ms
  return b
}

function buildDevices(): { devices: { devid: string; bind: Record<string, string> }[]; newDevices: DeviceEntry[] } {
  if (!isCollectLike.value) return { devices: [], newDevices: [] }
  if (bind.mode === 'existing') {
    return {
      devices: bind.rows.filter((r) => r.devid.trim()).map((r) => ({ devid: r.devid.trim(), bind: bindObjOf(r) })),
      newDevices: [],
    }
  }
  const rows = bind.newDevices.filter((r) => r.devid.trim())
  const newDevices: DeviceEntry[] = rows.map((r) => ({
    devid: r.devid.trim(),
    model: r.model,
    params: Object.fromEntries(Object.entries(r.params).map(([k, v]) => [k, String(v)])),
    overrides: {},
    desc: null,
  }))
  return {
    devices: rows.map((r) => ({ devid: r.devid.trim(), bind: bindObjOf(r) })),
    newDevices,
  }
}

function submit() {
  invalid.value = ''
  const id = form.inst_id.trim()
  if (!/^[a-z0-9][a-z0-9_-]{1,63}$/.test(id)) {
    invalid.value = '实例 ID 非法：仅小写字母、数字、下划线、连字符，2–64 位'
    return
  }
  if (props.mode === 'create' && (props.existingIds ?? []).includes(id)) {
    invalid.value = `实例 ID 已存在：${id}`
    return
  }
  if (isExternal.value && !form.app_code.trim()) {
    invalid.value = '外部插件名不能为空'
    return
  }
  let config: Record<string, unknown> = form.config
  if (form.advancedMode) {
    try {
      config = JSON.parse(form.advanced || '{}') as Record<string, unknown>
    } catch {
      invalid.value = '参数 JSON 解析失败：请检查语法'
      return
    }
  }
  normalizeFieldTypes(config)

  const devids = [
    ...bind.rows.map((r) => r.devid.trim()).filter(Boolean),
    ...bind.newDevices.map((d) => d.devid.trim()).filter(Boolean),
  ]
  const dup = findDuplicateDevids(devids)
  if (dup.length) {
    invalid.value = `重复绑定设备：${dup.join('、')}`
    return
  }
  if (isCollectLike.value && bind.mode === 'model') {
    const bad = bind.newDevices.map((d) => d.devid.trim()).filter((d) => d && !/^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$/.test(d))
    if (bad.length) {
      invalid.value = `新建设备 ID 非法：${bad[0]}`
      return
    }
    const existing = new Set(Object.keys(props.devreg ?? {}))
    const clash = devids.filter((d) => existing.has(d))
    if (clash.length) {
      invalid.value = `设备 ID 已存在：${clash.join('、')}`
      return
    }
  }

  const appCode = isExternal.value ? form.app_code.trim() : form.app_code
  const { devices: devs, newDevices } = buildDevices()
  emit('submit', {
    instId: id,
    config: {
      inst_id: id,
      inst_name: form.inst_name,
      app_code: appCode,
      app_type: form.role === 'north' ? 'north' : 'south',
      auto_start: form.auto_start,
      app_config: config,
      devices: devs,
      ...(isExternal.value ? { host_kind: 'external' } : {}),
    },
    newDevices,
    reload: props.mode === 'edit',
  })
}
</script>

<template>
  <Drawer
    :open="open"
    :title="mode === 'create' ? '新建实例' : `编辑实例 · ${form.inst_id}`"
    :sub="mode === 'edit' ? '读-改-写 POST /inst/set；改周期/采集组需保存并重载' : ''"
    icon="plus"
    width="form"
    @close="emit('close')"
  >
    <div v-if="invalid" class="note warn" role="alert">{{ invalid }}</div>

    <div class="sec-title">基本信息</div>
    <div class="field"><label for="if-id">实例 ID</label><input id="if-id" v-model="form.inst_id" class="input" :readonly="mode === 'edit'" placeholder="小写字母 / 数字 / 下划线" /></div>
    <div class="field"><label for="if-name">显示名</label><input id="if-name" v-model="form.inst_name" class="input" placeholder="可选" /></div>
    <div v-if="isExternal" class="field">
      <label for="if-plugin">插件名（外部）</label>
      <input id="if-plugin" v-model="form.app_code" class="input" :readonly="mode === 'edit'" placeholder="外部进程声明的 app_code" />
      <span class="help">外部插件经 bridge 报到，任意语言</span>
    </div>
    <div v-else class="field">
      <label for="if-plugin">插件</label>
      <select id="if-plugin" v-model="form.app_code" class="input" :disabled="mode === 'edit'">
        <option v-for="c in pluginOptions" :key="c" :value="c">{{ c }} · {{ roleOfApp(c) }}</option>
      </select>
      <span class="help">决定 app_config 表单：后端 /plugins schemas 优先，缺失或不识别版本时回落本地镜像；均无则 JSON 文本框</span>
    </div>
    <div class="field">
      <label for="if-role">角色</label>
      <select id="if-role" v-model="form.role" class="input" :disabled="mode === 'edit'">
        <option value="collect">采集</option>
        <option value="transform">加工</option>
        <option value="north">北向</option>
        <option value="external">外部插件</option>
        <option value="system">系统</option>
      </select>
    </div>
    <div class="field">
      <label for="if-host">宿主形态</label>
      <select id="if-host" v-model="form.host_kind" class="input" :disabled="mode === 'edit'">
        <option value="builtin">内置（进程内 Rust）</option>
        <option value="external">外部（bridge 接入）</option>
      </select>
    </div>
    <div class="field">
      <label for="if-auto">自动启动</label>
      <label class="rt-opt"><input id="if-auto" v-model="form.auto_start" type="checkbox" />进程启动时自动拉起该实例</label>
    </div>

    <div class="sec-title">分段参数<span class="cell-sub"> · 后端 schema 优先，取不到回落本地镜像</span></div>
    <template v-if="!form.advancedMode && fields">
      <div v-for="f in fields" :key="f.key" class="field">
        <label :for="`if-${f.key}`">{{ f.label }}</label>
        <select v-if="f.type === 'select'" :id="`if-${f.key}`" v-model="form.config[f.key]" class="input">
          <option v-for="o in f.options" :key="o" :value="o">{{ o }}</option>
        </select>
        <label v-else-if="f.type === 'bool'" class="rt-opt">
          <input :id="`if-${f.key}`" v-model="form.config[f.key]" type="checkbox" />{{ f.hint || '启用' }}
        </label>
        <input
          v-else-if="f.type === 'string[]'"
          :id="`if-${f.key}`"
          class="input"
          :value="arrInputs[f.key] ?? ''"
          placeholder="逗号分隔"
          @input="onArrInput(f, $event)"
        />
        <input
          v-else
          :id="`if-${f.key}`"
          v-model="form.config[f.key]"
          class="input"
          :type="f.type === 'number' ? 'number' : 'text'"
          :placeholder="f.hint || ''"
        />
        <span v-if="f.hint" class="help">{{ f.hint }}</span>
      </div>
    </template>
    <template v-else>
      <div class="note">该插件无字段 schema，使用整包 JSON 编辑（其余插件后续逐个扩展 schema）。</div>
      <textarea v-model="form.advanced" class="payload" aria-label="插件参数 JSON" spellcheck="false" />
    </template>

    <template v-if="isCollectLike">
      <div class="sec-title">设备绑定<span class="cell-sub"> · 点表始终来自设备模型；可绑定已有设备，也可按模型一次新建并绑定多台</span></div>
      <Segmented
        v-model="bind.mode"
        :options="[{ value: 'existing', label: '绑定已有设备' }, { value: 'model', label: '按模型新建并绑定' }]"
        label="绑定方式"
      />

      <template v-if="bind.mode === 'existing'">
        <p v-if="bind.rows.length === 0" class="muted-box">暂无绑定。设备与点表在「模型与脚本 / 设备模型」管理；也可切到「按模型新建并绑定」。</p>
        <div v-for="(row, i) in bind.rows" :key="i" class="if-dev">
          <select v-model="row.devid" class="mini-select" aria-label="设备">
            <option value="">选择设备…</option>
            <option v-for="d in devices" :key="d.devid" :value="d.devid">{{ d.devid }}</option>
          </select>
          <label class="if-bind"><span>slave_id</span><input v-model="row.slave_id" class="input" aria-label="slave_id" /></label>
          <label class="if-bind"><span>collect_group</span><input v-model="row.collect_group" class="input" aria-label="collect_group" placeholder="group1" /></label>
          <label class="if-bind"><span>interval_ms</span><input v-model="row.interval_ms" class="input" type="number" aria-label="interval_ms" /></label>
          <Button size="sm" variant="danger" icon="unlink" @click="bind.rows.splice(i, 1)">解绑</Button>
        </div>
        <Button size="sm" icon="plus" @click="addRow()">绑定已有设备</Button>
        <p class="help" style="margin-top: 6px">采集组 <span class="mono">collect_group</span> / <span class="mono">interval_ms</span> 属启动期配置：同组设备共享到期计划，同组多设备声明必须一致，改后需重载实例。</p>
      </template>

      <template v-else>
        <div class="toolbar">
          <label for="if-model" class="cell-sub">设备模型</label>
          <select id="if-model" v-model="bind.modelId" class="mini-select">
            <option v-for="m in models" :key="m.model_id" :value="m.model_id">
              {{ m.model_id }} · {{ m.name || m.model_id }} · {{ isPlatformManaged(m) ? '平台托管' : '本地' }}
            </option>
          </select>
          <Button size="sm" icon="plus" @click="emit('request-new-model')">新建本地模型</Button>
          <Button size="sm" icon="cloud-download" @click="emit('goto-market')">去云端市场下载</Button>
        </div>
        <p v-if="!selectedModel" class="cell-sub">选择模型后填写实例化参数（如 hbase / io / dev），可一次生成多台设备并同时绑定到本实例。</p>
        <template v-else>
          <div v-if="selectedModel.params.length" class="if-grid">
            <div v-for="p in selectedModel.params" :key="p" class="if-field">
              <label :for="`if-p-${p}`">{{ selectedModel.param_specs?.[p]?.desc || p }} <span class="mono cell-sub">{{ p }}</span></label>
              <input v-if="typeof bind.params[p] === 'string'" :id="`if-p-${p}`" v-model="bind.params[p]" class="input" type="text" />
              <input v-else :id="`if-p-${p}`" v-model.number="bind.params[p]" class="input" type="number" />
            </div>
          </div>
          <p v-else class="cell-sub">该模型无实例化参数</p>
          <div class="if-grid">
            <div class="if-field"><label for="if-pattern">设备 ID 模板</label><input id="if-pattern" v-model="bind.pattern" class="input" /></div>
            <div class="if-field"><label for="if-start">起始</label><input id="if-start" v-model.number="bind.start" class="input" type="number" /></div>
            <div class="if-field"><label for="if-count">数量</label><input id="if-count" v-model.number="bind.count" class="input" type="number" min="1" /></div>
            <div class="if-field"><label for="if-step">参数步长</label><input id="if-step" v-model.number="bind.step" class="input" type="number" /></div>
          </div>
          <div class="toolbar">
            <Button size="sm" icon="plus" @click="genBatch()">批量生成</Button>
            <Button size="sm" icon="plus" @click="addOne()">单台</Button>
          </div>
          <p class="cell-sub">模板里的 <span class="mono">{n}</span> 替换为起始值递增；地址块类数值参数按「参数步长」递增（如 hbase 0 / 100 / 200）。</p>
        </template>

        <div v-if="bind.newDevices.length === 0" class="muted-box">还没有待新建设备。选择模型后批量生成或添加单台。</div>
        <div v-for="(nd, i) in bind.newDevices" :key="i" class="if-dev">
          <span class="tag managed">将新建</span>
          <input v-model="nd.devid" class="input dev" :aria-label="`新建设备 ID ${i + 1}`" placeholder="devid" />
          <label v-for="p in paramsOfModel(nd.model)" :key="p" class="if-bind">
            <span>{{ p }}</span>
            <input v-if="typeof nd.params[p] === 'string'" v-model="nd.params[p]" class="input" type="text" :aria-label="`新设备 ${i + 1} 参数 ${p}`" />
            <input v-else v-model.number="nd.params[p]" class="input" type="number" :aria-label="`新设备 ${i + 1} 参数 ${p}`" />
          </label>
          <label class="if-bind"><span>slave_id</span><input v-model="nd.slave_id" class="input" :aria-label="`新设备 ${i + 1} slave_id`" /></label>
          <label class="if-bind"><span>collect_group</span><input v-model="nd.collect_group" class="input" :aria-label="`新设备 ${i + 1} collect_group`" /></label>
          <label class="if-bind"><span>interval_ms</span><input v-model="nd.interval_ms" class="input" type="number" :aria-label="`新设备 ${i + 1} interval_ms`" /></label>
          <Button size="sm" variant="danger" icon="trash" @click="bind.newDevices.splice(i, 1)">移除</Button>
        </div>
        <p v-if="bind.newDevices.length" class="note" style="margin-top: 8px">将新建 {{ bind.newDevices.length }} 台设备并绑定：<span class="mono">{{ bind.newDevices.map((d) => d.devid).join(', ') }}</span></p>
        <p class="help" style="margin-top: 6px">保存时一次提交：前端编排先逐台 <span class="mono">POST /api/v1/devreg/set</span> 新建设备，再 <span class="mono">POST /api/v1/inst/set</span> 保存实例并绑定。若实例保存失败，<b>仅回滚本次新建的设备</b>，已有设备与绑定不动。新建设备同时进入全局设备注册表，后续其他实例可复用。</p>
      </template>
    </template>

    <template #footer>
      <Button @click="emit('close')">取消</Button>
      <Button variant="primary" icon="check" @click="submit()">{{ mode === 'edit' ? '保存并重载' : '保存' }}</Button>
    </template>
  </Drawer>
</template>
