# 前端 v2 阶段 B 切换记录（AUV2-CLOSE-2）

> **状态**：活文档（**2026-12-28 已执行**：切换 + 验收 + v1 归档；实施记录见 §9，回滚步骤见 §6）
> **范围**：rs-iot 管理台前端从 v1（`frontend/dist`）切换到 v2（`frontend-v2/dist`）；**不包含** i18n，不修改 v1 功能代码。
> **当前裁决**：用户 2026-12-28 指令「`frontend-v2` 替换 `frontend`，v1 归档下线」——已按方案 A 执行。
> **关联**：[AUV2 实现计划](../designs/2026-12-26-admin-ui-v2-implementation-plan.md) §11 D-04、[审查修复单](../designs/2026-12-27-frontend-v2-review-fix-list.md)、[前端设计标准](../designs/2026-12-24-frontend-design-system.md)

## 1. 当前事实（2026-12-28 切换后）

| 项 | 事实 |
|---|---|
| 管理台 `/` | 由 `rsiot-gateway:18080` 提供，编译期 rust-embed 嵌入 **v2** `frontend-v2/dist`：`crates/rsiot-gateway/src/static_assets.rs`（`#[folder = "../../frontend-v2/dist"]`） |
| v2 | 独立工程 `frontend-v2/`（当前主线）；构建产物 `frontend-v2/dist`（247 单测 / 83 e2e / vue-tsc / build 全绿）；dev 入口 `http://192.168.123.1:5280` |
| HMI | `/hmi` 由独立 `hmi_dist` 提供，与管理台静态源分离；切换前后均正常（§9） |
| gateway 部署 | warden 服务 `rsiot-gateway`，当前二进制 `bin-backup/rsiot-gateway/<日期>-<commit>/rsiot-gateway`（见 §9 实施记录），配置 `gateway.toml` |
| v1 回退备份 | `bin-backup/frontend-v1/20261227/frontend-dist.tar.gz`（2.1 MB）+ `SHA256SUMS` + `buildinfo.txt`；`index.html` sha256 `e3ea886d…bca03`（切换前已与 `frontend-v1/dist` 逐文件比对一致） |
| v1 源码 | 已 `git mv frontend frontend-v1`（91 个跟踪文件，未跟踪的 `node_modules`/`dist`/`tsbuildinfo` 随目录搬走、未删除）；最后一次 v1 相关提交 `eb57f9d`；**只读归档，不再构建/测试** |
| 回归守卫 | `crates/rsiot-gateway/tests/static_assets_e2e.rs::embedded_index_is_the_frontend_v2_build`：嵌入的 index.html 须与磁盘 `frontend-v2/dist/index.html` 逐字节一致——v1/v2 都含 `<div id="app">`，旧用例对「嵌错目录」不敏感，此用例补上 |

### CLOSE-1 已完成（2026-12-27）

- 文档回写：AUV2 计划测试数/真实后端冒烟描述/DMP 型号现状；审查单测试数同步。
- 日志窗口：系统日志快照拉满后端 ring 容量 2000（`SyslogsView`），前端保留 2000、页面渲染最近 500、导出全部匹配；实例详情日志快照 1000、渲染最近 500。
- 市场 B 级裁决：`引用最多` 无目录引用计数字段，当前 UI 不提供该排序；`已转本地` 无可靠判据（clone 目标名可自定义、安装清单无 origin 标记），当前状态集不暴露。两项待 Hub/DMP 契约补字段后再实现，不以猜测数据冒充。
- v1 归档准备：完成 dist 回退备份、源码提交与 gateway 依赖盘点；**未执行归档**。

## 2. 目标与验收

切换后必须同时满足（§9 逐项记录实测结果）：

