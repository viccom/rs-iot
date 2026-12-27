<script setup lang="ts">
// 模型详情抽屉（FIX4）：只读查看模型（基本信息/实例化参数/标签模板/同步信息），按来源给 编辑/申请发布 或 复刻/解除托管。
import { computed } from 'vue'
import Drawer from '../../ui/Drawer.vue'
import Button from '../../ui/Button.vue'
import Tag from '../../ui/Tag.vue'
import type { DeviceModel } from '../../../lib/devmeta'
import type { ModelRow } from '../../../lib/modelsModel'

const props = defineProps<{ open: boolean; model: DeviceModel | null; row: ModelRow | null }>()
const emit = defineEmits<{ close: []; edit: [id: string]; clone: [id: string]; detach: [id: string]; publish: [id: string] }>()

const managed = computed(() => props.row?.managed ?? false)
const params = computed(() => props.model?.params ?? [])
const tags = computed(() => props.model?.tags ?? [])
</script>

<template>
  <Drawer
    :open="open"
    :title="model ? `${model.name || model.model_id}` : '模型详情'"
    :sub="model?.model_id ?? ''"
    icon="layers"
    width="model"
    @close="emit('close')"
  >
    <template v-if="model && row">
      <div class="stat-list">
        <div><div class="k">模型 ID</div><div class="v mono">{{ model.model_id }}</div></div>
        <div><div class="k">来源</div><div class="v"><Tag :variant="managed ? 'managed' : 'default'">{{ row.source }}</Tag></div></div>
        <div><div class="k">品类</div><div class="v">{{ model.category || '—' }}</div></div>
        <div><div class="k">厂商</div><div class="v">{{ model.vendor || '—' }}</div></div>
        <div><div class="k">协议</div><div class="v">{{ model.protocol || '—' }}</div></div>
        <div><div class="k">点数</div><div class="v">{{ row.points }}</div></div>
        <div><div class="k">引用设备</div><div class="v">{{ row.refs }}</div></div>
        <div><div class="k">版本 / 修订</div><div class="v mono">{{ row.revision ?? '—' }}</div></div>
      </div>
      <div class="sec-title">实例化参数</div>
      <p v-if="params.length === 0" class="cell-sub">该模型无实例化参数</p>
      <div v-else class="stat-list">
        <div v-for="p in params" :key="p">
          <div class="k mono">{{ p }}</div>
          <div class="v">{{ model.param_specs?.[p]?.desc || '—' }} <span class="cell-sub">默认 {{ model.param_specs?.[p]?.default ?? '—' }}</span></div>
        </div>
      </div>
      <div class="sec-title">标签模板 <span class="cell-sub">共 {{ tags.length }} 个</span></div>
      <div class="table-wrap">
        <table class="mf-tags">
          <thead><tr><th>tag</th><th>类型</th><th>地址</th><th>rw</th><th>归档</th><th>单位</th><th>描述</th></tr></thead>
          <tbody>
            <tr v-for="t in tags" :key="t.name">
              <td class="mono">{{ t.name }}</td>
              <td class="mono cell-sub">{{ t.data_type }}</td>
              <td class="mono cell-sub">{{ t.addr || '—' }}</td>
              <td class="mono cell-sub">{{ t.rw }}</td>
              <td class="mono cell-sub">{{ t.props?.history ? '是' : '否' }}</td>
              <td class="cell-sub">{{ t.unit || '—' }}</td>
              <td class="cell-sub">{{ t.desc || '—' }}</td>
            </tr>
            <tr v-if="tags.length === 0"><td colspan="7"><div class="muted-box">暂无标签模板</div></td></tr>
          </tbody>
        </table>
      </div>
      <p v-if="model.desc" class="note">{{ model.desc }}</p>
      <p class="note" style="margin-top: 12px">
        平台托管模型只读，可「复刻为本地（保留原包）」或「解除托管（原地）」；本地模型可直接编辑或申请发布。
      </p>
    </template>
    <template #footer>
      <Button @click="emit('close')">关闭</Button>
      <template v-if="model && row">
        <template v-if="managed">
          <Button variant="danger" icon="unlink" @click="emit('detach', model.model_id)">解除托管</Button>
          <Button variant="primary" icon="copy" @click="emit('clone', model.model_id)">复刻为本地</Button>
        </template>
        <template v-else>
          <Button icon="edit" @click="emit('edit', model.model_id)">编辑</Button>
          <Button variant="primary" icon="upload" @click="emit('publish', model.model_id)">申请发布</Button>
        </template>
      </template>
    </template>
  </Drawer>
</template>
