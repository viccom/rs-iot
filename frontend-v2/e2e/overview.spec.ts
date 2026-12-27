// frontend-v2/e2e/overview.spec.ts
// T5：总览（KPI/链路/告警/实例/刷新/空态/错误态）——全部走路由 mock，不依赖真实后端。
import { expect, test, type Page } from '@playwright/test'

const roster = [
  { inst_id: 'mb_gateway', app_code: 'modbusClient', app_type: 'south', state: 'running', app_config: { period: 2 }, devices: [{ devid: 'd1' }, { devid: 'd2' }] },
  { inst_id: 'ua_meters', app_code: 'opcuaClient', app_type: 'south', state: 'running', app_config: { period: 2 }, devices: [{ devid: 'u1' }] },
  { inst_id: 'cx_power', app_code: 'luaTransform', app_type: 'south', state: 'running', app_config: { period: 1 }, devices: [] },
  { inst_id: 'mb_backup', app_code: 'modbusClient', app_type: 'south', state: 'stopped', app_config: { period: 2 }, devices: [] },
]

const alarms = [
  { key: 'dev_gm1.cx_flow_when_closed', level: 'error', source: 'cx_gas', message: '阀门关闭但流量 26.707 m³/h', ts: '2026-12-26T03:00:02Z', count: 4 },
  { key: 'dev_em2.cx_power_mismatch', level: 'warn', source: 'cx_power', message: '功率不一致', ts: '2026-12-26T03:00:01Z', count: 1 },
  { key: 'dev_wm1.cx_low_pressure', level: 'info', source: 'cx_water', message: '管网压力偏低', ts: '2026-12-26T03:00:00Z', count: 1 },
]

async function mockAll(page: Page, over: Record<string, unknown> = {}) {
  const bodies: Record<string, unknown> = {
    '**/api/v1/sysstatus': { status: 'ok', dbsize: 42, history: { enabled: true, engine: 'ok', series: 154 } },
    '**/api/v1/inst/roster': roster,
    '**/api/v1/alarms*': alarms,
    '**/api/v1/rtdata/summary*': {
      staleness_secs: 30,
      devices: [
        { devid: 'd1', points: 27, online: true, values: {} },
        { devid: 'd2', points: 21, online: true, values: {} },
        { devid: 'u1', points: 20, online: false, values: {} },
      ],
    },
    '**/api/v1/lua/packages': { packages: [{ install_name: 'cx-power', referenced_by: ['cx_power'] }] },
    ...over,
  }
  for (const [pattern, body] of Object.entries(bodies)) {
    await page.route(pattern, (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(body) }),
    )
  }
}

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('webhmi_token', 'e2e')
    localStorage.setItem('webhmi_user', 'admin')
  })
})

test('@T5 总览：KPI/链路/告警/实例表按真实数据渲染', async ({ page }) => {
  await mockAll(page)
  await page.goto('/overview')

  // KPI
  const kpis = page.locator('.kpi')
  await expect(kpis).toHaveCount(4)
  await expect(kpis.nth(0)).toContainText('采集实例')
  await expect(kpis.nth(0).locator('.value')).toHaveText('3/ 4 运行')
  await expect(kpis.nth(1).locator('.value')).toHaveText('68')
  await expect(kpis.nth(2)).toContainText('活跃告警')
  await expect(kpis.nth(2).locator('.value')).toHaveText('3')
  await expect(kpis.nth(2)).toHaveClass(/alert/)
  await expect(kpis.nth(3)).toContainText('采样吞吐')

  // 数据链路：四节点
  const nodes = page.locator('.chain .node')
  await expect(nodes).toHaveCount(4)
  await expect(nodes.nth(0)).toContainText('现场设备')
  await expect(nodes.nth(1)).toContainText('采集实例')
  await expect(nodes.nth(1)).toContainText('3 个运行中')
  await expect(nodes.nth(1)).toContainText('有停止')
  await expect(nodes.nth(2)).toContainText('68 点')
  await expect(nodes.nth(3)).toContainText('154 series')
  // 数据链路样式（原型 .chain）：横向 flex + 四节点等宽等高（此前缺 CSS 退化为纵向堆叠）
  await expect(page.locator('.chain')).toHaveCSS('display', 'flex')
  const boxes = await nodes.evaluateAll((els) => els.map((el) => {
    const r = el.getBoundingClientRect()
    return `${Math.round(r.width)}x${Math.round(r.height)}`
  }))
  expect(new Set(boxes).size).toBe(1)

  // 活跃告警：只展示最近 2 条（总览左右卡片等高，减少数据链路留白）
  const rows = page.locator('.alarm-row')
  await expect(rows).toHaveCount(2)
  await expect(rows.nth(0).locator('.badge')).toHaveText('P1')
  await expect(rows.nth(0)).toContainText('dev_gm1.cx_flow_when_closed')
  const alarmCard = page.locator('.card').filter({ has: page.locator('.card-h', { hasText: '活跃告警' }) })
  await expect(alarmCard.locator('.card-h')).toContainText('共 3 条')
  // 左右卡片等高（grid stretch + flex 填满）
  const pairHeights = await page.locator('.overview-pair > .card').evaluateAll((els) => els.map((el) => Math.round(el.getBoundingClientRect().height)))
  expect(pairHeights).toHaveLength(2)
  expect(Math.abs(pairHeights[0] - pairHeights[1])).toBeLessThanOrEqual(1)

  // 实例状态表：Hub 托管标记 + 已停止徽标
  const table = page.locator('table')
  await expect(table).toContainText('mb_gateway')
  await expect(table).toContainText('Hub 托管')
  await expect(table.locator('.badge.off')).toHaveCount(1)
})

test('@T5 刷新按钮重新拉取数据', async ({ page }) => {
  let calls = 0
  await mockAll(page)
  await page.route('**/api/v1/sysstatus', (route) => {
    calls++
    return route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ status: 'ok' }) })
  })
  await page.goto('/overview')
  await expect(page.locator('.kpi').nth(0)).toBeVisible()
  const before = calls
  await page.getByRole('button', { name: '刷新' }).click()
  await expect.poll(() => calls).toBeGreaterThan(before)
})

test('@T5 空数据：KPI 0 与空态说明', async ({ page }) => {
  await mockAll(page, {
    '**/api/v1/inst/roster': [],
    '**/api/v1/alarms*': [],
    '**/api/v1/rtdata/summary*': { staleness_secs: 30, devices: [] },
    '**/api/v1/lua/packages': { packages: [] },
  })
  await page.goto('/overview')
  await expect(page.locator('.kpi').nth(1).locator('.value')).toHaveText('0')
  const alarmCard = page.locator('.card').filter({ has: page.locator('.card-h', { hasText: '活跃告警' }) })
  await expect(alarmCard).toContainText('暂无活跃告警')
  const instCard = page.locator('.card').filter({ has: page.locator('.card-h', { hasText: '实例状态' }) })
  await expect(instCard).toContainText('还没有实例')
})

test('@T5 后端失败：显示可行动错误并可重试', async ({ page }) => {
  await page.route('**/api/v1/sysstatus', (route) =>
    route.fulfill({ status: 500, contentType: 'text/plain', body: 'lux down' }),
  )
  await page.goto('/overview')
  const note = page.locator('.note.warn')
  await expect(note).toContainText('lux down')
  await expect(page.getByRole('button', { name: '重试' })).toBeVisible()
})
