// frontend-v2/src/lib/session.ts
// 会话镜像清理与 401 统一跳转（AUV2-T4）。与 v1 共用 localStorage 键（同源登录互通）。
import type { Router } from 'vue-router'

export const TOKEN_KEY = 'webhmi_token'
export const USER_KEY = 'webhmi_user'

export function clearSession(): void {
  if (typeof localStorage === 'undefined') return
  localStorage.removeItem(TOKEN_KEY)
  localStorage.removeItem(USER_KEY)
}

export async function redirectToLogin(router: Router, from: string): Promise<void> {
  clearSession()
  await router.push({ path: '/login', query: { redirect: from } })
}
