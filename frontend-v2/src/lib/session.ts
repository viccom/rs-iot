// frontend-v2/src/lib/session.ts
// 会话镜像清理与 401 统一跳转（AUV2-T4）。与 v1 共用 localStorage 键（同源登录互通）。
import type { Router } from 'vue-router'
import { safeRemove } from './storage'

export const TOKEN_KEY = 'webhmi_token'
export const USER_KEY = 'webhmi_user'

export function clearSession(): void {
  safeRemove(TOKEN_KEY)
  safeRemove(USER_KEY)
}

/** 站内回跳路径白名单：必须以 / 开头且非 //（防开放重定向），且不回 /login。 */
export function safeRedirectPath(raw: unknown): string {
  if (typeof raw !== 'string' || !raw.startsWith('/') || raw.startsWith('//')) return '/overview'
  if (raw === '/login' || raw.startsWith('/login?')) return '/overview'
  return raw
}

export async function redirectToLogin(router: Router, from: string): Promise<void> {
  clearSession()
  const current = router.currentRoute.value
  if (current.path === '/login') return
  await router.push({ path: '/login', query: { redirect: safeRedirectPath(from) } })
}
