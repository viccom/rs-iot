// frontend-v2/e2e/smoke.spec.ts
// T1 冒烟：应用可启动；未登录访问受保护路由被守卫送到 /login。
import { expect, test } from '@playwright/test'

test('应用启动且未登录访问 / 重定向到登录页', async ({ page }) => {
  await page.goto('/')
  await expect(page).toHaveURL(/\/login/)
  await expect(page.getByRole('heading', { name: '登录' })).toBeVisible()
})
