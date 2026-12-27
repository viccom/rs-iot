-- @role transform
-- @api_ver 1
-- 电表因果模型（三相）：功率由 U·I·PF 推出，电能是功率的积分，电能表读数应与积分一致。
--
-- 来源：simulator-v2 types/power_meter/default.lua（P = U·I·PF/1000，E = ∫P dt），
-- 扩展到三相并增加「因果一致性」校验：
--   cx_p_kw          = (Ua·Ia + Ub·Ib + Uc·Ic) · PF / 1000        —— 因果推算功率
--   cx_energy_kwh    = ∫ cx_p_kw dt（kv 持久，重启不丢）              —— 因果累计电能
--   cx_p_dev_pct     = |cx_p_kw − active_power| / max(active_power, ε) × 100
--   cx_energy_dev_pct= |(基准 + cx_energy) − energy_total| / max(|energy_total|, ε) × 100
--   cx_v_unbal_pct   = 三相电压最大偏差 / 平均 × 100（不平衡度）
-- 告警（key = <devid>.cx_<name>，level 见下）：
--   cx_power_mismatch  warn   功率一致性偏差 > mismatch_pct 持续 confirm_s
--   cx_energy_drift    warn   累计电能与表读数偏差 > drift_pct 持续 confirm_s（表读数回绕/换表自动重设基准）
--   cx_voltage_unbalance warn 三相不平衡度 > unbalance_pct 持续 confirm_s
--   cx_pf_low          warn   PF < pf_min 持续 confirm_s
--   cx_freq_dev        warn   |f − freq_nominal| > freq_tol 持续 confirm_s
-- 数据缺失（任一相 U/I 无值）→ 本周期跳过该设备，不写派生点、不告警。
--
-- 参数优先级：app_config.params（ctx:cfg） > kv cfg_<devid>_<name> > kv cfg_<name> > 默认值。
-- 说明：transform 角色无模型快照，宿主不注册 ctx:param（按角色裁剪），故不用 devreg 参数。
-- @param period number 可选 计算周期秒（实例 app_config.period 应与此一致） 默认5 范围:1-3600
-- @param confirm_s number 可选 模拟量告警确认持续秒 默认15 范围:0-3600
-- @param mismatch_pct number 可选 U·I·PF 与上报有功功率允许偏差% 默认15 范围:1-100
-- @param drift_pct number 可选 累计电能与表读数允许偏差% 默认5 范围:1-100
-- @param unbalance_pct number 可选 三相电压不平衡度告警阈值% 默认5 范围:1-50
-- @param pf_min number 可选 功率因数下限 默认0.9 范围:0.3-1
-- @param freq_nominal number 可选 额定频率Hz 默认50 范围:40-70
-- @param freq_tol number 可选 频率允许偏差Hz 默认1 范围:0.1-5
-- @source market

local function num(v)
  if v == nil then return nil end
  local n = tonumber(v)
  if n == nil or n ~= n then return nil end
  return n
end

-- 参数优先级（P0）：app_config.params（ctx:cfg，含 manifest 默认值）>
-- kv cfg_<devid>_<name> > kv cfg_<name> > 默认值；旧宿主无 ctx.cfg 时自动回退 kv。
local function cfg(devid, name, default)
  if ctx.cfg ~= nil then
    local p = num(ctx:cfg(name))
    if p ~= nil then return p end
  end
  local v = num(ctx:kv_get("cfg_" .. devid .. "_" .. name))
  if v ~= nil then return v end
  v = num(ctx:kv_get("cfg_" .. name))
  if v ~= nil then return v end
  return default
end

-- 告警状态机：模拟量连续越限 confirm_ms 才 fire；回落即 clear（与 limit-alarm 的 ISA-18.2 延时同口径）。
local pending, active = {}, {}

local function evaluate(devid, key, level, bad, message, now, confirm_ms)
  if bad then
    if active[key] then return end
    local since = pending[key]
    if since == nil then
      pending[key] = now
      return
    end
    if now - since >= confirm_ms then
      pending[key] = nil
      active[key] = true
      ctx:fire_event(key, level, message, devid)
    end
  else
    pending[key] = nil
    if active[key] then
      active[key] = nil
      ctx:clear_event(key)
    end
  end
end

local function kv_num(key)
  return num(ctx:kv_get(key))
end

local function round(v, digits)
  local m = 10 ^ digits
  return math.floor(v * m + 0.5) / m
end

function on_init()
  ctx:log_info("power-meter-causal: on_init")
end

