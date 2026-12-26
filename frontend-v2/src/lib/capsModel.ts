// frontend-v2/src/lib/capsModel.ts
// 能力位门禁（FIX2，计划 §3.3）：`GET /plugins` 的 capabilities → 市场/历史/集成动作可用性。
import type { HistoryStatus } from '../api/overview'

export type CapabilityKey =
  | 'devmodel_market'
  | 'lua_package_market'
  | 'lua_stdlib_sync'
  | 'history'
  | 'integrations_actions'

/** 缺失/未加载按允许（不阻断）；后端明确 false 才禁用并给原因。 */
export function capsAllow(caps: Record<string, boolean> | undefined | null, key: CapabilityKey): boolean {
  if (!caps) return true
  return caps[key] !== false
}

export interface HistoryGate {
  available: boolean
  label: string
  note: string
}

/** 历史页可用态：能力位 history（编译期）× /sysstatus.history（运行期 enabled/engine）。 */
export function historyGate(
  allowFeature: boolean,
  hist: Pick<HistoryStatus, 'feature' | 'enabled' | 'engine' | 'series'> | null | undefined,
): HistoryGate {
  if (!allowFeature || hist?.feature === false) {
    return {
      available: false,
      label: '历史存储未编译',
      note: '当前构建未编入 history feature（能力位 history=false），历史读端点不可用',
    }
  }
  if (hist && hist.enabled === false) {
    return { available: false, label: '历史未启用', note: '配置 [history].enabled=false：在配置文件启用并重启后可用' }
  }
  if (hist && hist.engine && hist.engine !== 'ok' && hist.engine !== 'disabled') {
    return { available: false, label: '历史引擎异常', note: `历史引擎状态：${hist.engine}（查看服务日志排查）` }
  }
  return { available: true, label: '历史存储已启用', note: '' }
}

/** 市场门禁：按当前 Tab 取能力位。 */
export function marketGate(
  tab: 'scripts' | 'models',
  caps: Record<string, boolean> | undefined | null,
): { ok: boolean; reason: string } {
  const key: CapabilityKey = tab === 'scripts' ? 'lua_package_market' : 'devmodel_market'
  if (capsAllow(caps, key)) return { ok: true, reason: '' }
  return { ok: false, reason: `市场不可用：能力位 ${key}=false（当前构建未编入 lua-http，市场功能缺席）` }
}
