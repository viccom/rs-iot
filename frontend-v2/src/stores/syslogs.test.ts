// frontend-v2/src/stores/syslogs.test.ts
import { beforeEach, describe, expect, it } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { useSyslogsStore } from './syslogs'

describe('syslogs store（CLOSE-1 日志窗口）', () => {
  beforeEach(() => setActivePinia(createPinia()))

  it('保留最近 2000 条并给稳定 __seq；超出容量丢最旧', () => {
    const s = useSyslogsStore()
    s.push(Array.from({ length: 2500 }, (_, i) => ({ message: `m${i}` })))
    expect(s.lines).toHaveLength(2000)
    expect(s.lines[0].message).toBe('m500')
    expect(s.lines[0].__seq).toBe(501)
    expect(s.lines.at(-1)?.message).toBe('m2499')
  })

  it('级别/关键字过滤基于完整快照，不截断数据', () => {
    const s = useSyslogsStore()
    s.push(Array.from({ length: 600 }, (_, i) => ({ level: i % 2 ? 'WARN' : 'INFO', message: `line-${i}` })))
    s.level = 'warn'
    expect(s.filtered).toHaveLength(300)
    s.q = 'line-599'
    expect(s.filtered.map((l) => l.message)).toEqual(['line-599'])
  })
})
