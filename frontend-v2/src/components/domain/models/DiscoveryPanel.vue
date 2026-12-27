<script setup lang="ts">
// 发现队列面板（AUV2-A）：未建模标签列表（GET /discoveries）、按设备过滤/勾选、采纳并建模（POST /discovery/adopt）、
// 清空队列（POST /discovery/clear）。平台托管模型不可并入（后端 409 platform_managed）。
import { computed, onMounted, ref, watch } from 'vue'
import Button from '../../ui/Button.vue'
import Badge from '../../ui/Badge.vue'
import Icon from '../../ui/Icon.vue'
import Modal from '../../ui/Modal.vue'
import Skeleton from '../../ui/Skeleton.vue'
import { adoptDiscoveries, clearDiscoveries, fetchDiscoveries, type Discovery } from '../../../api/discovery'
import { createModel, deleteModel } from '../../../api/models'
import {
  NEW_MODEL_OPTION,
  adoptRowDefaults,
  buildAdoptTags,
  discoveryDevices,
  discoveryKey,
  filterDiscoveries,
  validNewModelId,
  type AdoptRow,
} from '../../../lib/discoveryModel'
import { fmtTime, fmtValue } from '../../../lib/format'

const props = defineProps<{ localModels: { model_id: string; name: string }[] }>()
const emit = defineEmits<{ changed: []; count: [n: number]; notify: [message: string, tone?: 'info' | 'bad'] }>()

const list = ref<Discovery[]>([])
const loading = ref(false)
const error = ref('')
const dev = ref('')
const selected = ref<Record<string, boolean>>({})
const clearAsk = ref(false)
const clearing = ref(false)

async function load() {
  loading.value = true
  error.value = ''
  try {
    const r = await fetchDiscoveries()
    list.value = Array.isArray(r) ? r : []
    emit('count', list.value.length)
  } catch (e) {
    // 刷新失败保留上次成功队列；仅首次无数据时仍为空。
    error.value = e instanceof Error ? e.message : '发现队列加载失败'
  } finally {
    loading.value = false
  }
}
onMounted(() => void load())

const devices = computed(() => discoveryDevices(list.value))
const rows = computed(() => filterDiscoveries(list.value, { dev: dev.value }))
/** 大列表分页渲染：先渲染前 200 行，「显示更多」逐页展开；筛选切换重置。 */
const PAGE_SIZE = 200
const renderLimit = ref(PAGE_SIZE)
const visibleRows = computed(() => rows.value.slice(0, renderLimit.value))
watch(dev, () => {
  renderLimit.value = PAGE_SIZE
})
const selectedKeys = computed(() => rows.value.map(discoveryKey).filter((k) => selected.value[k]))
const allChecked = computed(() => rows.value.length > 0 && selectedKeys.value.length === rows.value.length)

function toggleAll(e: Event) {
  const on = (e.target as HTMLInputElement).checked
  const next = { ...selected.value }
  for (const d of rows.value) next[discoveryKey(d)] = on
  selected.value = next
}
function toggleRow(key: string, on: boolean) {
  selected.value = { ...selected.value, [key]: on }
}

function onClear() {
  if (!list.value.length) {
    emit('notify', '发现队列已为空')
    return
  }
  clearAsk.value = true
}
async function doClear() {
  clearing.value = true
  try {
    const scope = dev.value || undefined
    const n = rows.value.length
    const r = await clearDiscoveries(scope)
    clearAsk.value = false
    selected.value = {}
    await load()
    emit('notify', `已清空 ${r?.cleared ?? n} 条发现项（POST /api/v1/discovery/clear）`)
  } catch (e) {
    clearAsk.value = false
    emit('notify', e instanceof Error ? e.message : '清空失败', 'bad')
  } finally {
    clearing.value = false
  }
}

// ── 采纳并建模 ──
const adoptOpen = ref(false)
const adoptRows = ref<AdoptRow[]>([])
const adoptModel = ref('')
const adoptNewId = ref('')
const adoptError = ref('')
const adoptBusy = ref(false)
const DATA_TYPES = ['f32', 'f64', 'u16', 'i16', 'u32', 'i32', 'bool', 'string']

function openAdopt(keys: string[]) {
  const items = list.value.filter((d) => keys.includes(discoveryKey(d)))
  if (!items.length) {
    emit('notify', '先勾选至少一条未建模标签', 'bad')
    return
  }
  adoptRows.value = items.map(adoptRowDefaults)
  adoptModel.value = props.localModels[0]?.model_id ?? NEW_MODEL_OPTION
  adoptNewId.value = ''
  adoptError.value = ''
  adoptOpen.value = true
}
function onAdoptNewInput() {
  if (adoptNewId.value.trim()) adoptModel.value = NEW_MODEL_OPTION
}
function removeAdoptRow(i: number) {
  adoptRows.value = adoptRows.value.filter((_, idx) => idx !== i)
}