function on_timer()
  local now_ms = ctx:now()
  local expected_s = num(ctx:kv_get("cfg_period")) or 5
  for _, dev in ipairs(ctx:list_devices()) do
    local devid = dev.value or dev.label
    local d = ctx:get_device(devid)
    if d ~= nil then
      local ua, ub, uc = num(d.ua), num(d.ub), num(d.uc)
      local ia, ib, ic = num(d.ia), num(d.ib), num(d.ic)
      local pf = num(d.power_factor)
      local p_rep = num(d.active_power)
      local e_rep = num(d.energy_total)
      local freq = num(d.frequency)
      if ua ~= nil and ub ~= nil and uc ~= nil and ia ~= nil and ib ~= nil and ic ~= nil then
        if pf == nil then pf = 1.0 end
        local p_kw = (ua * ia + ub * ib + uc * ic) * pf / 1000.0

        -- 时间步长：首次按 period，之后按实测间隔（钳制，防休眠/暂停后一次性累加过多）
        local last = kv_num("last_ts_" .. devid)
        local dt_s = expected_s
        if last ~= nil and now_ms > last then
          dt_s = (now_ms - last) / 1000.0
          if dt_s > expected_s * 3 then dt_s = expected_s * 3 end
          if dt_s < 0 then dt_s = 0 end
        end
        ctx:kv_set("last_ts_" .. devid, now_ms)

        local energy = kv_num("energy_" .. devid) or 0.0
        energy = energy + p_kw * dt_s / 3600.0
        ctx:kv_set("energy_" .. devid, energy)

        -- 基准：首次运行记录「表读数 − 已积分电能」；表读数回绕/换表（低于基准）时重设
        local base = kv_num("base_total_" .. devid)
        if base == nil or (e_rep ~= nil and e_rep < base) then
          base = (e_rep or 0.0) - energy
          ctx:kv_set("base_total_" .. devid, base)
        end

        local mean_v = (ua + ub + uc) / 3.0
        local max_dev = math.max(math.abs(ua - mean_v), math.abs(ub - mean_v), math.abs(uc - mean_v))
        local unbal = mean_v > 0 and (max_dev / mean_v * 100.0) or 0.0

        local out = {
          cx_p_kw = round(p_kw, 3),
          cx_energy_kwh = round(energy, 3),
          cx_v_unbal_pct = round(unbal, 2),
        }

        local confirm_ms = cfg(devid, "confirm_s", 15) * 1000
        local key_prefix = devid .. ".cx_"

        if p_rep ~= nil and math.abs(p_rep) > 0.01 then
          local dev_pct = math.abs(p_kw - p_rep) / math.abs(p_rep) * 100.0
          out.cx_p_dev_pct = round(dev_pct, 2)
          evaluate(devid, key_prefix .. "power_mismatch", "warn", dev_pct > cfg(devid, "mismatch_pct", 15),
            string.format("%s 功率不一致：U·I·PF 推算 %.2f kW，表上报 %.2f kW（偏差 %.1f%%）", devid, p_kw, p_rep, dev_pct),
            now_ms, confirm_ms)
        end

        if e_rep ~= nil and math.abs(e_rep) >= 1.0 then
          local expected_total = base + energy
          local drift_pct = math.abs(expected_total - e_rep) / math.abs(e_rep) * 100.0
          out.cx_energy_dev_pct = round(drift_pct, 3)
          evaluate(devid, key_prefix .. "energy_drift", "warn", drift_pct > cfg(devid, "drift_pct", 5),
            string.format("%s 电能偏差：积分推算 %.1f kWh，表读数 %.1f kWh（偏差 %.2f%%）", devid, expected_total, e_rep, drift_pct),
            now_ms, confirm_ms)
        end

        evaluate(devid, key_prefix .. "voltage_unbalance", "warn", unbal > cfg(devid, "unbalance_pct", 5),
          string.format("%s 三相电压不平衡 %.1f%%（Ua %.1f Ub %.1f Uc %.1f V）", devid, unbal, ua, ub, uc),
          now_ms, confirm_ms)

        evaluate(devid, key_prefix .. "pf_low", "warn", pf < cfg(devid, "pf_min", 0.9),
          string.format("%s 功率因数 %.3f 低于 %.2f", devid, pf, cfg(devid, "pf_min", 0.9)),
          now_ms, confirm_ms)

        if freq ~= nil then
          local f0 = cfg(devid, "freq_nominal", 50)
          local tol = cfg(devid, "freq_tol", 1)
          evaluate(devid, key_prefix .. "freq_dev", "warn", math.abs(freq - f0) > tol,
            string.format("%s 频率 %.2f Hz 偏离额定 %.1f Hz 超过 %.1f Hz", devid, freq, f0, tol),
            now_ms, confirm_ms)
        end

        ctx:set_values(devid, out)
      end
    end
  end
end
