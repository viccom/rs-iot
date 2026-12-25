# 燃气表因果校验 `viccom/gas-meter-causal`

燃气表的因果一致性 transform 脚本：累计气量应当是有效流量（阀门打开时）的积分，关阀必须冻结；
关阀仍流、超压、表故障码、计量温度越界、低电量都是因果异常。

## 物理模型

- 有效流量：`flow_effective = valve_open ? flow_rate : 0`
- 累计气量：`V += flow_effective · dt / 3600`（m³，kv 持久，重启续算）
- 偏差：`drift = |(基准 + V) − volume_total| / |volume_total| × 100`

## 输入点（设备需绑定）

`flow_rate`（必填）、`valve_status volume_total pressure temp meter_error low_battery`（可选）。

## 派生点

| tag | 含义 |
|---|---|
| `cx_total_m3` | 因果累计气量（m³） |
| `cx_flow_effective` | 参与累计的有效流量（m³/h） |
| `cx_drift_pct` | 积分气量与表读数偏差（%） |

## 告警（key = `<devid>.cx_<name>`）

告警经 `ctx:fire_event(key, level, message, devid)` 报出（V2G-G8）——第 4 参 `devid` 让告警携带**设备维度**，设备卡片据此聚合告警数；宿主校验 `devid` 属本实例绑定设备（不在则拒）。

| key | level | 条件 |
|---|---|---|
| `cx_volume_drift` | warn | 气量偏差 > `drift_pct` 持续 `confirm_s` |
| `cx_flow_when_closed` | error | 关阀且 `flow_rate > flow_floor`（立即） |
| `cx_overpressure` | error | `pressure > p_max` 持续 `confirm_s` |
| `cx_meter_error` | error | `meter_error ≠ 0`（立即） |
| `cx_temp_range` | warn | 温度超出 `[t_min, t_max]` 持续 `confirm_s` |
| `cx_low_battery` | info | `low_battery = true`（立即） |

## 参数

| 参数 | 默认 | 说明 |
|---|---|---|
| `period` | 5 | 计算周期秒 |
| `confirm_s` | 15 | 模拟量告警确认持续秒 |
| `drift_pct` | 5 | 气量一致性允许偏差 % |
| `p_max` | 5 | 超压阈值 |
| `flow_floor` | 0.05 | 关阀仍流判定流量下限（m³/h） |
| `t_min` | -20 | 计量温度下限（°C） |
| `t_max` | 60 | 计量温度上限（°C） |

参数优先级：实例 `app_config.params`（`ctx:cfg`，含 manifest 默认值）> kv `cfg_<devid>_<name>` > kv `cfg_<name>` > 默认值（旧宿主无 `ctx:cfg` 时自动回退 kv）。

## 使用

新建 `luaTransform` 实例，`script` 填 `viccom__gas-meter-causal`，`period` 填 5，绑定燃气表设备（如 `dev_gm1/2`）。
