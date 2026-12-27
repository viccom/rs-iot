<script setup lang="ts">
// 实例表格（AUV2-T6；FIX3）：实例（含显示名副行）/插件（Tag + 外部徽标）/目标/周期/状态/操作；表格内按钮 28px。
import Button from '../../ui/Button.vue'
import Badge from '../../ui/Badge.vue'
import Tag from '../../ui/Tag.vue'
import Table from '../../ui/Table.vue'
import type { InstRow } from '../../../lib/instancesModel'

defineProps<{ rows: InstRow[]; traceActive?: string[] }>()
const emit = defineEmits<{
  detail: [id: string]
  edit: [id: string]
  toggle: [row: InstRow]
  remove: [id: string]
}>()

const columns = [
  { key: 'inst_id', label: '实例' },
  { key: 'app_code', label: '插件' },
  { key: 'target', label: '目标' },
  { key: 'period', label: '周期', numeric: true },
  { key: 'state', label: '状态' },
  { key: 'actions', label: '操作' },
]
</script>

<template>
  <div class="card">
    <Table
      :columns="columns"
      :rows="rows.map((r) => ({ ...r }))"
      row-key="inst_id"
      empty-title="该类型下还没有实例"
      empty-message="切换角色/协议族或清空搜索；也可以新建实例"
    >
      <template #cell-inst_id="{ row }">
        <div class="cell-main">{{ row.inst_id }}</div>
        <div v-if="row.inst_name" class="cell-sub">{{ row.inst_name }}</div>
      </template>
      <template #cell-app_code="{ row }">
        <Tag>{{ row.app_code }}</Tag>
        <Badge v-if="row.host_kind === 'external'" tone="off">外部</Badge>
      </template>
      <template #cell-target="{ value }"><span class="mono">{{ value }}</span></template>
      <template #cell-state="{ row }">
        <Badge :tone="(row.tone as InstRow['tone'])">{{ row.stateLabel }}</Badge>
        <Badge v-if="(traceActive ?? []).includes(String(row.inst_id))" tone="warn" title="报文 trace 已激活（GET /inst/trace）">trace</Badge>
      </template>
      <template #cell-actions="{ row }">
        <div class="row-actions">
          <Button size="sm" icon="eye" @click="emit('detail', String(row.inst_id))">详情</Button>
          <Button size="sm" :icon="row.state === 'running' ? 'pause' : 'play'" @click="emit('toggle', row as unknown as InstRow)">
            {{ row.state === 'running' ? '停止' : '启动' }}
          </Button>
          <Button size="sm" icon="edit" @click="emit('edit', String(row.inst_id))">编辑</Button>
          <Button size="sm" variant="danger" icon="trash" @click="emit('remove', String(row.inst_id))">删除</Button>
        </div>
      </template>
    </Table>
  </div>
</template>
