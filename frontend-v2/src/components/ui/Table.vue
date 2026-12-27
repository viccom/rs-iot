<script setup lang="ts">
// Table（AUV2-T3）：列定义 + 行数据 + 逐列插槽；空态说明；表头可排序；容器内横向滚动。
import { computed, ref } from 'vue'
import EmptyState from './EmptyState.vue'

export interface Column {
  key: string
  label: string
  numeric?: boolean
  sortable?: boolean
  width?: string
}

const props = withDefaults(
  defineProps<{
    columns: Column[]
    rows: Record<string, unknown>[]
    rowKey?: string
    emptyTitle?: string
    emptyMessage?: string
  }>(),
  { emptyTitle: '暂无数据', emptyMessage: '' },
)

const emit = defineEmits<{ sort: [payload: { key: string; dir: 'asc' | 'desc' }] }>()

const sortKey = ref('')
const sortDir = ref<'asc' | 'desc'>('asc')

function toggleSort(col: Column) {
  if (!col.sortable) return
  if (sortKey.value === col.key) sortDir.value = sortDir.value === 'asc' ? 'desc' : 'asc'
  else {
    sortKey.value = col.key
    sortDir.value = 'asc'
  }
  emit('sort', { key: sortKey.value, dir: sortDir.value })
}

const keyOf = (row: Record<string, unknown>, i: number): string | number => {
  if (!props.rowKey) return i
  const v = row[props.rowKey]
  return typeof v === 'string' || typeof v === 'number' ? v : i
}

const sortMark = (col: Column) =>
  sortKey.value === col.key ? (sortDir.value === 'asc' ? '↑' : '↓') : ''

const colSpan = computed(() => props.columns.length)
</script>

<template>
  <div class="table-wrap">
    <table>
      <thead>
        <tr>
          <th
            v-for="col in columns"
            :key="col.key"
            :class="{ num: col.numeric }"
            :style="col.width ? { width: col.width } : undefined"
            :aria-sort="col.sortable && sortKey === col.key ? (sortDir === 'asc' ? 'ascending' : 'descending') : undefined"
          >
            <button v-if="col.sortable" type="button" class="sort-btn" @click="toggleSort(col)">
              {{ col.label }}<span aria-hidden="true">{{ sortMark(col) }}</span>
            </button>
            <template v-else>{{ col.label }}</template>
          </th>
        </tr>
      </thead>
      <tbody>
        <tr v-for="(row, i) in rows" :key="keyOf(row, i)">
          <td v-for="col in columns" :key="col.key" :class="{ num: col.numeric }">
            <slot :name="`cell-${col.key}`" :row="row" :value="row[col.key]">
              {{ row[col.key] ?? '' }}
            </slot>
          </td>
        </tr>
        <tr v-if="rows.length === 0">
          <td :colspan="colSpan" class="table-empty">
            <EmptyState :title="emptyTitle" :message="emptyMessage" />
          </td>
        </tr>
      </tbody>
    </table>
  </div>
</template>
