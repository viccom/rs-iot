// frontend-v2/src/lib/tokens.test.ts
// T2 红→绿起点：令牌键齐全、深色全覆盖、组件样式无裸色值（设计标准 §4/D7）。
import { readFileSync } from 'node:fs'
import { describe, expect, it } from 'vitest'

const read = (rel: string) => readFileSync(new URL(rel, import.meta.url), 'utf8')

const tokensCss = read('../styles/tokens.css')
const baseCss = read('../styles/base.css')

function block(selector: string): string {
  const re = new RegExp(selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + '\\s*\\{([^}]*)\\}')
  const m = tokensCss.match(re)
  expect(m, `缺少令牌块 ${selector}`).toBeTruthy()
  return m![1]
}

function keys(css: string): string[] {
  return [...css.matchAll(/(--iot-[a-z0-9-]+)\s*:/g)].map((m) => m[1])
}

const LIGHT_KEYS = [
  '--iot-bg',
  '--iot-surface',
  '--iot-surface-2',
  '--iot-surface-3',
  '--iot-border',
  '--iot-border-strong',
  '--iot-text',
  '--iot-text-2',
  '--iot-muted',
  '--iot-primary',
  '--iot-primary-hover',
  '--iot-on-primary',
  '--iot-primary-soft',
  '--iot-success',
  '--iot-success-soft',
  '--iot-warning',
  '--iot-warning-soft',
  '--iot-danger',
  '--iot-danger-soft',
  '--iot-info',
  '--iot-info-soft',
  '--iot-shadow-sm',
  '--iot-shadow-md',
  '--iot-radius',
  '--iot-radius-sm',
  '--iot-sidebar-w',
  '--iot-topbar-h',
  '--iot-sans',
  '--iot-mono',
  '--iot-chart-1',
  '--iot-chart-2',
  '--iot-chart-3',
  '--iot-chart-4',
  '--iot-chart-5',
]

describe('tokens.css（Console 浅色/深色）', () => {
  it('浅色块包含设计标准 §4 全部令牌', () => {
    const present = new Set(keys(block('.app')))
    expect([...present].sort()).toEqual(expect.arrayContaining(LIGHT_KEYS.slice().sort()))
  })

  it('深色块覆盖全部颜色/阴影/图表令牌（不允许半套深色）', () => {
    const dark = new Set(keys(block('.app[data-theme="dark"]')))
    const colorish = LIGHT_KEYS.filter(
      (k) => !['--iot-radius', '--iot-radius-sm', '--iot-sidebar-w', '--iot-topbar-h', '--iot-sans', '--iot-mono'].includes(k),
    )
    expect([...dark].sort()).toEqual(expect.arrayContaining(colorish.sort()))
  })

  it('关键取值与设计标准一致（主色/圆角/壳层尺寸/基准字号）', () => {
    const light = block('.app')
    expect(light).toMatch(/--iot-primary\s*:\s*#1f4e8c/i)
    expect(light).toMatch(/--iot-radius\s*:\s*8px/)
    expect(light).toMatch(/--iot-radius-sm\s*:\s*6px/)
    expect(light).toMatch(/--iot-sidebar-w\s*:\s*232px/)
    expect(light).toMatch(/--iot-topbar-h\s*:\s*48px/)

    const dark = block('.app[data-theme="dark"]')
    expect(dark).toMatch(/--iot-primary\s*:\s*#6ea8f0/i)
    expect(dark).toMatch(/--iot-bg\s*:\s*#0e1116/i)
  })

  it('tokens.css 只在令牌块内定义 --iot-*（组件不得就地写死）', () => {
    const outside = tokensCss
      .replace(block('.app'), '')
      .replace(block('.app[data-theme="dark"]'), '')
    expect(outside).not.toMatch(/--iot-[a-z0-9-]+\s*:/)
  })
})

describe('base.css', () => {
  it('无裸色值（只消费 var(--iot-*)）', () => {
    expect(baseCss).not.toMatch(/#[0-9a-f]{3,8}\b/i)
    expect(baseCss).not.toMatch(/\b(?:rgb|rgba|hsl|hsla)\(/)
  })

  it('包含盒模型 reset、焦点环、图标基类与减动效', () => {
    expect(baseCss).toMatch(/box-sizing:\s*border-box/)
    expect(baseCss).toMatch(/:focus-visible/)
    expect(baseCss).toMatch(/\.ico\s*\{[^}]*stroke:\s*currentColor/)
    expect(baseCss).toMatch(/prefers-reduced-motion/)
  })
})

describe('components.css', () => {
  const componentsCss = read('../styles/components.css')

  it('无裸色值/图片资源（只消费 var(--iot-*) 与 currentColor）', () => {
    expect(componentsCss).not.toMatch(/#[0-9a-f]{3,8}\b/i)
    expect(componentsCss).not.toMatch(/\b(?:rgb|rgba|hsl|hsla)\(/)
    expect(componentsCss).not.toMatch(/url\(/)
  })

  it('覆盖原型基础组件类（按钮/徽标/卡片/KPI/表格/抽屉/弹窗/Toast/分段）', () => {
    for (const cls of [
      '.btn',
      '.btn.primary',
      '.badge',
      '.tag',
      '.card',
      '.kpi',
      '.table-wrap',
      '.drawer',
      '.modal',
      '.toast',
      '.seg',
      '.tabs',
      '.muted-box',
    ]) {
      expect(componentsCss, `缺少 ${cls}`).toContain(`${cls} {`)
    }
  })
})
