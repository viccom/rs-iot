# rs-iot Lua 托管包消费端（P2）

> **状态**：implemented（P2 消费端闭环 + 真实 iot-script-hub HTTP 联调通过；实例角色运行时校验见遗留）
> **日期**：2026-12-24
> **实施**：2026-12-24 新增 `lua_core::packages` 子系统、7 个 REST 端点、只读闸与配置键；真实 Hub 联调完成 1.0.0 安装、只读闸、回滚、引用守卫、1.0.1 升级与关联实例 reload
> **代码**：`src/plugin/lua_core/packages/`（`manifest.rs`/`archive.rs`/`sidecar.rs`/`install.rs`/`ops.rs`/`query.rs`/`index.rs`/`bundle.rs`/`signature.rs`/`sync.rs`）、`src/plugin/lua_core/manage.rs`、`src/plugin/lua_core/reload.rs`、`src/api/routes_lua.rs`、`src/api/routes_lua_packages.rs`、`src/api/mod.rs`、`src/config.rs`
> **测试**：`src/plugin/lua_core/packages/**` 内 38 单测；`tests/lua_packages_e2e.rs` 2 集成用例（导入/查询/只读闸/回滚/引用守卫/detach + 签名目录 sync/capabilities）；真实 Hub 联调记录见 §七
> **遗留**：`role_not_applicable` 的实例级运行时强制（当前无 per-instance 安装端点，只在宿主能力预检校验 roles）；生产部署环境联调
> **关联**：iot-script-hub API 草案 `../iot-script-hub/docs/designs/2026-12-24-script-hub-api-draft.md`、luapkg manifest v1 `../iot-script-hub/docs/designs/2026-12-24-luapkg-manifest-v1.md`、服务边界 ADR `../iot-script-hub/docs/decisions/2026-12-24-script-hub-service-boundary.md`（以上三条为工作区同级跨仓引用，按规范以行内代码标注、不做 Markdown 链接——CI 只检出本仓）、[Lua 脚本系统演进](2026-08-18-lua-script-system-evolution-design.md)

**Goal:** rs-iot 能消费 iot-script-hub 的 `.luapkg`（在线签名目录 / 离线单包 / 离线 bundle），同时保留本地脚本的编写与运行；平台托管包只读，detach 后回到本地资产。

**Architecture:** 新模块 `plugin::lua_core::packages` 只做宿主侧包管理；REST 经 `lua_core::manage` 稳定缝调用。安装物化到 `scripts/<install_name>/`，sidecar `.package.json` 是权威元数据；缓存与回滚在 `scripts/_packages/`；所有写操作由进程内单一互斥串行化。

---

## 一、边界与裁决

| # | 裁决 | 理由 |
|---|---|---|
| D1 | Hub 是目录与签名分发中心，rs-iot 是安装/执行/回滚权威 | Hub 不执行 Lua，离线边缘必须独立可用 |
| D2 | 托管包只读；`save_script`/`rollback_script` 命中 sidecar 返回 409 `package_managed` | 本地修改会让“已安装版本”失去意义；detach 是显式转换 |
| D3 | `install_name = publisher__name`，目录形态 `scripts/<install_name>/` | 与既有脚本加载路径完全兼容，旧二进制仍能读取 |
| D4 | sidecar 记录文件哈希；内容/新增文件偏离即 `modified` | 升级默认不覆盖用户改动，`overwrite_modified` 才覆盖并快照 |
| D5 | pin 是默认策略；latest 只升不降，显式 `@version` 才允许指定/降级 | 现场版本不被隐式改变 |
| D6 | 目录验签公钥与 stdlib 公钥隔离；自建 Hub 用配置注入信任锚 | 两个分发面轮换节奏不同，不能混用信任链 |
| D7 | 消费端宽容、Hub 严格：未知 manifest 字段忽略 | 新增可选字段不锁死旧边缘（manifest v1 §4.9） |

## 二、目录与 sidecar

```text
scripts/
  <install_name>/               # 当前安装；main.lua 可被旧二进制直接加载
    .package.json               # 权威元数据（id/version/source/trust/hashes/files/manifest）
    main.lua
    lib/...
  _packages/<publisher>/<name>/
    <version>.luapkg            # 原始 artifact（回滚素材）
    <version>.json              # 安装时 sidecar 快照
    local-<unix_ts>/            # overwrite_modified 覆盖前的用户改动快照
  _packages.tmp/<install_name>/ # 解包与原子替换临时区
```