1. `http://127.0.0.1:18080/` 返回 v2（标题/资源 hash 与 `frontend-v2/dist/index.html` 一致），登录、12 条业务路由、旧路由重定向可用。
2. `/hmi/` 仍由 `hmi_dist` 提供，不受管理台静态源切换影响。
3. `/api/*` 反代与登录/JWT 行为不变；SSE 日志/状态帧正常。
4. 浏览器无 v1 资源 404；深色/响应式冒烟通过。
5. 回退路径可用：旧 gateway 二进制 + v1 dist 备份可在约定时间内恢复。
6. v1 归档在切换验收后执行；归档后 `frontend-v2` 构建/测试不依赖 `frontend/`。

## 3. 切换方案

### 方案 A（推荐）：改 gateway 编译期嵌入路径

把 `crates/rsiot-gateway/src/static_assets.rs` 的 `#[folder = "../../frontend/dist"]` 改为 `#[folder = "../../frontend-v2/dist"]`，重编 gateway 并部署。

- 优点：与计划 D-04“gateway 指向 `frontend-v2/dist`”一致；v1/v2 目录边界清晰；不改 v1 产物。
- 代价：需要改 gateway crate 一行并重建；旧 gateway 二进制保留即可回退。
- 注意：rust-embed 是**编译期**嵌入，改 dist 后必须 `touch static_assets.rs` 再编；仅替换文件不会生效。

### 方案 B（备选，不推荐）：不改代码，替换 `frontend/dist`

备份 v1 dist 后，把 `frontend-v2/dist` 内容复制到 `frontend/dist`，再重编 gateway。

- 优点：gateway 代码零改动。
- 缺点：源码目录名与实际内容不一致，后续容易误判；v1 dist 备份/恢复链条更绕。
- 仅在“不允许改 gateway crate”时使用。

### 方案 C（可选增强，非本次必需）：运行时静态目录

给 gateway 增加类似 `hmi_dist` 的 `frontend_dist` 运行时配置，避免每次前端发版重编 gateway。需要新增配置、启动校验与测试，超出本次切换范围。

## 4. 前置条件（2026-12-28 执行前逐项确认）

- [x] 用户明确下达“执行 v2 切换”指令（2026-12-28：「`frontend-v2` 替换 `frontend`，v1 归档下线」）。
- [x] `frontend-v2`：`npx vitest run`（247 passed）、`npx vue-tsc --noEmit`（exit 0）、`npm run build`（成功）、`npx playwright test`（83 passed）全绿。
- [x] 记录 v2 `index.html` sha256 `4f550d8c…99a0b`、入口资源 `index-B1T0KBOK.js` / `index-BTmFeIq8.css`；v1 备份 sha256 与 `frontend/dist` 逐文件比对一致。
- [x] 备份当前 gateway：旧二进制保留在 `bin-backup/rsiot-gateway/20261124-e3ac844/`（warden 原配置即指向它，天然是回退点）；`gateway.toml` 不改；warden 服务配置先 GET 备份。
- [x] 确认 `/hmi` 的 `hmi_dist`（`/home/ncpe/iot-git/hmi-studio/dist`）与 gateway 配置未变；1Panel 反代/证书无需调整（监听地址与路由未变）。
- [x] 维护窗口：本机为开发/测试环境（`~/iot-git/AGENTS.md`），服务可随时重启；回退决策人 = 用户。
- [x] 磁盘空间足够（139 GB 可用）。

## 5. 执行步骤（已于 2026-12-28 按此执行；保留作复跑/回滚参照）

### 5.1 构建与备份

