// frontend-v2/src/lib/storage.test.ts
import { describe, expect, it, vi } from 'vitest'
import { safeGet, safeRemove, safeSet } from './storage'

describe('safe storage（RV-08 localStorage 异常保护）', () => {
  it('正常读写；set 抛出 QuotaExceeded 不抛异常；get 抛错返回 null', () => {
    localStorage.clear()
    expect(safeSet('k', 'v')).toBe(true)
    expect(safeGet('k')).toBe('v')
    safeRemove('k')
    expect(safeGet('k')).toBeNull()
    const spy = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
      throw new Error('QuotaExceededError')
    })
    expect(() => safeSet('k2', 'v')).not.toThrow()
    expect(safeSet('k2', 'v')).toBe(false)
    spy.mockRestore()
    const getSpy = vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => {
      throw new Error('denied')
    })
    expect(safeGet('k2')).toBeNull()
    getSpy.mockRestore()
  })
})
