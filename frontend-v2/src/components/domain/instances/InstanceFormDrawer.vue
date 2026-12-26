<script setup lang="ts">
// 实例新建/编辑抽屉（AUV2-T6；FIX1 A1/A2）：基本信息 → 分段参数（后端 schema 优先；string[] 逗号输入拆数组）→ 设备绑定双模式/按模型批量生成（绑定默认值对齐原型）。
import { computed, reactive, ref, watch } from 'vue'
import Drawer from '../../ui/Drawer.vue'
import Button from '../../ui/Button.vue'
import { bindDefaults, defaultParams, expandBatch, isStepParam, resolveFields, roleOf, type Role } from '../../../lib/instancesModel'
import { PLUGIN_SCHEMAS } from '../../../lib/pluginSchemas'
import type { DeviceEntry, DeviceModel } from '../../../lib/devmeta'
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
}>()
const emit = defineEmits<{
  close: []
  submit: [payload: { instId: string; config: Record<string, unknown>; newDevices: DeviceEntry[]; reload: boolean }]
}>()

const form = reactive({
  inst_id: '',
  inst_name: '',
  app_code: 'modbusClient',
  role: 'collect' as Role,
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
  params: {} as Record<string, number>,
})

const invalid = ref('')

/** string[] 字段的原始输入文本（逗号分隔）；避免 :value 回写打断输入中的逗号。 */
const arrInputs = reactive<Record<string, string>>({})

function joinArr(v: unknown): string {
  if (Array.isArray(v)) return v.join(',')
  return v === undefined || v === null ? '' : String(v)
}
function splitArr(raw: string): string[] {
  return raw.split(',').map((x) => x.trim()).filter(Boolean)
}
/** 字段集变化 / 表单重置后，用当前 config 回填 string[] 输入框。 */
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

const appCodeOptions = computed(() => {
  const all = new Set([...(props.sources ?? []), ...(props.sinks ?? [])])
  return [...all].sort()
})
const fields = computed(() => resolveFields(form.app_code, props.remoteSchemas))
const isCollectLike = computed(() => form.role === 'collect' || form.role === 'transform')
const models = computed(() => Object.values(props.models ?? {}))
const devices = computed(() => Object.values(props.devreg ?? {}))
// 按 model_id 在值里找（/devmodels 的 map 键不保证等于 model_id，例如旧测试/别名键）。
const selectedModel = computed<DeviceModel | null>(
  () => models.value.find((m) => m.model_id === bind.modelId) ?? null,
)
const stepParams = computed(() => (selectedModel.value?.params ?? []).filter(isStepParam))
const preview = computed(() =>
  expandBatch({ pattern: bind.pattern, count: bind.count, start: bind.start, params: bind.params, stepParams: stepParams.value, step: bind.step }),
)

/** 新建时的默认插件：北向取 sinks，其余取 sources（sources∪sinks 混排会让默认落到 luaNorth 这类北向插件）。 */
function defaultAppFor(role: Role): string {
  const pool = [...(role === 'north' ? (props.sinks ?? []) : (props.sources ?? []))].sort()
  return pool[0] ?? appCodeOptions.value[0] ?? 'modbusClient'
}

function defaultsFor(appCode: string): Record<string, unknown> {
  const fs = resolveFields(appCode, props.remoteSchemas) ?? PLUGIN_SCHEMAS[appCode] ?? []
  const out: Record<string, unknown> = {}
  for (const f of fs) if (f.default !== undefined) out[f.key] = f.default
  return out
}