async function submitAdopt() {
  const isNew = adoptModel.value === NEW_MODEL_OPTION
  const newId = isNew ? adoptNewId.value.trim() : ''
  if (!isNew && !adoptModel.value) {
    adoptError.value = '请选择已有本地模型，或选择「＋ 新建本地模型…」'
    return
  }
  if (isNew) {
    const err = validNewModelId(newId)
    if (err) {
      adoptError.value = err
      return
    }
    if (props.localModels.some((m) => m.model_id === newId)) {
      adoptError.value = `模型 ID 已存在：${newId}（409 local_collision / 直接选择该模型即可）`
      return
    }
  }
  const { tags, error: tagErr } = buildAdoptTags(adoptRows.value)
  if (tagErr) {
    adoptError.value = tagErr
    return
  }
  adoptBusy.value = true
  adoptError.value = ''
  let createdNew = false
  try {
    let modelId = isNew ? newId : adoptModel.value
    if (isNew) {
      // adopt 要求模型已存在（模型缺 404）：先以最小本地骨架 devmodel/set（create-only），再并入标签
      await createModel({
        model_id: newId,
        name: newId,
        vendor: null,
        model_no: null,
        category: 'other',
        desc: null,
        params: [],
        tags: [],
      })
      createdNew = true
      modelId = newId
    }
    const r = await adoptDiscoveries(modelId, tags)
    adoptOpen.value = false
    selected.value = {}
    await load()
    emit('changed')
    emit('notify', `已采纳并入 ${modelId}（POST /api/v1/discovery/adopt · merged=${r?.merged ?? tags.length} · swept=${r?.swept ?? 0}）`)
  } catch (e) {
    let msg = e instanceof Error ? e.message : '采纳失败'
    if (createdNew) {
      // RV-12：adopt 失败时回滚刚建的骨架模型，避免留下空模型孤儿；回滚本身失败仅附加提示
      try {
        await deleteModel(newId)
        msg += '（已回滚新建的空模型）'
        emit('changed')
      } catch {
        msg += `（新建的空模型 ${newId} 回滚失败，请手动删除）`
      }
      emit('count', list.value.length)
    }
    adoptError.value = msg
  } finally {
    adoptBusy.value = false
  }
}
</script>

