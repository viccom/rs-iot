// frontend-v2/src/stores/syslogs.ts
// 系统日志 store（AUV2-T8）：快照拉取（level_exact/inst_id）+ SSE log 帧追加 + 上限 500 行。
import { computed, ref, shallowRef } from 'vue'
import { defineStore } from 'pinia'
import type { LogEntry } from '../api/instances'

export type LevelFilter = 'all' | 'info' | 'warn' | 'error'

/** 与后端日志 ring 容量对齐（默认 2000）；页面只渲染最近 500 条，导出/过滤使用完整快照。 */
const CAP = 2000

/** RV-29：带稳定序号的日志行（替代 index key，避免滑动窗口整表错位补丁）。 */
export type LogLine = LogEntry & { __seq: number }

export const useSyslogsStore = defineStore('syslogs', () => {
  const lines = shallowRef<LogLine[]>([])
  const level = ref<LevelFilter>('all')
  const instId = ref('')
  const q = ref('')
  let nextSeq = 1

  function push(entries: LogEntry[]) {
    if (entries.length === 0) return
    const stamped = entries.map((e) => ({ ...e, __seq: nextSeq++ }))
    lines.value = [...lines.value, ...stamped].slice(-CAP)
  }

  function clear() {
    lines.value = []
  }

  const filtered = computed(() => {
    const needle = q.value.trim().toLowerCase()
    return lines.value.filter((l) => {
      if (level.value !== 'all' && (l.level ?? '').toLowerCase() !== level.value) return false
      if (needle && !`${l.level} ${l.target} ${l.message}`.toLowerCase().includes(needle)) return false
      return true
    })
  })

  return { lines, level, instId, q, push, clear, filtered }
})
