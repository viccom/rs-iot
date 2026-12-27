# 电表因果校验（三相）`viccom/power-meter-causal`

三相电表的因果一致性 transform 脚本：把电压、电流、功率因数按物理关系推算功率并积分电能，
再与电表自身上报的功率、电能读数比对，用来发现计量链路里的因果矛盾（CT/PT 变比错、接线错、
表计故障、通讯映射错）。

## 物理模型

- 功率：`P = (Ua·Ia + Ub·Ib + Uc·Ic) · PF / 1000`（kW）
- 电能：`E += P · dt / 3600`（kWh，kv 持久，重启续算）
- 三相不平衡度：`max(|Ux − Uavg|) / Uavg × 100`（%）

## 输入点（设备需绑定）

`ua ub uc ia ib ic`（必填）、`active_power energy_total power_factor frequency`（可选，缺则跳过对应校验）。
值全为字符串，脚本内 `tonumber`。

## 派生点

| tag | 含义 |
|---|---|
| `cx_p_kw` | 因果推算功率（kW） |
| `cx_energy_kwh` | 因果累计电能（kWh） |
| `cx_p_dev_pct` | 推算功率与上报有功功率偏差（%） |
| `cx_energy_dev_pct` | 积分电能与表读数偏差（%） |
| `cx_v_unbal_pct` | 三相电压不平衡度（%） |

## 告警（key = `<devid>.cx_<name>`）

告警经 `ctx:fire_event(key, level, message, devid)` 报出（V2G-G8）——第 4 参 `devid` 让告警携带**设备维度**，设备卡片据此聚合告警数；宿主校验 `devid` 属本实例绑定设备（不在则拒）。

| key | level | 条件 |
|---|---|---|
| `cx_power_mismatch` | warn | 功率偏差 > `mismatch_pct` 持续 `confirm_s` |
| `cx_energy_drift` | warn | 电能偏差 > `drift_pct` 持续 `confirm_s` |
| `cx_voltage_unbalance` | warn | 不平衡度 > `unbalance_pct` 持续 `confirm_s` |
| `cx_pf_low` | warn | PF < `pf_min` 持续 `confirm_s` |
| `cx_freq_dev` | warn | 频率偏差 > `freq_tol` 持续 `confirm_s` |

模拟量告警带回差确认，回落即自动清除；表读数回绕/换表时自动重设基准。

## 参数

| 参数 | 默认 | 说明 |
|---|---|---|
| `period` | 5 | 计算周期秒，应与实例 `app_config.period` 一致 |
| `confirm_s` | 15 | 模拟量告警确认持续秒 |
| `mismatch_pct` | 15 | 功率一致性允许偏差 % |
| `drift_pct` | 5 | 电能一致性允许偏差 % |
| `unbalance_pct` | 5 | 三相不平衡度阈值 % |
| `pf_min` | 0.9 | 功率因数下限 |
| `freq_nominal` | 50 | 额定频率 Hz |
| `freq_tol` | 1 | 频率允许偏差 Hz |

参数优先级：实例 `app_config.params`（`ctx:cfg`，含 manifest 默认值）> kv `cfg_<devid>_<name>` > kv `cfg_<name>` > 默认值（旧宿主无 `ctx:cfg` 时自动回退 kv）。

## 使用

1. 在 Hub 安装本包（`viccom/power-meter-causal`），rs-iot 中安装名为 `viccom__power-meter-causal`。
2. 新建 `luaTransform` 实例，`script` 填安装名，`period` 填 5，绑定电表设备（如 `dev_em1/2/3`）。
3. 观察设备实时数据中的 `cx_*` 点与 `/api/v1/alarms`。

> 说明：`mismatch_pct` 默认 15% 是为演示数据集（`active_power` 是独立正弦信号，与 U·I·PF 并非同一物理模型）
> 留出的余量；真实表计可下调到 5%。
