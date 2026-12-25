# ADR：luapkg 信任域绑定、参数运行期注入与发布能力校验（P0）

> **状态**：implemented（2026-12-24，用户批准 P0 方向：先出 ADR 与分期计划，再实现）
> **日期**：2026-12-24
> **实施**：2026-12-24 P0.1 信任域绑定、P0.2 参数运行期注入、P0.3 冒烟 dry-run 落地；Hub 上传期能力校验在 iot-script-hub 落地
> **代码**：`src/config.rs`、`src/plugin/lua_core/manage.rs`、`src/plugin/lua_core/packages/{manifest,params,sync,install}.rs`、`src/plugin/lua_core/api/mod.rs`、三壳配置/装配、`tools/lua-pkg-smoke.sh`
> **测试**：`cargo test --lib --features lua-http`（885 passed）+ `tests/lua_packages_e2e.rs`；iot-script-hub 的 capability 单测与上传安全集成测试
> **遗留**：热加载不重算实例参数（新 manifest 参数需重启实例）；脚本告警内存态重启后不自动 clear（P1）
> **关联**：[P2 消费端设计](../designs/2026-12-24-lua-package-consumer-p2.md)、[P0 分期计划](../designs/2026-12-24-lua-package-p0-plan.md)、iot-script-hub `docs/decisions/2026-12-24-upload-capability-check.md`、`docs/designs/2026-12-24-luapkg-manifest-v1.md`

## 1. 背景（全流程实测结论）

三类表计因果包（电表/水表/燃气表）真实联调后，暴露三个 P0 级设计缺口：

1. **信任域过宽**：`lua_package_verify_keys` 是全局公钥集，且与内置官方钥合并（`src/plugin/lua_core/manage.rs`）。
   任何受信 key 可签任意 catalog、任意 `publisher/name`（含 `official/*`）。多 Hub 或自建 Hub 场景下，
   一个 key 泄露/被滥用即可冒充官方包。
2. **manifest `params` 只展示不生效**：rs-iot 消费端从未读取 `manifest.params`；transform 角色无模型快照，
   宿主不注册 `ctx:param`。商店里声明的参数在 rs-iot 侧没有对应配置入口，脚本只能自造 kv 约定。
   本次 1.0.0 包正是因此调用了 nil 方法。
3. **发布前无能力校验**：Hub 只做 ZIP/语法/清单校验，发现不了“transform 角色调用了 collector-only API”。
   本次 1.0.0 因此被发布到公网目录，随后 yank 并以 1.0.1 取代。

## 2. 决策

### D1 按目录源绑定验签公钥（rs-iot）

新增配置（数组，缺省空）：

```toml
[[lua_package_catalog_trust]]
url = "https://luascr.px.metme.top/catalog"
keys = ["<32B ed25519 公钥 hex>"]
publishers = ["viccom"]        # 可选；空/省略 = 该目录可发布任意 publisher
```

解析与优先级：

- `url` 归一化后**精确匹配** sync 的 `catalog_url`（去尾斜杠；scheme/host 小写，路径保留大小写）。
- 命中 trust 条目 → 只用该条目的 `keys`（**不合并**全局/官方钥）；`publishers` 非空时，sync 目标包的
  publisher 必须在白名单内，否则整次 sync 拒绝（`publisher_not_allowed`）。
- 未命中 → 回退现有全局 `lua_package_verify_keys` + 内置官方钥（向后兼容），返回 warning
  “catalog 未绑定专用公钥，使用全局信任集”。
- 同一 `url` 重复条目 → 配置错误（启动/同步即报）。
- 保留全局 `lua_package_verify_keys` 不删除（旧配置零迁移）；新部署应使用 trust 条目。

威胁改进：
- 自建 Hub 的 key 不能用于官方目录（无对应 trust 条目且官方 key 不匹配）。
- 自建 Hub 的 key 即使被配置，也只能签它自己的 `url`，且只能发布白名单内的 publisher。

### D2 参数运行期注入（rs-iot）

- 实例 `app_config.params`（JSON 对象）承载参数值；三壳（luaClient/luaTransform/luaNorth）统一解析。
- 生效值 = `manifest.params[].default` ← `app_config.params`（后者覆盖）。
- 托管包（存在 `.package.json` sidecar）在**实例启动时**按 manifest 校验：
  未知参数名、类型不符、`required` 缺失、`min`/`max`/`enum` 越界 → 启动失败（warn + 实例不运行），
  不静默降级。本地脚本（无 sidecar）不做 manifest 校验，`app_config.params` 原样注入。
  热加载复用启动期生效参数；升级后新 manifest 若新增/变更参数，需重启实例生效（P1 可改热刷新）。
