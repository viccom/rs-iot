<script setup lang="ts">
// 模型新建/编辑抽屉（AUV2-T9；FIX4）：基本信息（品类/协议下拉）/ 实例化参数（名+说明+默认值）/ 标签模板（含描述列）。
import { reactive, ref, watch } from 'vue'
import Drawer from '../../ui/Drawer.vue'
import Button from '../../ui/Button.vue'
import { validateModel, type DeviceModel, type TagTemplate } from '../../../lib/devmeta'
import { MODEL_CATEGORIES, MODEL_PROTOCOLS } from '../../../lib/modelsModel'

const props = defineProps<{ open: boolean; mode: 'create' | 'edit'; model: DeviceModel | null }>()
const emit = defineEmits<{ close: []; submit: [model: DeviceModel] }>()

const f = reactive({
  model_id: '',
  name: '',
  vendor: '',
  model_no: '',
  category: '',
  protocol: '',
  desc: '',
})
/** 实例化参数行：名 / 说明 / 默认值（写回 params + param_specs）。 */
const params = ref<{ k: string; desc: string; def: string }[]>([])
const tags = ref<TagTemplate[]>([])
const error = ref('')

function blankTag(): TagTemplate {
  return { name: '', data_type: 'f32', desc: null, unit: null, addr: null, rw: 'r', props: { history: true, deadband: null, desc: null, unit: null } }
}

watch(
  () => props.open,
  (open) => {
    if (!open) return
    const m = props.model
    f.model_id = m?.model_id ?? ''
    f.name = m?.name ?? ''
    f.vendor = m?.vendor ?? ''
    f.model_no = m?.model_no ?? ''
    f.category = m?.category ?? ''
    f.protocol = m?.protocol ?? ''
    f.desc = m?.desc ?? ''
    params.value = (m?.params ?? []).map((k) => ({
      k,
      desc: m?.param_specs?.[k]?.desc ?? '',
      def: m?.param_specs?.[k]?.default ?? '',
    }))
    tags.value = (m?.tags ?? []).map((t) => ({ ...t, props: { ...t.props } }))
    if (tags.value.length === 0) tags.value = [blankTag()]
    error.value = ''
  },
  { immediate: true },
)

/** 下拉选项：内置清单 + 当前值（已有自定义值不丢）。 */
const catOptions = () => (f.category && !MODEL_CATEGORIES.includes(f.category) ? [f.category, ...MODEL_CATEGORIES] : MODEL_CATEGORIES)
const protoOptions = () => (f.protocol && !MODEL_PROTOCOLS.includes(f.protocol) ? [f.protocol, ...MODEL_PROTOCOLS] : MODEL_PROTOCOLS)

function build(): DeviceModel {
  const ps = params.value.filter((p) => p.k.trim())
  const names = ps.map((p) => p.k.trim())
  const specs: Record<string, { desc?: string | null; default?: string | null }> = {}
  for (const p of ps) {
    const desc = p.desc.trim()
    const def = p.def.trim()
    if (desc || def) specs[p.k.trim()] = { ...(desc ? { desc } : {}), ...(def ? { default: def } : {}) }
  }
  const dup = names.find((n, i) => names.indexOf(n) !== i)
  if (dup) error.value = `实例化参数重复：${dup}`
  return {
    model_id: f.model_id.trim(),
    name: f.name || null,
    vendor: f.vendor || null,
    model_no: f.model_no || null,
    category: f.category || null,
    protocol: f.protocol || null,
    desc: f.desc || null,
    params: names,
    ...(Object.keys(specs).length ? { param_specs: specs } : {}),
    // RV-38：数字输入清空后 v-model.number 会留 ''/NaN，统一归一为 null（继承/未设），避免提交非法 deadband
    tags: tags.value
      .filter((t) => t.name)
      .map((t) => {
        const db = t.props?.deadband
        return {
          ...t,
          props: {
            ...(t.props ?? {}),
            deadband: typeof db === 'number' && Number.isFinite(db) ? db : null,
          },
        }
      }),
    provenance: props.model?.provenance ?? null,
  }
}

function submit() {
  error.value = ''
  const m = build()
  if (error.value) return
  const errors = validateModel(m)
  if (errors.length) {
    error.value = errors[0]
    return
  }
  emit('submit', m)
}
</script>

