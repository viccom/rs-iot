# 因果模型示例包（luapkg）

三类典型表计的「因果一致性」transform 脚本，源同步自 `simulator-v2/types/*/default.lua`
的设备因果模型，用于演示 **脚本编写 → 打包 → 发布 Hub → rs-iot sync 验签 → 托管运行** 全链路。

| 包 | 物理因果 | 主要告警 |
|---|---|---|
| `power-meter-causal` | `P = ΣU·I·PF`，`E = ∫P dt` | 功率不一致、电能漂移、三相不平衡、低 PF、频率偏差 |
| `water-meter-causal` | `V = ∫flow dt` | 水量漂移、低压、滤网压差、关阀仍流 |
| `gas-meter-causal` | `V = ∫(valve_open ? flow : 0) dt` | 气量漂移、关阀仍流、超压、表故障、温度越限、低电量 |

## 目录

- `<pkg>/manifest.json`：luapkg manifest v1（Hub 严格校验）
- `<pkg>/main.lua`：`@role transform` 脚本
- `<pkg>/README.md`：模型、派生点、告警与参数说明

## 打包

```bash
python3 examples/build-luapkg.py          # 全部
python3 examples/build-luapkg.py examples/lua-packages/power-meter-causal
# 产出 examples/lua-packages/dist/<publisher>__<name>-<version>.luapkg
```

条目固定 0644 权限与时间戳；Hub 要求同 `id@version` 内容不可变，改脚本必须升版本号。

## 发布到 Hub

```bash
curl -X POST -H "Authorization: Bearer $HUB_TOKEN" -H 'Content-Type: application/json' \
  -d '{"publisher_id":"viccom","name":"Viccom","verified":true}' \
  https://luascr.px.metme.top/api/v1/publishers
curl -X POST -H "Authorization: Bearer $HUB_TOKEN" \
  -H 'Content-Type: application/vnd.iot.luapkg' \
  --data-binary @examples/lua-packages/dist/viccom__power-meter-causal-1.0.1.luapkg \
  https://luascr.px.metme.top/api/v1/packages/viccom/power-meter-causal/versions
curl -X POST -H "Authorization: Bearer $HUB_TOKEN" \
  https://luascr.px.metme.top/api/v1/packages/viccom/power-meter-causal/versions/1.0.1/submit
curl -X POST -H "Authorization: Bearer $HUB_TOKEN" \
  https://luascr.px.metme.top/api/v1/packages/viccom/power-meter-causal/versions/1.0.1/publish
```

## rs-iot 侧

配置（`lua_package_catalog_url` 必须带 `/catalog`，根路径是 UI SPA）：

```toml
lua_package_catalog_url = "https://luascr.px.metme.top/catalog"
lua_package_verify_keys = ["<hub 签名公钥 hex>"]
```

```bash
# 先 dry-run 验签，再真装；已装包升级用 mode=latest
curl -X POST -H "Authorization: Bearer $JWT" -H 'Content-Type: application/json' \
  -d '{"dry_run":true,"mode":"pin","packages":["viccom/power-meter-causal@1.0.1"]}' \
  http://127.0.0.1:20000/api/v1/lua/packages/sync
```

实例：`luaTransform`，`app_config.script` 填安装名（如 `viccom__power-meter-causal`），
`period` 与脚本 `cfg_period` 一致，绑定目标设备。

## 参数

P0 起参数走实例 `app_config.params`（宿主按 manifest 默认值合并并校验，脚本经 `ctx:cfg(name)` 读取）：

```json
{"script":"viccom__power-meter-causal","period":5,"params":{"mismatch_pct":10}}
```

优先级：`app_config.params`（`ctx:cfg`）> kv `cfg_<devid>_<name>`（按设备）> kv `cfg_<name>`
（全局）> 默认值；旧宿主无 `ctx:cfg` 时脚本自动回退 kv。kv 存于 lux `luakv:<inst_id>`。
