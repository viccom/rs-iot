-- @role transform
-- @api_ver 1
-- 燃气表因果模型：累计气量是流量的积分，但阀门关闭时累计必须冻结；关阀仍流/超压/表故障是因果异常。
--
-- 来源：simulator-v2 types/gas_meter/default.lua（open 时 total += flow/3600·dt；关阀冻结），
-- 扩展因果一致性校验：
--   cx_total_m3      = ∫ (valve_open ? flow : 0) dt（kv 持久）   —— 因果累计气量
--   cx_drift_pct     = |(基准 + cx_total) − volume_total| / max(|volume_total|, ε) × 100
--   cx_flow_effective = valve_open ? flow_rate : 0               —— 参与累计的有效流量
-- 告警（key = <devid>.cx_<name>）：
--   cx_volume_drift    warn   积分气量与表读数偏差 > drift_pct 持续 confirm_s（换表/回绕自动重设基准）
--   cx_flow_when_closed error  valve_status=false 且 flow_rate > flow_floor（立即报：关阀仍流）
--   cx_overpressure    error  pressure > p_max 持续 confirm_s（超压）
--   cx_meter_error     error  meter_error ≠ 0（立即报，带表故障码）
--   cx_temp_range      warn   temp 超出 [t_min, t_max] 持续 confirm_s（计量环境异常）
--   cx_low_battery     info   low_battery=true（立即报）
-- 数据缺失（flow_rate 无值）→ 本周期跳过该设备。
--
-- 参数优先级：app_config.params（ctx:cfg） > kv cfg_<devid>_<name> > kv cfg_<name> > 默认值。
-- 说明：transform 角色无模型快照，宿主不注册 ctx:param（按角色裁剪），故不用 devreg 参数。
-- @param period number 可选 计算周期秒（实例 app_config.period 应与此一致） 默认5 范围:1-3600
-- @param confirm_s number 可选 模拟量告警确认持续秒 默认15 范围:0-3600
-- @param drift_pct number 可选 累计气量与表读数允许偏差% 默认5 范围:1-100
-- @param p_max number 可选 超压阈值（与 pressure 同单位） 默认5 范围:0-1000
-- @param flow_floor number 可选 关阀仍流判定流量下限（m³/h） 默认0.05 范围:0-100
-- @param t_min number 可选 计量温度下限（°C） 默认-20 范围:-50-50
-- @param t_max number 可选 计量温度上限（°C） 默认60 范围:0-100
-- @source market

local function num(v)
  if v == nil then return nil end
  local n = tonumber(v)
  if n == nil or n ~= n then return nil end
  return n
end

local function is_true(v)
  return v == true or v == "true"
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
  ctx:log_info("gas-meter-causal: on_init")
end

function on_timer()
  local now_ms = ctx:now()
  local expected_s = num(ctx:kv_get("cfg_period")) or 5
  for _, dev in ipairs(ctx:list_devices()) do
    local devid = dev.value or dev.label
    local d = ctx:get_device(devid)
    if d ~= nil then
      local flow = num(d.flow_rate)
      if flow ~= nil then
        local valve_open = is_true(d.valve_status)
        local effective = valve_open and flow or 0.0

        local last = kv_num("last_ts_" .. devid)
        local dt_s = expected_s
        if last ~= nil and now_ms > last then
          dt_s = (now_ms - last) / 1000.0
          if dt_s > expected_s * 3 then dt_s = expected_s * 3 end
          if dt_s < 0 then dt_s = 0 end
        end
        ctx:kv_set("last_ts_" .. devid, now_ms)

        local total = kv_num("total_" .. devid) or 0.0
        total = total + effective * dt_s / 3600.0
        ctx:kv_set("total_" .. devid, total)

        local v_rep = num(d.volume_total)
        local base = kv_num("base_total_" .. devid)
        if base == nil or (v_rep ~= nil and v_rep < base) then
          base = (v_rep or 0.0) - total
          ctx:kv_set("base_total_" .. devid, base)
        end

        local out = {
          cx_total_m3 = round(total, 4),
          cx_flow_effective = round(effective, 4),
        }
        local confirm_ms = cfg(devid, "confirm_s", 15) * 1000
        local kp = devid .. ".cx_"

        if v_rep ~= nil and math.abs(v_rep) >= 1.0 then
          local expected_total = base + total
          local drift = math.abs(expected_total - v_rep) / math.abs(v_rep) * 100.0
          out.cx_drift_pct = round(drift, 3)
          evaluate(devid, kp .. "volume_drift", "warn", drift > cfg(devid, "drift_pct", 5),
            string.format("%s 气量偏差：积分推算 %.2f m³，表读数 %.2f m³（偏差 %.2f%%）", devid, expected_total, v_rep, drift),
            now_ms, confirm_ms)
        end

        local floor = cfg(devid, "flow_floor", 0.05)
        evaluate(devid, kp .. "flow_when_closed", "error", (not valve_open) and flow > floor,
          string.format("%s 阀门关闭但流量 %.3f m³/h（关阀仍流，疑似旁通/阀门内漏）", devid, flow),
          now_ms, 0)

        local pressure = num(d.pressure)
        if pressure ~= nil then
          local p_max = cfg(devid, "p_max", 5)
          evaluate(devid, kp .. "overpressure", "error", pressure > p_max,
            string.format("%s 压力 %.3f 超过 %.3f（超压）", devid, pressure, p_max),
            now_ms, confirm_ms)
        end

        local err = num(d.meter_error)
        evaluate(devid, kp .. "meter_error", "error", err ~= nil and err ~= 0,
          string.format("%s 表故障码 %s", devid, tostring(err)),
          now_ms, 0)

        local temp = num(d.temp)
        if temp ~= nil then
          local t_min, t_max = cfg(devid, "t_min", -20), cfg(devid, "t_max", 60)
          evaluate(devid, kp .. "temp_range", "warn", temp < t_min or temp > t_max,
            string.format("%s 计量温度 %.1f°C 超出 [%g, %g]", devid, temp, t_min, t_max),
            now_ms, confirm_ms)
        end

        evaluate(devid, kp .. "low_battery", "info", is_true(d.low_battery),
          string.format("%s 电池电量低", devid),
          now_ms, 0)

        ctx:set_values(devid, out)
      end
    end
  end
end