保留目录 `_lib` / `_stdlib` / `_packages` / `_packages.tmp` 不参与脚本名扫描与脚本名解析。缓存默认保留当前版本 + 最近 2 个其他版本（`lua_package_cache_versions`，最小 1；当前版本永不淘汰）。

## 三、API 与实现

端点契约以 Hub 仓库 API 草案 §4 为权威，本仓只记录实现落点：

| 端点 | 落点 | 说明 |
|---|---|---|
| `GET /api/v1/lua/capabilities` | `query::capabilities` | 版本/API 区间/stdlib/features/roles/permissions/builtin modules |
| `GET /api/v1/lua/packages` | `query::list` | sidecar 扫描 + `modified` + `referenced_by` |
| `GET /api/v1/lua/packages/{install_name}` | `query::detail` | manifest 原文、文件哈希、关联实例 |
| `POST /api/v1/lua/packages/sync` | `sync::sync_packages`（`lua-http`） | `index.json?channel=` + `.sig` → 验签 → 预检 → 下载 artifact（sha256 + manifest sha256）→ 安装 |
| `POST /api/v1/lua/packages/import` | `routes_lua_packages::import` | `application/vnd.iot.luapkg` 单包（unsigned）或 `application/vnd.iot.luabundle` 签名 bundle |
| `POST /api/v1/lua/packages/{install_name}/rollback` | `ops::rollback` | 读缓存 → 校验 artifact sha + manifest 身份 → 重装 |
| `POST /api/v1/lua/packages/{install_name}/detach` | `ops::detach` | 删除 sidecar，文件保留为本地脚本 |
| `POST /api/v1/lua/packages/{install_name}/remove` | `ops::remove` | 引用守卫；可选 `purge_cache` |

同步流程：拉索引与签名 → 验签 → `schema==1`/重复 `id@version` 校验 → 目标版本解析（pin/latest/channel）→ 索引级兼容预检 → 冲突与 `modified` 判定 → 下载 artifact 并校验 `artifact_sha256`、manifest 身份与 `manifest_sha256` → 解包安全校验 → 原子替换 → 缓存回收 → 定向 reload。

`manifest_sha256` 与 Hub 同口径：`sha256(canonical_json(manifest))`（对象键字典序、数组保序、无多余空白），**不是** `manifest.json` 原始文件字节哈希。

索引的 `catalog_version`/`generated_at`/`published_at` 是展示性时间字段，消费端按任意 JSON 标量宽容接受（Hub P1 实际输出 unix 秒，草案示例为 RFC3339 字符串），不参与任何内容哈希或版本选择。

`dry_run=true` 只执行到冲突判定，不下载 artifact、不写盘、不 reload；响应用 `would_apply`/`would_fail`（另带 `skipped`）。

## 四、兼容预检

安装前按 manifest v1 §4.4 检查：`runtime.kind=rs-iot-lua`、API 区间与 `[MIN_API_VER,CUR_API_VER]` 相交、`features ⊆ 宿主编译面`、`roles` 非空且 ⊆ 宿主角色、`stdlib` 范围与本地 index 匹配（无 index 仅 warning）、`rs_iot` 范围匹配、`dependencies=[]`。`permissions` 只校验封闭集与 `http → lua-http` 一致性，不在安装期提权。

实例级 `roles ∩ 实例角色` 的 `role_not_applicable` 目前没有 per-instance 安装端点可触发，留待实例启动/绑定阶段加固；本轮不修改三个 Lua 插件的加载路径，避免把包管理风险扩散到运行时。

## 五、配置

| 键 | 默认 | 说明 |
|---|---|---|
| `lua_scripts_root` | `scripts` | 所有 Lua 文件端点/包管理器共用根；覆盖时实例 `app_config.scripts_root` 应保持一致 |
| `lua_package_catalog_url` | 空 | sync 的默认目录基址 |
| `lua_package_catalog_token` | 空 | 目录 Bearer token；`/api/v1/config` 已脱敏 |
| `lua_package_verify_keys` | `[]` | 自建 Hub 的 ed25519 公钥 hex（32B）；与内置官方钥合并 |
| `lua_package_cache_versions` | `3` | 每包缓存保留版本数（当前版本始终保留） |

