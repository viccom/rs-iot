// frontend-v2/src/api/system.ts
// 系统域小端点：GET /sysinfo（版本 / hwid）、GET /user/checktoken（启动会话校验）。
import { apiBase, apiFetch } from './http'

export interface SysInfo {
  hwid?: string
  version?: string
}

export const fetchSysinfo = () => apiFetch<SysInfo>('/sysinfo')

export interface CheckTokenResult {
  ok: boolean
  /** 明确 401（凭证失效）→ 调用方清会话回登录；网络/其它错误不登出。 */
  unauthorized: boolean
}

/**
 * `GET /user/checktoken`：约定 Authorization 头为**裸 token**（非 Bearer），失效 401。
 * 不走 apiFetch（避免 Bearer 注入与全局 401 递归）；网络失败按「不判定失效」处理。
 */
export async function checkToken(token: string): Promise<CheckTokenResult> {
  // RV-20：5s 超时（超时按网络失败处理，不判定凭证失效）
  const ctl = new AbortController()
  const timer = setTimeout(() => ctl.abort(), 5000)
  try {
    const res = await fetch(`${apiBase()}/user/checktoken`, { headers: { Authorization: token }, signal: ctl.signal })
    if (res.ok) return { ok: true, unauthorized: false }
    return { ok: false, unauthorized: res.status === 401 }
  } catch {
    return { ok: false, unauthorized: false }
  } finally {
    clearTimeout(timer)
  }
}
