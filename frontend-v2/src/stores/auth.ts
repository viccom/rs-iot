// frontend-v2/src/stores/auth.ts
// 鉴权 store（AUV2-T4；语义沿用 v1 frontend/src/stores/auth.ts）：
// 权威凭证是 login 下发的 HttpOnly cookie；webhmi_token 只是 JWT 镜像（守卫判据/Bearer 注入）。
import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { apiFetch, loginPath } from '../api/http'
import { TOKEN_KEY, USER_KEY, clearSession } from '../lib/session'
import { safeGet, safeRemove, safeSet } from '../lib/storage'

// 旧键一次性迁移（rsiot_* / hmi_* → webhmi_*）：与 v1/hmi-studio 互通。
function migrateLegacyKeys() {
  if (!safeGet(TOKEN_KEY)) {
    const legacy = safeGet('rsiot_token') ?? safeGet('hmi_token')
    if (legacy) safeSet(TOKEN_KEY, legacy)
  }
  if (!safeGet(USER_KEY)) {
    const legacy = safeGet('rsiot_user') ?? safeGet('hmi_user')
    if (legacy) safeSet(USER_KEY, legacy)
  }
  safeRemove('rsiot_token')
  safeRemove('rsiot_user')
  safeRemove('hmi_token')
  safeRemove('hmi_user')
}

/** webhmi_user 有两种写入方（纯显示名 / JSON 对象），读取时归一为显示名。 */
function readUserDisplay(raw: string | null): string {
  if (!raw) return ''
  if (raw.startsWith('{')) {
    try {
      const o = JSON.parse(raw) as { user_id?: string; username?: string }
      return o.username ?? o.user_id ?? ''
    } catch {
      return raw
    }
  }
  return raw
}

export const useAuthStore = defineStore('auth', () => {
  migrateLegacyKeys()
  const token = ref(safeGet(TOKEN_KEY) || '')
  const user = ref(readUserDisplay(safeGet(USER_KEY)))
  const authed = computed(() => !!token.value)

  function setAuth(t: string, u: string) {
    token.value = t
    user.value = u
    safeSet(TOKEN_KEY, t)
    safeSet(USER_KEY, u)
  }

  function clear() {
    token.value = ''
    user.value = ''
    clearSession()
  }

  /** 登录：错误密码的 401 属于业务结果，不触发全局 401 跳转。 */
  async function login(userId: string, pass: string) {
    // 经 gateway 部署时走免鉴权入口 /api/gw/login（直连 rs-iot 仍是 /user/login）。
    const r = await apiFetch<{ token?: string; status?: string }>(loginPath(), {
      method: 'POST',
      body: { user_id: userId, pass },
      skipUnauthorized: true,
    })
    if (!r?.token) throw new Error('登录响应缺少 token')
    setAuth(r.token, userId)
  }

  /** 登出：先请服务端清 cookie 再清镜像；网络失败不阻断本地清理。 */
  async function logout() {
    try {
      await apiFetch('/user/logout', { method: 'POST', skipUnauthorized: true, timeoutMs: 5000 })
    } catch {
      /* 尽力而为 */
    }
    clear()
  }

  return { token, user, authed, setAuth, clear, login, logout }
})