```bash
cd /home/ncpe/iot-git/rs-iot
# 1) 前端 v2 门禁 + 正式构建
#    ⚠ 嵌入 gateway 的包必须按 gateway 模式构建：`npm run build` = `vite build`（mode=production）
#    按 production 模式注入 VITE_API_BASE=/api/rsiot/api/v1（vite.config.ts 的 define 默认）。见 §9.1——
#    用默认基址的包经 gateway 页面能打开，但所有 API 请求拿到 HTML。
cd frontend-v2 && npx vitest run && npx vue-tsc --noEmit && npm run build && npx playwright test; cd ..
# 2) 方案 A：改 embed 路径（仅切换时执行）
#    crates/rsiot-gateway/src/static_assets.rs: #[folder = "../../frontend-v2/dist"]
# 3) 强制 rust-embed 重编并构建 gateway
touch crates/rsiot-gateway/src/static_assets.rs
cargo test -j 2 -p rsiot-gateway    # 含守卫 embedded_index_is_the_frontend_v2_build（§9.2）
cargo build --release -p rsiot-gateway --locked -j 2
V=$(date +%Y%m%d)-$(git rev-parse --short HEAD)
mkdir -p /home/ncpe/iot-git/bin-backup/rsiot-gateway/$V
cp target/release/rsiot-gateway /home/ncpe/iot-git/bin-backup/rsiot-gateway/$V/rsiot-gateway
# 4) 记录构建信息（提交、命令、toolchain、v2 index hash）
```

### 5.2 部署 gateway

**先在旁路端口验收，通过后才切生产端口**（§9.1 的教训：首次部署跳过了这一步）：

```bash
# 1) 新二进制起在旁路端口（同配置只改 listen），跑真实网关验收
sed 's/^listen = "0.0.0.0:18080"/listen = "127.0.0.1:18089"/' gateway.toml > /tmp/gateway-side.toml
./target/release/rsiot-gateway /tmp/gateway-side.toml &     # 记下 pid，验收后 kill
cd frontend-v2 && GW_BASE=http://127.0.0.1:18089 npx playwright test e2e/gateway-deploy.spec.ts; cd ..
# 2) 通过后切换（端点以 ~/dongit/warden/docs/AGENT-GUIDE.md 为准：
#    GET 取原值用 /services/{name}/config，**更新用 PUT /services/{name}**——
#    对 /config 做 PUT 是 405，配置不会变；本预案初版写错了端点）
B=http://127.0.0.1:8791/api/v1
TOKEN=$(sed -n 's/^auth_token = "\(.*\)"/\1/p' /home/ncpe/iot-git/warden/config/services.toml)
curl -s -H "Authorization: Bearer $TOKEN" $B/services/rsiot-gateway/config > /tmp/gw-before.json
# 只改 /tmp/gw-before.json 的 command（其余字段原样）另存 /tmp/gw-after.json，然后：
curl -s -X PUT -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  --data-binary @/tmp/gw-after.json $B/services/rsiot-gateway          # ← 无 /config
curl -s -H "Authorization: Bearer $TOKEN" $B/services/rsiot-gateway/config   # 回读确认 command 已变
curl -s -X POST -H "Authorization: Bearer $TOKEN" $B/services/rsiot-gateway/restart
```

⚠ zsh 里不要用 `path` 作循环变量名（与 `$PATH` 绑定，赋值后所有命令找不到）。

### 5.3 验收

- `curl -s http://127.0.0.1:18080/ | grep -o '<title>[^<]*'`；比对 v2 `index.html` hash/资源名。
- **真实浏览器验收（必做，curl 替代不了）**：`cd frontend-v2 && GW_BASE=http://127.0.0.1:18080 npx playwright test e2e/gateway-deploy.spec.ts`——登录 + 12 条业务路由取数 + 零 API-HTML + 旧路由重定向 + SSE + 深色。curl 只能证明静态资源对，证明不了页面取得到数据（§9.1）。
- 浏览器：登录、总览/实例/数据/告警/控制/模型/脚本和包/市场/日志/集成/配置/设计规范逐页无 pageerror；深色切换；≤880px。
- `/hmi/` 打开正常；`/api/v1/sysstatus`、`/api/v1/events` 正常。
- 旧路由 `/dashboard` `/telemetry` `/collectors` `/lua` `/diagnostics` 重定向正确。
- 验收记录写入本文档“实施记录”。

### 5.4 v1 归档（切换验收后）

