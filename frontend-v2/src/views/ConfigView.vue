<script setup lang="ts">
// 系统配置（AUV2-T13；AUV2-B/I）：运行时配置只读脱敏视图（五组）+ 版本（GET /sysinfo）+
// 密钥库（GET /secret/list · POST /secret/set · DELETE /secret?ref=）只写不回显 + 导出 + 开发弱凭据警示。
import { computed, onMounted, ref } from 'vue'
import PageHead from '../components/ui/PageHead.vue'
import Button from '../components/ui/Button.vue'
import Card from '../components/ui/Card.vue'
import Icon from '../components/ui/Icon.vue'
import Modal from '../components/ui/Modal.vue'
import Skeleton from '../components/ui/Skeleton.vue'
import Toast from '../components/ui/Toast.vue'
import { deleteSecret, listSecrets, setSecret, type SecretEntry } from '../api/secret'
import { groupConfig, maskSecrets, weakJwt } from '../lib/configModel'
import { sortSecrets, validateSecretForm } from '../lib/secretModel'
import { useSystemStore } from '../stores/system'
import { useToast } from '../lib/toast'

const sys = useSystemStore()
const loading = ref(!sys.config)
const error = ref('')
const raw = ref<Record<string, unknown> | null>(sys.config)
const sysVersion = ref('')
const { toast, showToast } = useToast(3000)

const groups = computed(() => (raw.value ? groupConfig(maskSecrets(raw.value), sysVersion.value) : []))
const weak = computed(() => {
  const cfg = raw.value ?? {}
  const api = (cfg.api ?? {}) as Record<string, unknown>
  return weakJwt(String(cfg.jwt_secret ?? api.jwt_secret ?? ''))
})

/** RV-31：共享 system store（AppShell 已拉则直接用缓存）；force 用于重试/刷新。 */
async function load(force = false) {
  loading.value = true
  error.value = ''
  try {
    const [cfg, info] = await Promise.all([
      sys.loadConfig(force),
      sys.loadSysinfo(force).catch(() => sys.sysinfo),
    ])
    raw.value = cfg
    sysVersion.value = info?.version ? String(info.version) : ''
  } catch (e) {
    raw.value = null
    error.value = e instanceof Error ? e.message : '配置加载失败'
  } finally {
    loading.value = false
  }
}

onMounted(() => {
  void load()
  void loadSecrets()
})

// ── 密钥库（secrets） ──
const secrets = ref<SecretEntry[]>([])
const secLoading = ref(false)
const secError = ref('')
async function loadSecrets() {
  secLoading.value = true
  secError.value = ''
  try {
    secrets.value = sortSecrets((await listSecrets()) ?? [])
  } catch (e) {
    secrets.value = []
    secError.value = e instanceof Error ? e.message : '密钥列表加载失败'
  } finally {
    secLoading.value = false
  }
}

const secOpen = ref(false)
const secEdit = ref('')
const secRef = ref('')
const secVal = ref('')
const secFormError = ref('')
const secSaving = ref(false)
function openSecret(ref: string | null) {
  secEdit.value = ref ?? ''
  secRef.value = ref ?? 'secret:'
  secVal.value = ''
  secFormError.value = ''
  secOpen.value = true
}
function closeSecret() {
  secOpen.value = false
}
async function saveSecret() {
  const refName = secRef.value.trim()
  const err = validateSecretForm(refName, secVal.value)
  if (err) {
    secFormError.value = err
    return
  }
  secSaving.value = true
  secFormError.value = ''
  try {
    await setSecret(refName, secVal.value)
    const wasEdit = !!secEdit.value
    secOpen.value = false
    secVal.value = ''
    await loadSecrets()
    showToast(`${wasEdit ? '已轮换' : '已写入'} ${refName}（POST /api/v1/secret/set · 不回显明文）`)
  } catch (e) {
    secFormError.value = e instanceof Error ? e.message : '保存密钥失败'
  } finally {
    secSaving.value = false
  }
}

const secDelAsk = ref('')
const secDeleting = ref(false)
async function confirmSecretDelete() {
  const refName = secDelAsk.value
  if (!refName || secDeleting.value) return
  secDeleting.value = true
  try {
    await deleteSecret(refName)
    secDelAsk.value = ''
    showToast(`已删除 ${refName}（DELETE /api/v1/secret?ref=...）`)
    await loadSecrets()
  } catch (e) {
    secDelAsk.value = ''
    showToast(e instanceof Error ? e.message : '删除密钥失败', 'bad')
  } finally {
    secDeleting.value = false
  }
}

function exportJson() {
  const blob = new Blob([JSON.stringify(maskSecrets(raw.value ?? {}), null, 2)], { type: 'application/json' })
  const url = URL.createObjectURL(blob)
  const a = document.createElement('a')
  a.href = url
  a.download = 'rsiot-config-masked.json'
  a.click()
  setTimeout(() => URL.revokeObjectURL(url), 1000)
  showToast('已导出脱敏配置')
}
</script>

