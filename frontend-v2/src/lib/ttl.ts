// frontend-v2/src/lib/ttl.ts
// store 级短 TTL 加载器（RV-31）：成功才记时间；并发去重；force 强制重拉（刷新/变更后）。
export interface TtlLoader {
  load: (force?: boolean) => Promise<void>
  invalidate: () => void
}

export function createTtlLoader(ttlMs: number, run: () => Promise<boolean>): TtlLoader {
  let at = 0
  let inflight: Promise<void> | null = null
  function fresh(): boolean {
    return at > 0 && Date.now() - at < ttlMs
  }
  async function load(force = false): Promise<void> {
    if (!force && fresh()) return
    if (inflight) {
      await inflight.catch(() => undefined)
      if (!force) return
    }
    if (!force && fresh()) return
    const p = (async () => {
      const ok = await run()
      if (ok) at = Date.now()
    })()
    inflight = p
    try {
      await p
    } finally {
      if (inflight === p) inflight = null
    }
  }
  return { load, invalidate: () => { at = 0 } }
}