已 `git mv frontend frontend-v1`（保留历史、目录语义清晰；未跟踪的 `node_modules`/`dist` 随目录搬走，未删除）。同步更新：`AGENTS.md` / 根 `README.md` / `docs/architecture.md` / 测试指南 / `docs/README.md` 的 rust-embed 与路径说明；CI `frontend` job 由 v1 目录改指 `frontend-v2`（此前 v2 从未被 CI 覆盖）。

**冻结文档不改写**：designs/decisions 里 91 处 `frontend/src/...` 路径是定稿时的事实，不回改；改为在 `scripts/check_docs.py` 的 `ARCHIVED_PREFIXES` 登记 `frontend/` → `frontend-v1/` 别名（规则见 `docs/conventions/documentation.md` §5/§6）。

## 6. 回滚

1. 回退 gateway：`PUT /api/v1/services/rsiot-gateway`（body = 新二进制目录里的 `warden-config-before.json`，或手动把 `command` 改回 `bin-backup/rsiot-gateway/20261124-e3ac844/rsiot-gateway`），再 `POST .../restart`。2026-12-28 实测回滚耗时约 10 秒（PUT updated → restart → `/` 恢复 v1 标题）。
2. 若方案 B 曾覆盖 `frontend/dist`：从 `bin-backup/frontend-v1/20261227/frontend-dist.tar.gz` 恢复，重编旧 gateway。
3. 验证 `/` 回到 v1、`/hmi` 不受影响；记录回滚原因与时间。

## 7. 风险与缓解

| 风险 | 影响 | 缓解 |
|---|---|---|
| rust-embed 未重编 | 仍显示 v1 | `touch static_assets.rs` + 构建；验收比对 hash |
| v1 dist 提前归档/删除 | 当前管理台或回退链断裂 | 切换验收前只备份不移动；旧 gateway 二进制 + dist tar 保留 |
| `/hmi` 误受影响 | 组态页面不可用 | `hmi_dist` 独立；切换前后单独验证 `/hmi/` |
| gateway 重启窗口 | 管理台短暂不可用 | 选维护窗口；提前公告；回滚命令预演 |
| 浏览器/反代缓存 | 仍加载旧资源 | 资源 hash 变化；必要时清 1Panel/浏览器缓存；验证 no-cache 头 |
| 验收遗漏旧路由 | 书签用户 404 | 验收清单包含 5 条旧路由重定向 |
| **只做 curl 验收就切生产** | 页面能打开但所有 API 拿到 HTML（基址错的症状），用户看到空页面 | **§9.1 实测**。先旁路端口跑 `gateway-deploy.spec.ts`，通过才切 |
| **嵌入包按默认基址构建** | 同上 | `frontend-v2/vite.config.ts` 在 production 模式默认注入 gateway 基址（committed，非 dotenv——首版 `.env.production` 被全局 `.env.*` 忽略挡在提交外，CI 缺文件即红，见 §9.6）；gateway 测试守卫嵌入内容（§9.2） |
| **登录未走 gateway 免鉴权入口** | 登录 401「missing or malformed token」，谁也进不去 | `loginPath()` 经 gateway 走 `/api/gw/login`（§9.1）；同一 e2e 覆盖 |

## 8. 归档准备记录（CLOSE-1）

- v1 dist 备份：`/home/ncpe/iot-git/bin-backup/frontend-v1/20261227/frontend-dist.tar.gz`（sha256 `51a145e6…ec3d`）。
- v1 `index.html`：sha256 `e3ea886d223c96936039755e2cd219e69124fc5cdb1d79a172833fb01c8bca03`。
- v1 源码最后提交：`eb57f9d21184ebb413749e3f27aa5ab674ae0887`；目录 `frontend/` 未移动。
- gateway 依赖：`crates/rsiot-gateway/src/static_assets.rs` 编译期嵌入 `frontend/dist`；`/hmi` 使用独立 `hmi_dist`。
- 结论（2026-12-27）：切换前不再移动 v1。——已于 2026-12-28 执行，见 §9。

## 9. 实施记录（2026-12-28）

### 9.1 过程：一次失败部署、回滚、两处修复、重新切换