<template>
  <PageHead title="系统配置" sub="运行时配置只读视图 · 敏感项已脱敏（***）；修改走配置文件并重启">
    <template #actions><Button icon="download" @click="exportJson()">导出</Button></template>
  </PageHead>

  <div v-if="error" class="note warn" role="alert">{{ error }}<Button size="sm" @click="load(true)">重试</Button></div>
  <div v-else-if="loading" class="card card-b"><Skeleton :rows="6" /></div>
  <template v-else>
    <div class="grid two">
      <Card v-for="g in groups" :key="g.title" :title="g.title" :icon="g.icon">
        <div class="stat-list">
          <div v-for="it in g.items" :key="it.key">
            <div class="k">{{ it.key }}</div>
            <div class="v" :class="{ mono: it.mono, 'text-danger': it.warn }">{{ it.value }}</div>
          </div>
        </div>
      </Card>
      <Card title="密钥库（secrets）" icon="key">
        <template #actions>
          <Button size="sm" variant="primary" icon="plus" @click="openSecret(null)">新增密钥</Button>
        </template>
        <div v-if="secError" class="note warn" role="alert">{{ secError }}<Button size="sm" @click="loadSecrets()">重试</Button></div>
        <div v-else-if="secLoading" class="cell-sub">加载中…</div>
        <template v-else>
          <div class="table-wrap">
            <table>
              <thead><tr><th>引用（ref）</th><th>掩码</th><th style="text-align: right">操作</th></tr></thead>
              <tbody>
                <tr v-for="s in secrets" :key="s.ref">
                  <td class="mono cell-main">{{ s.ref }}</td>
                  <td class="mono cell-sub">{{ s.masked }}</td>
                  <td>
                    <div class="row-actions">
                      <Button size="sm" icon="edit" @click="openSecret(s.ref)">轮换</Button>
                      <Button size="sm" variant="danger" icon="trash" @click="secDelAsk = s.ref">删除</Button>
                    </div>
                  </td>
                </tr>
                <tr v-if="secrets.length === 0"><td colspan="3"><div class="muted-box">尚未配置平台密钥；新增后可在北向 / 脚本以 secret:&lt;ref&gt; 引用</div></td></tr>
              </tbody>
            </table>
          </div>
          <p class="cell-sub" style="margin-top: 8px">
            GET /secret/list 只返回掩码；POST /secret/set 覆盖写入且不回显明文；DELETE /secret?ref= 幂等。
            值经 chacha20poly1305 加密落库（密钥由 jwt_secret 经 HKDF-SHA256 派生）；脚本以 <span class="mono">secret:&lt;ref&gt;</span> 或
            <span class="mono">ctx:secret_get</span>（需实例 app_config.secrets 授权）引用；删除后引用方下一轮重连按认证失败退避，补写即恢复（无需重启）。
          </p>
        </template>
      </Card>
    </div>
    <p v-if="weak" class="note warn" style="margin-top: 12px">
      <Icon name="alert" size="sm" />
      开发环境使用默认账号与弱 JWT 密钥，仅限本机 / 测试入口；转为生产用途前必须更换。版本 / hwid 来自 <span class="mono">GET /api/v1/sysinfo</span>；启动会话校验走 <span class="mono">GET /api/v1/user/checktoken</span>（失效 401 回登录页）。
    </p>
  </template>

  <Modal :open="secOpen" :title="secEdit ? '轮换密钥' : '新增密钥'" icon="key" confirm-text="保存密钥" :busy="secSaving" @cancel="closeSecret" @confirm="saveSecret">
    <p class="cell-sub" style="font-size: 13px">
      POST /api/v1/secret/set · {ref, value}。值加密存储（chacha20poly1305，密钥由 jwt_secret 经 HKDF-SHA256 派生）；响应与列表<b>不回显明文</b>，列表只返回掩码（&gt;4 字符显示后 4 位，≤4 全 ****）。
    </p>
    <div class="field">
      <label for="sec-ref">引用 ref</label>
      <input id="sec-ref" v-model="secRef" class="input mono" :readonly="!!secEdit" placeholder="secret:onenet_key" />
      <div class="help">固定前缀 secret: + 小写 [a-z0-9_-]；覆盖写即轮换</div>
    </div>
    <div class="field">
      <label for="sec-val">明文值（只写不回显）</label>
      <input id="sec-val" v-model="secVal" type="password" autocomplete="new-password" class="input" placeholder="输入密钥值" />
      <div class="help">保存后不再显示；日志与响应绝不出现明文</div>
    </div>
    <p v-if="secFormError" class="note warn" role="alert">{{ secFormError }}</p>
  </Modal>

  <Modal
    :open="!!secDelAsk"
    :title="`删除平台密钥 · ${secDelAsk}`"
    icon="trash"
    danger
    :busy="secDeleting"
    confirm-text="删除密钥"
    @cancel="secDelAsk = ''"
    @confirm="confirmSecretDelete"
  >
    <p class="cell-sub" style="font-size: 13px">
      将删除 <span class="mono">{{ secDelAsk }}</span>（DELETE /api/v1/secret?ref=...，幂等）。引用该 ref 的实例下一轮认证 / 重连将失败退避重试，补写后无需重启即恢复；日志与响应不出现明文。
    </p>
  </Modal>

  <Toast :show="toast.show" :message="toast.message" :tone="toast.tone" />
</template>
