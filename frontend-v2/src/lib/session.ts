// frontend-v2/src/lib/session.ts
// 会话镜像清理与 401 统一跳转（AUV2-T4）。与 v1 共用 localStorage 键（同源登录互通）。
import type { Router } from 'vue-router'
import { apiBase } from '../api/http'
import { safeGet, safeRemove } from './storage'

export const TOKEN_KEY = 'webhmi_token'
export const USER_KEY = 'webhmi_user'

export function clearSession(): void {
  safeRemove(TOKEN_KEY)
  safeRemove(USER_KEY)
}

/**
 * 旧会话自愈（对齐 v1 `stores/auth.ts` bootstrapCookieSession）：
 * 镜像 token 在而 cookie 缺失（旧 gateway 丢弃 Set-Cookie 的会话、隐私模式只清了
 * cookie）时——REST 走 Bearer 正常，但 SSE（EventSource 只认同源 cookie）必然 401。
 * 这里凭 Bearer 调 `POST /user/session` 静默补 cookie，避免把仍有效的会话误判为失效。
 * 返回是否补成功；网络失败返 false（不据此判定会话失效）。
 */
export async function bootstrapCookieSession(): Promise<boolean> {
  const token = safeGet(TOKEN_KEY)
  if (!token) return false
  try {
    const res = await fetch(`${apiBase()}/user/session`, {
      method: 'POST',
      credentials: 'include',
      headers: { Authorization: `Bearer ${token}` },
    })
    return res.ok
  } catch {
    return false
  }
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