首次部署**没有先做真实浏览器验收**，结果上线了一个页面能打开但取不到数据的管理台，约 4 分钟后回滚。如实记录，避免重演：

| 时刻 | 动作 | 结果 |
|---|---|---|
| 06:3x | v2 四项门禁全绿 → 改 gateway 嵌入路径 → `git mv frontend frontend-v1` → 构建 release（嵌的是 `npm run build` 默认产物） | 完成 |
| 06:39 | 切 warden `command` + restart（第一次 PUT 打到 `/config` 得 405 未生效，改 `PUT /services/rsiot-gateway` 后生效） | 新 gateway 在 18080 提供服务，`/` 标题「rs-iot 管理台」 |
| 06:40 | curl 验收：index.html 与 dist 逐字节一致、44 个资源可达、`/hmi/` 正常、v1 资源 404 | 静态面全过 |
| 06:41 | 带 token 请求 `/api/v1/sysstatus` → **200 + HTML**；A/B 起旧 v1 gateway 同样行为 → 不是回归，是 v2 从未在 gateway 下跑通过 | 发现**缺陷 ①** |
| ~06:43 | 回滚（PUT 回 `warden-config-before.json` + restart） | `/` 恢复 v1，故障窗口约 4 分钟（本机/测试环境） |
| 06:44–06:46 | 修缺陷 ①；重建 v2 + gateway；**旁路端口 18089** 真实浏览器验收 | 登录 **401「missing or malformed token」** → 发现**缺陷 ②** |
| 06:47–06:49 | 修缺陷 ②；单测 + 守卫；重建；旁路端口验收 **1 passed** | 才允许切生产 |
| 06:50 | 替换 bin-backup 里的缺陷二进制 → 切 warden → 生产端口验收 | **全过**（§9.3） |

### 9.2 两处缺陷、根因与守卫

两处都属于同一类：**v2 之前只以「直连 rs-iot」形态被验证过**（dev/e2e 走 Vite 代理到 `:20000` 或 mock），经 gateway 部署的差异从未被任何自动化走到。

| # | 现象 | 根因 | 修复 | 守卫（防复发） |
|---|---|---|---|---|
| ① | 页面能打开，所有 API 返回 index.html | gateway 只反代 `/api/rsiot/*`；v1 源码硬编码该前缀，v2 `apiBase()` 缺省 `/api/v1`、靠构建期 `VITE_API_BASE` 覆盖——预案与 AGENTS 的构建说明都只写了 `npm run build` | `frontend-v2/vite.config.ts` production 模式默认注入 `VITE_API_BASE=/api/rsiot/api/v1`（**正式构建默认就是 gateway 基址**；§9.6 记了从 `.env.production` 改到 vite.config 的原因）；`api/models.ts` 的 `exportModelUrl` 改走 `apiBase()` | `frontend-v2/src/api/prodEnv.test.ts`（3 测：`.env.production` 须设此前缀）；gateway 测试 `embedded_index_is_the_frontend_v2_build` 断言嵌入的入口 bundle 含该前缀（对默认基址的包实测报红） |
| ② | 登录 401「missing or malformed token」 | 登录请求没有 token；v1 走 gateway 免鉴权入口 `/api/gw/login`（转发 rs-iot `/user/login`，响应与 Set-Cookie 透传），v2 直接 POST `${apiBase()}/user/login`，被 gateway 的 JWT 中间件拦下 | `http.ts` 增 `isGatewayDeploy()` / `loginPath()`（gateway → `/api/gw/login`）与 `apiUrl()`（以 `/api/` 开头的站点根路径不拼基址）；`stores/auth.ts` 用 `loginPath()` | `frontend-v2/src/api/http.test.ts`「gateway 部署差异」6 测（两种模式下实际请求 URL 与鉴权头）；`frontend-v2/e2e/gateway-deploy.spec.ts` 真实链路 |

