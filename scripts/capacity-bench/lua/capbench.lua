-- rs-iot 容量压测脚本模板（由 bench.py 替换 {{POINTS}} 后写入场景 scripts_root）。
-- 口径：每设备每拍产出 POINTS 个变化点，tag 名 p0000..pNNNN，与模型点表一一对应；
-- 值随设备序号与时间变化，确保每拍都是真实值变化（不是同值重写）。
function collect()
    local out = {}
    local tick = ctx:time() % 1000
    for _, dev in ipairs(ctx:list_devices()) do
        local values = {}
        local base = tonumber(dev.value:sub(2)) or 0
        for i = 0, {{POINTS}} - 1 do
            values[string.format("p%04d", i)] = i + base + tick
        end
        out[dev.value] = values
    end
    return out
end
