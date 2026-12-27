// frontend-v2/src/lib/icons.test.ts
// T2 红→绿起点：原型 sprite 的 50 个图标全部注册；Icon 组件未知图标名必须告警且不渲染空 svg。
import { describe, expect, it, vi } from 'vitest'
import { ICON_NAMES, SPRITE } from './icons'
import Icon from '../components/ui/Icon.vue'
import { mountWithPinia } from '../test/mount'

// 与 docs/designs/2026-12-24-admin-ui-redesign-prototype.html 内联 sprite 逐一对应（50 个）。
const PROTOTYPE_ICONS = [
  'alert', 'archive', 'arrow-right', 'bell', 'book', 'box', 'check', 'check-check', 'clock',
  'cloud', 'cloud-download', 'code', 'contrast', 'copy', 'cpu', 'dashboard', 'database',
  'download', 'edit', 'eye', 'file-text', 'globe', 'hard-drive', 'key', 'layers', 'line-chart',
  'moon', 'package', 'palette', 'pause', 'play', 'plug', 'plus', 'puzzle', 'radio', 'refresh',
  'search', 'send', 'server', 'settings', 'sliders', 'store', 'sun', 'trash', 'trend-up', 'type',
  'unlink', 'upload', 'workflow', 'x', 'zap',
]

describe('图标注册表', () => {
  it('与原型 sprite 图标集完全一致（不多不少）', () => {
    expect([...ICON_NAMES].sort()).toEqual([...PROTOTYPE_ICONS].sort())
  })

  it('SPRITE 为每个注册图标提供 symbol（无空壳）', () => {
    for (const name of ICON_NAMES) {
      expect(SPRITE, `sprite 缺少 i-${name}`).toContain(`id="i-${name}"`)
    }
  })

  it('sprite 不带外部请求（除 SVG 命名空间外无 http(s) 引用、无 <image>）', () => {
    const withoutNs = SPRITE.replace(/http:\/\/www\.w3\.org\/2000\/svg/g, '')
    expect(withoutNs).not.toMatch(/https?:\/\//i)
    expect(SPRITE).not.toMatch(/<image\b/i)
  })
})

describe('Icon.vue', () => {
  it('渲染 use 引用与装饰性 aria-hidden', () => {
    const w = mountWithPinia(Icon, { props: { name: 'bell' } })
    const svg = w.find('svg.ico')
    expect(svg.exists()).toBe(true)
    expect(svg.attributes('aria-hidden')).toBe('true')
    expect(w.find('use').attributes('href')).toBe('#i-bell')
    expect(svg.classes()).not.toContain('sm')
  })

  it('size=sm 使用 14px 基类；传 label 时变为可访问图标', () => {
    const w = mountWithPinia(Icon, { props: { name: 'search', size: 'sm', label: '搜索' } })
    expect(w.find('svg.ico').classes()).toContain('sm')
    expect(w.find('svg.ico').attributes('role')).toBe('img')
    expect(w.find('svg.ico').attributes('aria-hidden')).toBeUndefined()
    expect(w.find('title').text()).toBe('搜索')
  })

  it('未知图标名：console.warn 且不渲染空 svg（测试即失败信号）', () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    const w = mountWithPinia(Icon, { props: { name: 'not-exist' } })
    expect(w.find('svg').exists()).toBe(false)
    expect(warn).toHaveBeenCalledWith(expect.stringContaining('not-exist'))
    warn.mockRestore()
  })
})