## 六、安全与失败处置

- ZIP：拒绝加密、符号链接/非普通文件、路径穿越、盘符冒号、Windows 保留设备名、重复路径（大小写归一）、非白名单扩展名、压缩包 >5MiB/解压 >20MiB/单文件 >2MiB/条目 >256。
- 验签：裸 64 字节 ed25519，容忍末尾 LF/CRLF；任一配置/内置公钥通过即信任；无公钥直接 `signature_invalid`。
- 写盘：先解包到 `_packages.tmp`，再两步 rename 原子替换；失败恢复旧目录。缓存先于替换落盘，回滚有素材。
- 并发：`sync`/`import`/`rollback`/`detach`/`remove` 的每个写操作经同一进程内互斥；单包失败不影响其他包，但已开始替换的单包必须回滚。
- 只读闸：托管包保存/版本回滚返回 409 `package_managed`；`remove` 被实例引用返回 409 `referenced` 并附 `referenced_by`。

## 七、测试证据

```bash
cargo test -j 2 --lib packages          # 38 passed
cargo test -j 2 --test lua_packages_e2e # 2 passed
```

覆盖：manifest 未知字段宽容/API/roles/features/stdlib 预检；ZIP 穿越/扩展名/缺入口/重复名；sidecar modified（内容变化/新增文件/versions 忽略）；安装/本地冲突/覆盖快照/缓存保留；索引 schema/重复/哈希/整数或字符串时间戳；canonical `manifest_sha256`；签名通过与篡改；sync dry-run/pin/latest/locally_modified；bundle 验签与篡改；REST 导入/查询/只读闸/回滚/引用守卫/detach；签名目录真实 HTTP sync 与 capabilities。

真实 Hub 联调（2026-12-24，本地 SQLite + 独立签名钥）：

- Hub 上传/提交/发布 `viccom/demo-meter@1.0.0`，rs-iot `sync` 安装成功，sidecar `source=hub`/`trust=signed_catalog`。
- `save_script` 返回 409 `package_managed`；`rollback` 从缓存恢复 1.0.0；实例引用后 `remove` 返回 409 `referenced`。
- 发布 1.0.1 后 `mode=latest` 升级成功（`from=1.0.0,to=1.0.1`），关联 luaClient `reloaded=1`，`vm_restart_count` 增加、`script_version` 切到新哈希，新脚本持续运行无新错误。
- 联调同时修正两处真实契约差异：索引 `generated_at`/`published_at` 为 unix 整数（消费端宽容接受）；Hub `manifest_sha256` 为 canonical JSON 哈希（消费端改用同口径）。

公网 Hub 联调（2026-12-24，`https://luascr.px.metme.top` 生产实例）：

- 发布三类表计因果模型包 `viccom/{power,water,gas}-meter-causal`（transform 角色，源 `examples/lua-packages/`）；
  rs-iot 配置 `lua_package_catalog_url`（须带 `/catalog`，根路径为 UI SPA）与 Hub 签名公钥。
- `sync` dry-run → 真实安装：索引 + 64 字节裸 ed25519 签名验证通过，三个包 `source=hub`/`trust=signed_catalog`。
- 发布 1.0.1 后 `mode=latest` 升级（`from=1.0.0,to=1.0.1`，`reloaded=3`），`script_version` 切换、
  派生点持续更新、告警按 kv 阈值变化正确 fire/clear（`cfg_pf_min` 临时调 0.99 触发 `cx_pf_low`，恢复后清除）。

## 八、遗留与后续

1. ~~生产部署环境的 iot-script-hub 联调~~（2026-12-24 已完成公网 Hub 联调，见 §七）。
2. 实例级角色运行时强制（`role_not_applicable`）与 `roles ∩ 实例角色` 的启动期校验。
3. 商店 UI（P3）与包详情/README 展示；本轮只交付消费端 API。
4. `sync` 索引与签名两次 HTTP 请求之间的发布竞态可加一次重取重试（当前签名不符即 502，本地不变）。
