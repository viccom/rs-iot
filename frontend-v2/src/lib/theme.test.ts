// frontend-v2/src/lib/theme.test.ts
// T4 红→绿起点：v2 独立主题键、默认浅色、持久化与 .app data-theme 驱动。
import { beforeEach, describe, expect, it } from 'vitest'
import {
  THEME_KEY,
  applyTheme,
  readStoredTheme,
  resolveInitialTheme,
  useTheme,
} from './theme'

describe('v2 主题', () => {
  beforeEach(() => {
    localStorage.clear()
    document.documentElement.removeAttribute('data-theme')
  })

  it('使用独立主题键 rsiot_admin_v2_theme（不与 v1 webhmi_theme 耦合）', () => {
    expect(THEME_KEY).toBe('rsiot_admin_v2_theme')
  })

  it('默认浅色；显式 dark 才深色；v1 键不影响', () => {
    expect(resolveInitialTheme(null)).toBe('light')
    expect(readStoredTheme()).toBe('light')
    localStorage.setItem('webhmi_theme', 'dark')
    expect(readStoredTheme()).toBe('light')
    localStorage.setItem(THEME_KEY, 'dark')
    expect(readStoredTheme()).toBe('dark')
  })

  it('applyTheme 驱动 documentElement data-theme；useTheme 切换并持久化', () => {
    applyTheme('dark')
    expect(document.documentElement.dataset.theme).toBe('dark')
    applyTheme('light')
    expect(document.documentElement.dataset.theme).toBe('light')

    const t = useTheme()
    t.toggle()
    expect(t.theme.value).toBe('dark')
    expect(localStorage.getItem(THEME_KEY)).toBe('dark')
    t.set('light')
    expect(localStorage.getItem(THEME_KEY)).toBe('light')
  })
})