function reset() {
  const e = props.entry
  form.inst_id = e?.inst_id ?? ''
  form.inst_name = e?.inst_name ?? ''
  form.role = e ? roleOf(e) : 'collect'
  form.app_code = e?.app_code ?? defaultAppFor(form.role)
  form.auto_start = e?.auto_start ?? true
  form.config = (e?.app_config as Record<string, unknown>) ?? defaultsFor(form.app_code)
  form.advancedMode = fields.value === null
  form.advanced = JSON.stringify(form.config, null, 2)
  bind.mode = 'existing'
  bind.rows = (e?.devices ?? []).map((d) => ({
    devid: d.devid,
    slave_id: String((d.bind as Record<string, string> | undefined)?.slave_id ?? ''),
    collect_group: String((d.bind as Record<string, string> | undefined)?.collect_group ?? ''),
    interval_ms: String((d.bind as Record<string, string> | undefined)?.interval_ms ?? ''),
  }))
  bind.modelId = models.value[0]?.model_id ?? ''
  bind.params = defaultParams(models.value[0])
  bind.pattern = 'dev_{n}'
  bind.count = 1
  bind.start = 1
  bind.step = 100
  invalid.value = ''
  syncArrInputs()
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
    if (!props.open || props.mode === 'edit' || !old) return
    form.config = defaultsFor(code)
    form.advancedMode = fields.value === null
    form.advanced = JSON.stringify(form.config, null, 2)
    syncArrInputs()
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

function addRow() {
  bind.rows.push({ devid: devices.value[0]?.devid ?? '', slave_id: '', collect_group: '', interval_ms: '' })
}

function buildDevices(config: Record<string, unknown>): { devices: { devid: string; bind: Record<string, string> }[]; newDevices: DeviceEntry[] } {
  if (!isCollectLike.value) return { devices: [], newDevices: [] }
  if (bind.mode === 'existing') {
    return {
      devices: bind.rows
        .filter((r) => r.devid)
        .map((r) => {
          const b: Record<string, string> = {}
          if (r.slave_id) b.slave_id = r.slave_id
          if (r.collect_group) b.collect_group = r.collect_group
          if (r.interval_ms) b.interval_ms = r.interval_ms
          return { devid: r.devid, bind: b }
        }),
      newDevices: [],
    }
  }
  const model = selectedModel.value
  if (!model) return { devices: [], newDevices: [] }
  const rows = preview.value
  const newDevices: DeviceEntry[] = rows.map((d) => ({
    devid: d.devid,
    model: model.model_id,
    params: Object.fromEntries(Object.entries(d.params).map(([k, v]) => [k, String(v)])),
    overrides: {},
    desc: null,
  }))
  // 绑定默认值来自实例 app_config（collect_group / interval_ms / Modbus 族 slave_id），与原型 bindDefaults 一致；
  // 不再从「已有绑定」行抄值（那是另一台设备的参数）。
  const bindObj = bindDefaults(form.app_code, config)
  return {
    devices: rows.map((d) => ({ devid: d.devid, bind: { ...bindObj } })),
    newDevices,
  }
}

function submit() {
  invalid.value = ''
  if (!form.inst_id.trim()) {
    invalid.value = '实例 ID 不能为空'
    return
  }
  if (!/^[A-Za-z0-9_-]+$/.test(form.inst_id)) {
    invalid.value = '实例 ID 只允许字母/数字/_/-'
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
  const { devices: devs, newDevices } = buildDevices(config)
  emit('submit', {
    instId: form.inst_id.trim(),
    config: {
      inst_id: form.inst_id.trim(),
      inst_name: form.inst_name,
      app_code: form.app_code,
      app_type: form.role === 'north' ? 'north' : 'south',
      auto_start: form.auto_start,
      app_config: config,
      devices: devs,
      ...(form.role === 'external' ? { host_kind: 'external' } : {}),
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
    <div class="field"><label for="if-id">实例 ID</label><input id="if-id" v-model="form.inst_id" class="input" :readonly="mode === 'edit'" /></div>
    <div class="field"><label for="if-name">显示名</label><input id="if-name" v-model="form.inst_name" class="input" placeholder="可选" /></div>
    <div class="field">
      <label for="if-plugin">插件</label>
      <select id="if-plugin" v-model="form.app_code" class="input" :disabled="mode === 'edit'">
        <option v-for="c in appCodeOptions" :key="c" :value="c">{{ c }}</option>
      </select>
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
      <label for="if-auto">自动启动</label>
      <label class="rt-opt"><input id="if-auto" v-model="form.auto_start" type="checkbox" />进程启动时拉起该实例</label>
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
      <div class="sec-title">设备绑定<span class="cell-sub"> · 点表始终来自设备模型</span></div>
      <div class="toolbar">
        <button type="button" class="chip" :aria-pressed="bind.mode === 'existing' ? 'true' : 'false'" @click="bind.mode = 'existing'">绑定已有设备</button>
        <button type="button" class="chip" :aria-pressed="bind.mode === 'model' ? 'true' : 'false'" @click="bind.mode = 'model'">按模型新建并绑定</button>
      </div>

      <template v-if="bind.mode === 'existing'">
        <div v-if="bind.rows.length === 0" class="note">尚未绑定设备；从设备注册表选择，或改用「按模型新建并绑定」。</div>
        <div v-for="(row, i) in bind.rows" :key="i" class="if-dev">
          <select v-model="row.devid" class="mini-select" aria-label="设备">
            <option value="">选择设备…</option>
            <option v-for="d in devices" :key="d.devid" :value="d.devid">{{ d.devid }}</option>
          </select>
          <input v-model="row.slave_id" class="input" placeholder="slave_id" aria-label="从站 ID" />
          <input v-model="row.collect_group" class="input" placeholder="collect_group" aria-label="采集组" />
          <button type="button" class="btn sm" @click="bind.rows.splice(i, 1)">移除</button>
        </div>
        <Button size="sm" icon="plus" @click="addRow()">添加绑定</Button>
      </template>

      <template v-else>
        <div class="field">
          <label for="if-model">设备模型</label>
          <select id="if-model" v-model="bind.modelId" class="input">
            <option v-for="m in models" :key="m.model_id" :value="m.model_id">{{ m.model_id }}</option>
          </select>
        </div>
        <div v-if="selectedModel" class="if-grid">
          <div v-for="p in selectedModel.params" :key="p" class="if-field">
            <label :for="`if-p-${p}`">{{ p }}<span v-if="isStepParam(p)" class="cell-sub">（按步长递增）</span></label>
            <input :id="`if-p-${p}`" v-model.number="bind.params[p]" class="input" type="number" />
          </div>
        </div>
        <div class="if-grid">
          <div class="if-field"><label for="if-pattern">设备 ID 模板</label><input id="if-pattern" v-model="bind.pattern" class="input" /></div>
          <div class="if-field"><label for="if-count">数量</label><input id="if-count" v-model.number="bind.count" class="input" type="number" min="0" /></div>
          <div class="if-field"><label for="if-start">起始 {n}</label><input id="if-start" v-model.number="bind.start" class="input" type="number" /></div>
          <div class="if-field"><label for="if-step">地址步长</label><input id="if-step" v-model.number="bind.step" class="input" type="number" /></div>
        </div>
        <div class="note">将新建 {{ preview.length }} 台设备并绑定：<span class="mono">{{ preview.map((p) => p.devid).join(', ') || '—' }}</span>（保存时先 devreg/set 再 inst/set，实例失败只回滚本次新建设备）</div>
      </template>
    </template>

    <template #footer>
      <Button @click="emit('close')">取消</Button>
      <Button variant="primary" icon="check" @click="submit()">{{ mode === 'edit' ? '保存并重载' : '保存' }}</Button>
    </template>
  </Drawer>
</template>
