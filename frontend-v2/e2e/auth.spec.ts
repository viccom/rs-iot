// frontend-v2/e2e/auth.spec.ts
// T4：登录守卫（未登录跳 login?redirect）、登录成功回跳、已登录访问 /login 回首页、登出。
import { expect, test } from '@playwright/test'

test('@T4 未登录访问受保护路由 → /login?redirect=', async ({ page }) => {
  await page.goto('/alarms')
  await expect(page).toHaveURL(/\/login\?redirect=\/alarms$/)
  await expect(page.getByRole('heading', { name: '登录' })).toBeVisible()
})

test('@T4 登录成功回到来源页；已登录访问 /login 自动回 /overview', async ({ page }) => {
  await page.route('**/api/v1/user/login', async (route) => {
    const body = route.request().postDataJSON() as { user_id: string; pass: string }
    if (body.user_id === 'admin' && body.pass === 'admin') {
      await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ status: 'ok', token: 'jwt-e2e' }) })
    } else {
      await route.fulfill({
        status: 401,
        contentType: 'application/json',
        body: JSON.stringify({ error: { code: 'unauthorized', message: '账号或密码错误' } }),
      })
    }
  })

  await page.goto('/data')
  await expect(page).toHaveURL(/\/login\?redirect=\/data$/)

  // 错误密码：停留登录页并显示错误
  await page.getByLabel('账号').fill('admin')
  await page.getByLabel('密码').fill('bad')
  await page.getByRole('button', { name: '登录' }).click()
  await expect(page.locator('.login-err')).toHaveText('账号或密码错误')
  await expect(page).toHaveURL(/\/login/)

  // 正确密码：回到 /data
  await page.getByLabel('密码').fill('admin')
  await page.getByRole('button', { name: '登录' }).click()
  await expect(page).toHaveURL(/\/data$/)
  await expect(page.locator('h1')).toHaveText('数据')

  // 已登录访问 /login → 回首页
  await page.goto('/login')
  await expect(page).toHaveURL(/\/overview$/)
})

test('@T4 登出清除会话并回到登录页', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('webhmi_token', 'e2e-token')
    localStorage.setItem('webhmi_user', 'admin')
  })
  await page.route('**/api/v1/user/logout', (route) => route.fulfill({ status: 200, body: '{}' }))
  await page.goto('/overview')
  await page.getByTitle('登出').click()
  await expect(page).toHaveURL(/\/login/)
  expect(await page.evaluate(() => localStorage.getItem('webhmi_token'))).toBeNull()
})

test('@T4 404 页面可返回总览', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('webhmi_token', 'e2e-token'))
  await page.goto('/no-such-page')
  await expect(page.getByRole('heading', { name: '页面不存在' })).toBeVisible()
  await page.getByRole('link', { name: '返回总览' }).click()
  await expect(page).toHaveURL(/\/overview$/)
})