- 运行期 API（三角色统一注册）：
  - `ctx:cfg(name) -> number|string|boolean|nil`：取生效参数（已含默认值）。
  - `ctx:params() -> table`：全部生效参数。
- 既有 `ctx:param(devid, name)` 不变（Collector 设备实例化参数，语义不同）。
- `manifest.params` 仍是平台权威声明；`main.lua` 的 `@param` 仅编辑器提示。

兼容性：无 `app_config.params` 的旧实例行为不变（`ctx:cfg` 返回 manifest 默认值或 nil）；本地脚本零迁移。

### D3 发布前能力校验与冒烟门禁（Hub + rs-iot）

- **Hub 静态扫描**（上传时）：读取包内 `main.lua`，剥离注释与字符串后扫描 `ctx:<method>` / `ctx.<method>`，
  与 `runtime.roles` 的角色能力矩阵比对：
  - 未知方法 → `capability_mismatch`；
  - 方法在其声明的任何角色中均不可用 → `capability_mismatch`（多角色取并集）；
  - `http_get`/`http_post` 要求 `runtime.features` 含 `lua-http`；
  - 扫描是尽力而为：动态拼接/`ctx["x"]` 不识别，宿主运行时仍是最终边界。
- 矩阵 v1（与 rs-iot `api::register` 对齐）：
  - 通用：`set_value set_values get_value get_device list_devices kv_set kv_get secret_get log_info log_warn log_err log_debug now time fire_event clear_event cfg params`
  - `collector` 追加：`request transport send_command param devices tags http_get http_post`
  - `mqtt-north` 追加：`send_command http_get http_post`
  - `transform`：仅通用（无 `request/transport/send_command/http_*/param/devices/tags`）
- **rs-iot 冒烟门禁**：`POST /api/v1/lua/packages/import?dry_run=true` 执行完整归档/清单/能力预检但不落盘；
  `tools/lua-pkg-smoke.sh`（+ just 目标）构建示例包并逐个 dry-run，失败即阻断发布。

## 3. 备选方案与否决理由

| 方案 | 否决理由 |
|---|---|
| 只保留全局公钥 + 文档警告 | 本次问题就是全局信任导致的越权；警告不能阻止冒充 |
| 发布者签名（每 publisher 独立 key） | V1 明确非目标（ADR 服务边界）；需要发布者密钥托管/轮换，超出 P0 |
| 参数走环境变量 / 仅 kv | 商店展示与运行期脱节；kv key 约定不可发现、不可校验 |
| Hub 执行 Lua 做能力探测 | 违反“Hub 不执行包代码”的安全边界（沙箱/资源风险） |
| 只靠 rs-iot 安装预检 | 坏包仍会进入公网目录并被其他用户看到/下载 |

## 4. 后果与兼容性

- **兼容**：旧配置（全局 key + `lua_package_catalog_url`）继续工作；旧实例（无 `app_config.params`）行为不变；
  本地脚本不受 manifest 校验约束。
- **行为变化**：trust 条目命中时不再合并全局 key；`app_config.params` 非法时实例启动失败（此前被忽略）；
  Hub 会拒绝此前可上传的“角色能力不匹配”包（预期收紧）。
- **风险**：Hub 静态扫描可能与 rs-iot 能力矩阵漂移——两侧各自维护矩阵并用契约测试锁定；
  方法名以 rs-iot `capability.rs` 卡片为单一事实源，Hub 文档注明同步义务。
- **未覆盖**：`ctx["method"]` 等动态访问、`require` 间接调用；靠宿主运行时兜底。发布者级密码学身份不在 P0。

## 5. 验收

- 单测覆盖：URL 归一化/trust 匹配/回退、publisher 白名单、参数默认值/类型/范围/未知键、能力扫描（注释/字符串/多角色）。
- 真实链路：rs-iot 配 trust 条目后 sync 仍成功；配错的 publisher 被拒；transform 包调 `ctx:param` 在 Hub 上传阶段即被拒。
- 参数：实例 `app_config.params` 覆盖默认值，脚本 `ctx:cfg` 读到；非法参数实例不启动并给出点名错误。
