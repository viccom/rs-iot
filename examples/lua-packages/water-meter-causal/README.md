# 水表因果校验 `viccom/water-meter-causal`

水表的因果一致性 transform 脚本：累计水量应当是流量的积分；低压、滤网压差过大、关阀仍流
都是因果上不该出现的状态，对应泄漏、堵塞、旁通/阀门故障。

## 物理模型

- 累计水量：`V += flow_rate · dt / 3600`（m³，kv 持久，重启续算）
- 压差：`dp = inlet_press − outlet_press`
- 偏差：`drift = |(基准 + V) − total_volume| / |total_volume| × 100`

## 输入点（设备需绑定）

`flow_rate`（必填）、`total_volume pressure inlet_press outlet_press valve_status`（可选）。

## 派生点

| tag | 含义 |
|---|---|
| `cx_total_m3` | 因果累计水量（m³） |
| `cx_drift_pct` | 积分水量与表读数偏差（%） |
| `cx_dp` | 进出口压差 |

## 告警（key = `<devid>.cx_<name>`）

告警经 `ctx:fire_event(key, level, message, devid)` 报出（V2G-G8）——第 4 参 `devid` 让告警携带**设备维度**，设备卡片据此聚合告警数；宿主校验 `devid` 属本实例绑定设备（不在则拒）。

| key | level | 条件 |
|---|---|---|
| `cx_volume_drift` | warn | 水量偏差 > `drift_pct` 持续 `confirm_s` |
| `cx_low_pressure` | warn | `pressure < p_min` 持续 `confirm_s` |
| `cx_filter_blockage` | info | `dp > dp_max` 持续 `confirm_s` |
| `cx_flow_when_closed` | error | 关阀且 `flow_rate > flow_floor`（立即） |

## 参数

| 参数 | 默认 | 说明 |
|---|---|---|
| `period` | 5 | 计算周期秒 |
| `confirm_s` | 15 | 模拟量告警确认持续秒 |
| `drift_pct` | 5 | 水量一致性允许偏差 % |
| `p_min` | 0.28 | 供水压力下限（MPa） |
| `dp_max` | 0.15 | 进出口压差上限（MPa） |
| `flow_floor` | 0.05 | 关阀仍流判定流量下限（m³/h） |

参数优先级：实例 `app_config.params`（`ctx:cfg`，含 manifest 默认值）> kv `cfg_<devid>_<name>` > kv `cfg_<name>` > 默认值（旧宿主无 `ctx:cfg` 时自动回退 kv）。

## 使用

新建 `luaTransform` 实例，`script` 填 `viccom__water-meter-causal`，`period` 填 5，绑定水表设备（如 `dev_wm1/2/3`）。
