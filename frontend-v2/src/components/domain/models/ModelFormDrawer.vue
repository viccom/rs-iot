<script setup lang="ts">
// 模型新建/编辑抽屉（AUV2-T9）：基本信息 / 实例化参数 / 标签模板表。
import { reactive, ref, watch } from 'vue'
import Drawer from '../../ui/Drawer.vue'
import Button from '../../ui/Button.vue'
import { validateModel, type DeviceModel, type TagTemplate } from '../../../lib/devmeta'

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
const params = ref<string[]>([])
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
    params.value = [...(m?.params ?? [])]
    tags.value = (m?.tags ?? []).map((t) => ({ ...t, props: { ...t.props } }))
    if (tags.value.length === 0) tags.value = [blankTag()]
    error.value = ''
  },
  { immediate: true },
)

function build(): DeviceModel {
  return {
    model_id: f.model_id.trim(),
    name: f.name || null,
    vendor: f.vendor || null,
    model_no: f.model_no || null,
    category: f.category || null,
    protocol: f.protocol || null,
    desc: f.desc || null,
    params: params.value.filter(Boolean),
    tags: tags.value.filter((t) => t.name),
    provenance: props.model?.provenance ?? null,
  }
}

function submit() {
  const m = build()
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
    <div class="field"><label for="mf-cat">品类</label><input id="mf-cat" v-model="f.category" class="input" placeholder="water-meter / plc …" /></div>
    <div class="field"><label for="mf-proto">协议</label><input id="mf-proto" v-model="f.protocol" class="input" placeholder="modbus / opcua …" /></div>
    <div class="field"><label for="mf-desc">描述</label><input id="mf-desc" v-model="f.desc" class="input" /></div>

    <div class="sec-title">实例化参数</div>
    <div v-for="(_, i) in params" :key="i" class="if-dev">
      <input v-model="params[i]" class="input" :aria-label="`参数 ${i + 1}`" placeholder="参数名，如 hbase" />
      <button type="button" class="btn sm" @click="params.splice(i, 1)">移除</button>
    </div>
    <Button size="sm" icon="plus" @click="params.push('')">添加参数</Button>

    <div class="sec-title">标签模板</div>
    <div class="table-wrap">
      <table class="mf-tags">
        <thead><tr><th>tag</th><th>类型</th><th>地址（支持 {param} 占位）</th><th>rw</th><th>归档</th><th>死区</th><th>单位</th><th /></tr></thead>
        <tbody>
          <tr v-for="(t, i) in tags" :key="i">
            <td><input v-model="t.name" class="input" :aria-label="`tag ${i + 1} 名称`" /></td>
            <td><select v-model="t.data_type" class="mini-select" :aria-label="`tag ${i + 1} 类型`"><option>f32</option><option>f64</option><option>i32</option><option>i64</option><option>u16</option><option>bool</option><option>str</option></select></td>
            <td><input v-model="t.addr" class="input" :aria-label="`tag ${i + 1} 地址`" /></td>
            <td><select v-model="t.rw" class="mini-select" :aria-label="`tag ${i + 1} 读写`"><option value="r">r</option><option value="rw">rw</option></select></td>
            <td class="c"><input v-model="t.props.history" type="checkbox" :aria-label="`tag ${i + 1} 归档`" /></td>
            <td><input v-model.number="t.props.deadband" class="input num" type="number" :aria-label="`tag ${i + 1} 死区`" /></td>
            <td><input v-model="t.unit" class="input" :aria-label="`tag ${i + 1} 单位`" /></td>
            <td class="c"><button type="button" class="btn sm" :aria-label="`移除 tag ${i + 1}`" @click="tags.splice(i, 1)">移除</button></td>
          </tr>
        </tbody>
      </table>
    </div>
    <Button size="sm" icon="plus" @click="tags.push(blankTag())">添加标签</Button>

    <template #footer>
      <Button @click="emit('close')">取消</Button>
      <Button variant="primary" icon="check" @click="submit()">保存</Button>
    </template>
  </Drawer>
</template>