`e2e/gateway-deploy.spec.ts` 是这次新增的**可重复网关验收**：设 `GW_BASE` 才跑、平时 skip，其余 e2e 仍跑 Vite dev（基址 `/api/v1`、API mock）——两条路径从此都有自动化覆盖。

### 9.3 验收结果（生产端口 18080）

| 验收项（§2） | 结果 | 证据 |
|---|---|---|
| 1 `/` 返回 v2 | ✅ | 响应体与 `frontend-v2/dist/index.html` 逐字节一致；index.html sha256 `3e429503…4262`；入口 `index-DfsNqQI4.js` / `index-BTmFeIq8.css` |
| 1 登录与 12 条业务路由 | ✅ | `GW_BASE=http://127.0.0.1:18080 npx playwright test e2e/gateway-deploy.spec.ts` → 1 passed（13.1s）：`/api/gw/login` 200；每条路由 ≥1 个 API 取到非 HTML 的 2xx；零 pageerror；零「期望 JSON 却拿到 HTML」 |
| 1 旧路由重定向 | ✅ | `/dashboard`→`/overview`、`/telemetry`→`/data`、`/collectors`→`/instances`、`/lua`→`/scripts`、`/diagnostics`→`/syslogs`（同一 e2e） |
| 2 `/hmi/` 不受影响 | ✅ | 200，响应体与 `hmi-studio/dist/index.html` 一致（`hmi_dist` 与 `gateway.toml` 均未改） |
| 3 `/api/*` 反代与鉴权不变 | ✅ | 无 token → 401；带 token `sysstatus` → 200 `application/json`（`dbsize=136`）、`inst/roster` → 7 个实例；`/events` → 200 `text/event-stream`；44 个 hash 资源全 200（`assets/` 带 `immutable`） |
| 4 无 v1 资源 404、深色可用 | ✅ | v1 资源名返回 404（已下线，非残留引用）；页面无 v1 资源引用；深色切换后 `data-theme="dark"` 且刷新保持（同一 e2e） |
| 5 回退路径可用 | ✅ | 回滚在 9.1 中**真实执行过一次**（约 10 秒恢复 v1）；旧二进制 `bin-backup/rsiot-gateway/20261124-e3ac844/` 与旧服务配置 `…/20261228-e30d812-cutover/warden-config-before.json` 均保留 |
| 6 v1 归档后 v2 不依赖 v1 | ✅ | v2 四项门禁在 `frontend/` 已改名后全绿（vitest 256 / vue-tsc / build / Playwright 83 + 1 skip） |

### 9.4 部署现状

- gateway 二进制：`bin-backup/rsiot-gateway/20261228-e30d812-cutover/rsiot-gateway`（sha256 前缀 `30fb35ba9e14aa53`，构建信息见同目录 `buildinfo.txt`）。目录内首次部署的缺陷二进制已被替换。
- warden 服务 `rsiot-gateway`：仅 `command` 改变，其余字段与切换前逐项一致；`gateway.toml`、`hmi_dist`、1Panel 反代均未动。
- v1 源码：`frontend-v1/`（`git mv`，91 个跟踪文件；未跟踪的 `node_modules` 149 MB / `dist` / `tsbuildinfo` 随目录搬走未删——`node_modules` 可随时删除，`npm ci` 可再生）。
- CI：`frontend` job 改指 `frontend-v2`（此前该 job 一直只测 v1，v2 从未被 CI 覆盖）。

### 9.5 未覆盖

- **外部入口未验**：只验了本机 `127.0.0.1:18080`；局域网 `http://10.83.40.196:18080/` 与公网 `iot.gxai.site` 走同一 gateway 进程、反代配置未改，但未从外部实际访问。
- **真实用户浏览器的缓存**：index.html 为 `no-cache`、资源名已全换，理论上无残留；未在用户浏览器实测。
- **Playwright e2e 未进 CI**：`gateway-deploy.spec.ts` 需要本机 gateway + rs-iot + Chromium，仍是本地/切换时的手动门禁（用法见文件头）。
- i18n 不在范围（AGENTS.md 待办 #1）。
