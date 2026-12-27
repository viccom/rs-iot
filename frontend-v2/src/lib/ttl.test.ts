// frontend-v2/src/lib/ttl.test.ts
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createTtlLoader } from './ttl'

describe('createTtlLoader（RV-31 store 短 TTL 缓存）', () => {
  beforeEach(() => vi.useFakeTimers())
  afterEach(() => vi.useRealTimers())

  it('成功后在 TTL 内命中缓存不重跑；force 强制重拉；失败不缓存', async () => {
    let calls = 0
    let ok = true
    const loader = createTtlLoader(1000, async () => {
      calls++
      return ok
    })
    await loader.load()
    await loader.load()
    expect(calls).toBe(1)
    await loader.load(true)
    expect(calls).toBe(2)
    ok = false
    loader.invalidate()
    await loader.load()
    await loader.load()
    expect(calls).toBe(4)
    ok = true
    await loader.load()
    expect(calls).toBe(5)
    vi.advanceTimersByTime(1001)
    await loader.load()
    expect(calls).toBe(6)
  })

  it('并发 load 去重：同时发起两次只跑一次', async () => {
    let calls = 0
    let release: () => void = () => {}
    const loader = createTtlLoader(1000, () => {
      calls++
      return new Promise<boolean>((res) => {
        release = () => res(true)
      })
    })
    const p1 = loader.load()
    const p2 = loader.load()
    expect(calls).toBe(1)
    release()
    await Promise.all([p1, p2])
    expect(calls).toBe(1)
  })
})