<template>
  <Drawer :open="open" :title="mode === 'create' ? '新建模型' : `编辑模型 · ${f.model_id}`" icon="cpu" width="model" @close="emit('close')">
    <div v-if="error" class="note warn" role="alert">{{ error }}</div>
    <div class="sec-title">基本信息</div>
    <div class="field"><label for="mf-id">模型 ID</label><input id="mf-id" v-model="f.model_id" class="input" :readonly="mode === 'edit'" placeholder="如 wm-basic@1（创建后不可改）" /></div>
    <div class="field"><label for="mf-name">显示名称</label><input id="mf-name" v-model="f.name" class="input" /></div>
    <div class="field"><label for="mf-vendor">厂商</label><input id="mf-vendor" v-model="f.vendor" class="input" /></div>
    <div class="field"><label for="mf-no">型号</label><input id="mf-no" v-model="f.model_no" class="input" /></div>
    <div class="field">
      <label for="mf-cat">品类</label>
      <select id="mf-cat" v-model="f.category" class="input">
        <option value="">（未设置）</option>
        <option v-for="c in catOptions()" :key="c" :value="c">{{ c }}</option>
      </select>
    </div>
    <div class="field">
      <label for="mf-proto">协议</label>
      <select id="mf-proto" v-model="f.protocol" class="input">
        <option value="">（未设置）</option>
        <option v-for="p in protoOptions()" :key="p" :value="p">{{ p }}</option>
      </select>
    </div>
    <div class="field"><label for="mf-desc">描述</label><textarea id="mf-desc" v-model="f.desc" class="payload" rows="2" /></div>

    <div class="sec-title">实例化参数 <span class="cell-sub">创建设备时填写；标签地址可用 {param} 占位</span></div>
    <div v-for="(_, i) in params" :key="i" class="if-dev">
      <input v-model="params[i].k" class="input" :aria-label="`参数 ${i + 1} 名称`" placeholder="参数名，如 hbase" />
      <input v-model="params[i].desc" class="input" :aria-label="`参数 ${i + 1} 说明`" placeholder="说明" />
      <input v-model="params[i].def" class="input" :aria-label="`参数 ${i + 1} 默认值`" placeholder="默认值" />
      <button type="button" class="btn sm" @click="params.splice(i, 1)">移除</button>
    </div>
    <p v-if="params.length === 0" class="cell-sub">暂无实例化参数（如 OPC UA 的 dev 可留空）</p>
    <Button size="sm" icon="plus" @click="params.push({ k: '', desc: '', def: '' })">添加参数</Button>

    <div class="sec-title">标签模板 <span class="cell-sub">点表 tag / 类型 / 参数化地址 / rw / 归档 / 死区 / 单位 / 描述</span></div>
    <div class="table-wrap">
      <table class="mf-tags">
        <thead><tr><th>tag</th><th>类型</th><th>地址（支持 {param} 占位）</th><th>rw</th><th>归档</th><th>死区</th><th>单位</th><th>描述</th><th /></tr></thead>
        <tbody>
          <tr v-for="(t, i) in tags" :key="i">
            <td><input v-model="t.name" class="input" :aria-label="`tag ${i + 1} 名称`" /></td>
            <td><select v-model="t.data_type" class="mini-select" :aria-label="`tag ${i + 1} 类型`"><option>f32</option><option>f64</option><option>i32</option><option>i64</option><option>u16</option><option>bool</option><option>str</option></select></td>
            <td><input v-model="t.addr" class="input" :aria-label="`tag ${i + 1} 地址`" /></td>
            <td><select v-model="t.rw" class="mini-select" :aria-label="`tag ${i + 1} 读写`"><option value="r">r</option><option value="rw">rw</option></select></td>
            <td class="c"><input v-model="t.props.history" type="checkbox" :aria-label="`tag ${i + 1} 归档`" /></td>
            <td><input v-model.number="t.props.deadband" class="input num" type="number" :aria-label="`tag ${i + 1} 死区`" /></td>
            <td><input v-model="t.unit" class="input" :aria-label="`tag ${i + 1} 单位`" /></td>
            <td><input v-model="t.desc" class="input" :aria-label="`tag ${i + 1} 描述`" /></td>
            <td class="c"><button type="button" class="btn sm danger" :aria-label="`移除 tag ${i + 1}`" @click="tags.splice(i, 1)">移除</button></td>
          </tr>
        </tbody>
      </table>
    </div>
    <Button size="sm" icon="plus" @click="tags.push(blankTag())">添加标签</Button>

    <p class="note" style="margin-top: 12px">
      新建走 <span class="mono">POST /api/v1/devmodel/set</span>（本地模型，create-only、重名 409）；编辑走 <span class="mono">POST /api/v1/devmodel/update</span>（整包替换 + 引用完整性预检，引用设备需重启实例生效）。变量地址支持 <span class="mono">{param}</span> 占位；标签 <span class="mono">rw=rw</span> 决定数据页「下置」是否可用。
    </p>

    <template #footer>
      <Button @click="emit('close')">取消</Button>
      <Button variant="primary" icon="check" @click="submit()">{{ mode === 'edit' ? '保存模型' : '创建本地模型' }}</Button>
    </template>
  </Drawer>
</template>
