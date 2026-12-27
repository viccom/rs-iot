# P0 分期实施计划：信任域 / 参数注入 / 发布能力校验

> **状态**：implemented（2026-12-24，P0.1–P0.4 完成；Hub 已部署能力校验、示例 1.1.0 已发布并 sync）
> **实施**：2026-12-24 P0.1–P0.4 完成（rs-iot 提交 `cd42b83`、`2fa8cbf`；iot-script-hub 提交 `f046392`）；同日 Hub 线上部署并发布示例 1.1.0
> **代码**：`src/config.rs`、`src/plugin/lua_core/manage.rs`、`src/plugin/lua_core/packages/`、`src/plugin/builtin/`、`tools/lua-pkg-smoke.sh`
> **测试**：`cargo test --lib --features lua-http`（885 passed）、`tests/lua_packages_e2e.rs`、`tools/lua-pkg-smoke.sh` 实跑
> **依据**：[ADR 2026-12-24-lua-package-p0-trust-params](../decisions/2026-12-24-lua-package-p0-trust-params.md)
> **范围**：rs-iot + iot-script-hub；不改 DMP；不推送远端。

## 阶段与验收

### P0.1 信任域绑定（rs-iot）
- [x] `Config` 增 `lua_package_catalog_trust: Vec<CatalogTrust{url,keys,publishers}>`
- [x] `manage::catalog_verify_keys`：URL 归一化、精确匹配、命中不合并全局、未命中回退+warning
- [x] `SyncRequest.allowed_publishers` + sync 目标 publisher 校验（`publisher_not_allowed`）
- [x] 单测：归一化/匹配/回退/重复条目/白名单；`sync` 既有测试适配
- 验收：trust 命中时仅用该条目 key；publisher 不在白名单时整次 sync 拒绝且不落盘。

### P0.2 参数运行期注入（rs-iot）
- [x] `packages/manifest.rs`：`ParamSpec` 解析（name/type/required/default/enum/min/max）
- [x] `packages/params.rs`：默认值合并、类型/范围/必填/未知键校验；按 sidecar 是否托管分流
- [x] `ApiCtx.params` + `ctx:cfg(name)` / `ctx:params()`（三角色统一注册）
- [x] 三壳 `app_config.params` 解析 + 实例启动期校验（失败即不启动）
- [x] 单测：resolve 全分支、API 读写、transform 配置解析（实例级拒启走壳层 fail-fast，联调验证）
- 验收：`app_config.params` 覆盖 manifest 默认；`ctx:cfg` 返回正确类型；非法参数点名报错。

### P0.3 能力校验与冒烟门禁（Hub + rs-iot）
- [x] Hub：`domain/capability.rs` 扫描 `ctx:*`/`ctx.*`（剥注释/字符串）+ 角色矩阵 + feature 门
- [x] Hub：上传路径接入，新增错误码 `capability_mismatch`；单测正反例
- [x] rs-iot：`POST /api/v1/lua/packages/import?dry_run=true` 只校验不落盘 + 单测
- [x] `tools/lua-pkg-smoke.sh` + just 目标：构建示例包 → dry-run → 失败阻断（待升级后真跑）
- 验收：transform 包调 `ctx:param` 上传即拒；示例包 dry-run 全绿；坏包被门禁拦下。

### P0.4 文档与示例收口
- [x] `lua-script-guide.md` 增 `ctx:cfg/ctx:params`；manifest 文档补能力校验与参数语义
- [x] 示例包改用 `ctx:cfg`（保留 kv 回退）并补 README
- [x] 重新构建/冒烟（示例包 1.1.0，本地 dry-run 通过；**未发布**到公网 Hub）
- 验收：文档与实现一致，示例包 dry-run 通过。

## 风险与回滚

- 所有改动向后兼容；trust 条目与 `app_config.params` 均为 opt-in。
- 回滚：删除 trust 条目恢复全局 key；删除 `app_config.params` 恢复旧行为；Hub 能力校验可配置降级（见实现）。

## 验证记录（2026-12-24）

- 单测：rs-iot `cargo test --lib --features lua-http` 885 passed；`check_layers.py` / `check_docs.py` OK；
  Hub `cargo test --lib` 44 passed + `api_e2e/security_e2e/manifest_contract` 全过；`cargo fmt --check` 两侧通过。
- 信任域：warden 配置加入 `[[lua_package_catalog_trust]]`（url/keys/publishers=["viccom"]）后，
  `sync` dry-run 仍成功且 `warnings=[]`（命中专用条目）；临时把 publishers 改为 `["other"]` 后，
  `sync` 返回 `publisher_not_allowed` 且不落盘；恢复后正常。
- 冒烟：`RSIOT_TOKEN=… bash tools/lua-pkg-smoke.sh` 对 1.1.0 三个包 `import?dry_run=true` 全 OK。
- 参数：临时探针包 `viccom/params-probe`（manifest 默认 threshold=0.5、mode=fast）安装后，
  实例 `app_config.params={"threshold":0.9}` → 派生点 `probe_threshold=0.9`、`probe_mode=fast`；
  改为 `{"nope":1}` 后实例 `state=failed`，日志 `未知参数 nope（manifest 未声明）`。
- 上线：2026-12-24 22:51 部署 Hub 新二进制（备份 `backup/iot-script-hub.20261224-225153`）；
  线上验证坏包（transform 调 `ctx:param`）返回 400 `capability_mismatch`；发布示例 1.1.0；
  rs-iot `sync mode=latest` 1.0.1→1.1.0 `reloaded=3`，`app_config.params={"pf_min":0.99}` 触发 3 条 `cx_pf_low`，恢复后清除。
- 遗留：热加载不重算实例参数（升级后新 manifest 参数需重启实例，P1）；脚本内存态 `active` 在实例重启后丢失，
  重启前已报、重启后条件不再成立的告警不会自动 clear（需脚本 `on_init` 清理或 `DELETE /api/v1/alarms` 兜底，P1）。
