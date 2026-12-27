# 前端 v2 阶段 B 切换预案（AUV2-CLOSE-2）

> **状态**：活文档（切换预案，待用户指令执行；2026-12-27）
> **范围**：rs-iot 管理台前端从 v1（`frontend/dist`）切换到 v2（`frontend-v2/dist`）；**不包含** i18n，不修改 v1 功能代码。
> **当前裁决**：v1 可以归档；v2 切换等用户明确指令。本预案只完成准备与演练清单，**尚未执行切换、尚未移动/删除 v1**。
> **关联**：[AUV2 实现计划](../designs/2026-12-26-admin-ui-v2-implementation-plan.md) §11 D-04、[审查修复单](../designs/2026-12-27-frontend-v2-review-fix-list.md)、[前端设计标准](../designs/2026-12-24-frontend-design-system.md)

## 1. 当前事实（2026-12-27）

| 项 | 事实 |
|---|---|
| 管理台 `/` | 由 `rsiot-gateway:18080` 提供，编译期 rust-embed 嵌入 **v1** `frontend/dist`：`crates/rsiot-gateway/src/static_assets.rs:24` |
| v2 | 独立工程 `frontend-v2/`；构建产物 `frontend-v2/dist`（当前 244 单测 / 82 e2e / vue-tsc / build 全绿）；dev 入口 `http://192.168.123.1:5280` |
| HMI | `/hmi` 由独立 `hmi_dist` 提供，与管理台静态源分离；切换管理台不应影响 `/hmi` |
| gateway 部署 | warden 服务 `rsiot-gateway`，当前二进制 `bin-backup/rsiot-gateway/20261124-e3ac844/rsiot-gateway`，配置 `gateway.toml` |
| v1 回退备份 | `bin-backup/frontend-v1/20261227/frontend-dist.tar.gz`（2.1 MB）+ `SHA256SUMS` + `buildinfo.txt`；`frontend/dist/index.html` sha256 `e3ea886d…bca03` |
| v1 源码 | 仍在 `frontend/`；最后一次 v1 相关提交 `eb57f9d`；**未移动、未删除** |

### CLOSE-1 已完成（2026-12-27）

- 文档回写：AUV2 计划测试数/真实后端冒烟描述/DMP 型号现状；审查单测试数同步。
- 日志窗口：系统日志快照拉满后端 ring 容量 2000（`SyslogsView`），前端保留 2000、页面渲染最近 500、导出全部匹配；实例详情日志快照 1000、渲染最近 500。
- 市场 B 级裁决：`引用最多` 无目录引用计数字段，当前 UI 不提供该排序；`已转本地` 无可靠判据（clone 目标名可自定义、安装清单无 origin 标记），当前状态集不暴露。两项待 Hub/DMP 契约补字段后再实现，不以猜测数据冒充。
- v1 归档准备：完成 dist 回退备份、源码提交与 gateway 依赖盘点；**未执行归档**。

## 2. 目标与验收

切换后必须同时满足：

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

## 4. 前置条件（执行前逐项确认）

- [ ] 用户明确下达“执行 v2 切换”指令。
- [ ] `frontend-v2`：`npx vitest run`、`npx vue-tsc --noEmit`、`npm run build`、`npx playwright test` 全绿。
- [ ] 记录 v2 `index.html`/关键 asset hash；记录 v1 备份 sha256。
- [ ] 备份当前 gateway：二进制、`gateway.toml`、warden 服务配置（GET `/services/rsiot-gateway/config`）。
- [ ] 确认 `/hmi` 的 `hmi_dist` 路径与gateway 配置未变；确认 1Panel 反代/证书无需调整。
- [ ] 确认维护窗口与回退决策人；切换期间管理台短暂不可用需可接受。
- [ ] 磁盘空间足够（gateway release 构建约数百 MB 临时占用）。

## 5. 执行步骤（待指令，勿提前执行）

### 5.1 构建与备份

```bash
cd /home/ncpe/iot-git/rs-iot
# 1) 前端 v2 门禁
cd frontend-v2 && npx vitest run && npx vue-tsc --noEmit && npm run build && npx playwright test; cd ..
# 2) 方案 A：改 embed 路径（仅切换时执行）
#    crates/rsiot-gateway/src/static_assets.rs: #[folder = "../../frontend-v2/dist"]
# 3) 强制 rust-embed 重编并构建 gateway
touch crates/rsiot-gateway/src/static_assets.rs
cargo build --release -p rsiot-gateway --locked -j 2
V=$(date +%Y%m%d)-$(git rev-parse --short HEAD)
mkdir -p /home/ncpe/iot-git/bin-backup/rsiot-gateway/$V
cp target/release/rsiot-gateway /home/ncpe/iot-git/bin-backup/rsiot-gateway/$V/rsiot-gateway
# 4) 记录构建信息（提交、命令、toolchain、v2 index hash）
```

### 5.2 部署 gateway

```bash
# 先 GET 备份现有服务配置，再只改 command，PUT 全量，最后 restart
B=http://127.0.0.1:8791/api/v1
TOKEN=$(sed -n 's/^auth_token = "\(.*\)"/\1/p' /home/ncpe/iot-git/warden/config/services.toml)
curl -s -H "Authorization: Bearer $TOKEN" $B/services/rsiot-gateway/config > /tmp/gw-before.json
# 编辑 command 指向新 bin-backup 路径
curl -s -X PUT -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  --data-binary @/tmp/gw-after.json $B/services/rsiot-gateway
curl -s -X POST -H "Authorization: Bearer $TOKEN" $B/services/rsiot-gateway/restart
```

### 5.3 验收

- `curl -s http://127.0.0.1:18080/ | grep -o '<title>[^<]*'`；比对 v2 `index.html` hash/资源名。
- 浏览器：登录、总览/实例/数据/告警/控制/模型/脚本和包/市场/日志/集成/配置/设计规范逐页无 pageerror；深色切换；≤880px。
- `/hmi/` 打开正常；`/api/v1/sysstatus`、`/api/v1/events` 正常。
- 旧路由 `/dashboard` `/telemetry` `/collectors` `/lua` `/diagnostics` 重定向正确。
- 验收记录写入本文档“实施记录”。

### 5.4 v1 归档（切换验收后）

建议 `git mv frontend frontend-v1`（保留历史、目录语义清晰），同步更新 `AGENTS.md` / 根 `README.md` 中 v1 开发命令与 rust-embed 说明；确认无构建/脚本依赖 `frontend/` 后再提交。v1 dist 回退备份保留在 `bin-backup/frontend-v1/20261227/`。若选择删除而非改名，先确认旧 gateway 二进制 + dist 备份足以回退。

## 6. 回滚

1. 停止/回退 gateway：把 warden `command` 改回旧二进制 `bin-backup/rsiot-gateway/20261124-e3ac844/rsiot-gateway`，restart。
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

## 8. 归档准备记录（CLOSE-1）

- v1 dist 备份：`/home/ncpe/iot-git/bin-backup/frontend-v1/20261227/frontend-dist.tar.gz`（sha256 `51a145e6…ec3d`）。
- v1 `index.html`：sha256 `e3ea886d223c96936039755e2cd219e69124fc5cdb1d79a172833fb01c8bca03`。
- v1 源码最后提交：`eb57f9d21184ebb413749e3f27aa5ab674ae0887`；目录 `frontend/` 未移动。
- gateway 依赖：`crates/rsiot-gateway/src/static_assets.rs` 编译期嵌入 `frontend/dist`；`/hmi` 使用独立 `hmi_dist`。
- 结论：切换前不再移动 v1；执行切换时按 §5–§6 操作。