<template>
  <div class="source-bar">
    <div class="grow">
      <div class="src-title">
        <Icon name="search" size="sm" />未建模标签 · 发现队列
        <Badge tone="warn">不自动入册</Badge>
      </div>
      <div class="url mono cell-sub">GET /api/v1/discoveries?dev_id= · POST /api/v1/discovery/adopt · POST /api/v1/discovery/clear</div>
    </div>
    <div><div class="cell-sub">涉及设备</div><div>{{ devices.length }}</div></div>
    <div><div class="cell-sub">未建模标签</div><div>{{ list.length }}</div></div>
    <Button icon="refresh" :disabled="loading" @click="load()">刷新</Button>
    <Button icon="trash" :disabled="clearing || list.length === 0" @click="onClear()">清空队列</Button>
  </div>

  <div v-if="error" class="note warn" role="alert">{{ error }}<Button size="sm" @click="load()">重试</Button></div>
  <div v-if="loading && list.length === 0" class="card card-b"><Skeleton :rows="4" /></div>
  <template v-else-if="list.length > 0 || !error">
    <div class="toolbar">
      <span class="cell-sub">设备</span>
      <select v-model="dev" class="mini-select" aria-label="按设备过滤">
        <option value="">全部设备</option>
        <option v-for="d in devices" :key="d" :value="d">{{ d }}</option>
      </select>
      <span class="spacer" />
      <span class="cell-sub">已选 {{ selectedKeys.length }} 条</span>
      <Button variant="primary" icon="plus" :disabled="selectedKeys.length === 0" @click="openAdopt(selectedKeys)">采纳并建模</Button>
    </div>
    <div class="card">
      <div class="table-wrap">
        <table>
          <thead>
            <tr>
              <th class="rt-checkcell"><input type="checkbox" :checked="allChecked" aria-label="全选未建模标签" @change="toggleAll" /></th>
              <th>设备</th><th>标签</th><th class="num">样本值</th><th class="num">次数</th><th>首次 / 最近</th>
              <th style="text-align: right">操作</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="d in visibleRows" :key="discoveryKey(d)">
              <td class="rt-checkcell">
                <input
                  type="checkbox"
                  class="rt-check"
                  :checked="!!selected[discoveryKey(d)]"
                  :aria-label="`选择 ${discoveryKey(d)}`"
                  @change="toggleRow(discoveryKey(d), ($event.target as HTMLInputElement).checked)"
                />
              </td>
              <td class="mono">{{ d.devid }}</td>
              <td class="mono cell-main">{{ d.tag }}</td>
              <td class="num mono cell-sub">{{ fmtValue(d.sample_value) }}</td>
              <td class="num">{{ d.count }}</td>
              <td class="cell-sub">{{ fmtTime(d.first_ts) }} · {{ fmtTime(d.last_ts) }}</td>
              <td>
                <div class="row-actions">
                  <Button size="sm" icon="plus" @click="openAdopt([discoveryKey(d)])">采纳</Button>
                </div>
              </td>
            </tr>
            <tr v-if="rows.length === 0">
              <td colspan="7"><div class="muted-box">发现队列为空：收上来的标签都已在模型中</div></td>
            </tr>
          </tbody>
        </table>
      </div>
      <div v-if="rows.length > visibleRows.length" class="card-b" style="display: flex; align-items: center; gap: 10px">
        <span class="cell-sub">当前渲染前 {{ visibleRows.length }} / 共 {{ rows.length }} 条；可用设备筛选缩小范围或继续展开</span>
        <Button size="sm" @click="renderLimit += PAGE_SIZE">显示更多（剩余 {{ rows.length - visibleRows.length }} 条）</Button>
      </div>
    </div>
    <p class="note" style="margin-top: 12px">
      未建模标签（luaTransform 旁路数据 / 校验闸拒收点）进入发现队列（count 降序），<b>不自动写入模型</b>。
      勾选后「采纳并建模」调用 <span class="mono">POST /api/v1/discovery/adopt</span>（同名标签跳过、引用预检；平台托管模型 409
      <span class="mono">platform_managed</span>；模型缺 404；返回 <span class="mono">{merged, swept}</span>）；
      按设备或整队清空走 <span class="mono">POST /api/v1/discovery/clear</span>。
    </p>
  </template>

  <Modal
    :open="adoptOpen"
    title="采纳未建模标签"
    icon="search"
    wide
    confirm-text="确认采纳（adopt）"
    :busy="adoptBusy"
    @cancel="adoptOpen = false"
    @confirm="submitAdopt"
  >
    <p class="cell-sub" style="font-size: 13px">
      POST /api/v1/discovery/adopt · body <span class="mono">{model_id, tags:[{name,data_type,addr?,unit?,desc?}]}</span>；同名标签跳过，返回
      <span class="mono">{merged, swept}</span>。目标须为本地模型（平台托管 409 <span class="mono">platform_managed</span>；模型缺 404；结构错 400）。
    </p>
    <div class="field">
      <label for="disc-adopt-model">目标模型</label>
      <select id="disc-adopt-model" v-model="adoptModel" class="input">
        <option v-for="m in props.localModels" :key="m.model_id" :value="m.model_id">{{ m.name }}（{{ m.model_id }}）</option>
        <option :value="NEW_MODEL_OPTION">＋ 新建本地模型…</option>
      </select>
      <div class="help">仅本地模型可选；平台托管只读模型不可并入（先复刻或解除托管）</div>
    </div>
    <div v-if="adoptModel === NEW_MODEL_OPTION" class="field">
      <label for="disc-adopt-newid">新建本地模型 ID</label>
      <input id="disc-adopt-newid" v-model="adoptNewId" class="input mono" placeholder="如 demo_env_ext" @input="onAdoptNewInput" />
      <div class="help">小写字母 / 数字 / 下划线 / 连字符，3–64 位；先 devmodel/set 建骨架再并入所选标签</div>
    </div>
    <div class="sec-title">将采纳的标签 <span class="cell-sub">已选 {{ adoptRows.length }} 条 · 逐条确认类型 / 单位 / 参数化地址 / 描述</span></div>
    <div v-if="adoptRows.length === 0" class="muted-box">未选择标签</div>
    <div v-for="(r, i) in adoptRows" :key="i" class="disc-adopt-row">
      <input v-model="r.name" class="input mono" placeholder="标签名" :aria-label="`标签名 ${i + 1}`" />
      <select v-model="r.data_type" class="mini-select" :aria-label="`类型 ${i + 1}`">
        <option v-for="t in DATA_TYPES" :key="t" :value="t">{{ t }}</option>
      </select>
      <input v-model="r.unit" class="input mono" placeholder="单位" :aria-label="`单位 ${i + 1}`" />
      <input v-model="r.addr" class="input mono" placeholder="参数化地址（可选）" :aria-label="`地址 ${i + 1}`" />
      <input :value="r.devid" class="input mono" readonly :aria-label="`来源设备 ${i + 1}`" title="来源设备" />
      <input v-model="r.desc" class="input" placeholder="描述（可选）" :aria-label="`描述 ${i + 1}`" />
      <Button size="sm" variant="danger" icon="trash" :aria-label="`移除标签 ${i + 1}`" @click="removeAdoptRow(i)" />
    </div>
    <p v-if="adoptError" class="note warn" role="alert">{{ adoptError }}</p>
  </Modal>

  <Modal
    :open="clearAsk"
    :title="dev ? `清空发现队列 · ${dev}` : '清空发现队列'"
    icon="trash"
    danger
    confirm-text="清空队列"
    :busy="clearing"
    @cancel="clearAsk = false"
    @confirm="doClear"
  >
    <p class="cell-sub" style="font-size: 13px">
      将清空 {{ dev ? `${dev} 的` : '全部' }} <b>{{ rows.length }}</b> 条未建模标签（POST /api/v1/discovery/clear{{ dev ? ` {dev_id:"${dev}"}` : '' }}）。
      已建模的模型与设备不受影响；未建模样本需再次上报才会重新出现。
    </p>
  </Modal>
</template>
