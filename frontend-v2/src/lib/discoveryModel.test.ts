// frontend-v2/src/lib/discoveryModel.test.ts
import { describe, expect, it } from 'vitest'
import {
  adoptRowDefaults,
  buildAdoptTags,
  cleanAdoptTag,
  discoveryDevices,
  discoveryKey,
  filterDiscoveries,
  guessDataType,
  validNewModelId,
} from './discoveryModel'
import type { Discovery } from '../api/discovery'

const D = (devid: string, tag: string, sample = '1', count = 1): Discovery => ({
  devid, tag, sample_value: sample, count, first_ts: 1700000000, last_ts: 1700000100,
})

describe('AUV2-A 发现队列纯逻辑', () => {
  it('key / 设备去重 / 设备过滤', () => {
    const list = [D('dev_b', 'x'), D('dev_a', 'y'), D('dev_b', 'z')]
    expect(discoveryKey(list[0])).toBe('dev_b.x')
    expect(discoveryDevices(list)).toEqual(['dev_a', 'dev_b'])
    expect(filterDiscoveries(list, { dev: 'dev_b' }).map((d) => d.tag)).toEqual(['x', 'z'])
    expect(filterDiscoveries(list)).toHaveLength(3)
  })
  it('guessDataType：bool / u16 / i16 / u32 / f32 / string', () => {
    expect(guessDataType('true')).toBe('bool')
    expect(guessDataType(false)).toBe('bool')
    expect(guessDataType('612')).toBe('u16')
    expect(guessDataType('-12')).toBe('i16')
    expect(guessDataType('70000')).toBe('u32')
    // RV-18：32 位负值/超大整数识别 i32 / f64
    expect(guessDataType('-70000')).toBe('i32')
    expect(guessDataType('3000000000')).toBe('u32')
    expect(guessDataType('5000000000')).toBe('f64')
    expect(guessDataType('-1000000000')).toBe('i32')
    expect(guessDataType('-3000000000')).toBe('f64')
    expect(guessDataType('0.42')).toBe('f32')
    expect(guessDataType('1e-3')).toBe('f32')
    expect(guessDataType('abc')).toBe('string')
  })
  it('adoptRowDefaults / cleanAdoptTag 省略空可选项；buildAdoptTags 校验重复与空', () => {
    const row = adoptRowDefaults(D('dev_env1', 'co2', '612'))
    expect(row).toEqual({ devid: 'dev_env1', name: 'co2', data_type: 'u16', unit: '', addr: '', desc: '' })
    expect(cleanAdoptTag({ ...row, unit: 'ppm', desc: ' 二氧化碳 ', addr: '' })).toEqual({
      name: 'co2', data_type: 'u16', unit: 'ppm', desc: '二氧化碳',
    })
    expect(cleanAdoptTag({ ...row, name: '  ' })).toBeNull()
    const dup = buildAdoptTags([row, { ...row }])
    expect(dup.error).toContain('标签名重复')
    expect(buildAdoptTags([{ ...row, name: '' }]).error).toBe('至少保留一条标签')
    expect(buildAdoptTags([row]).tags).toHaveLength(1)
  })
  it('validNewModelId：小写/数字/下划线/连字符，3–64 位', () => {
    expect(validNewModelId('demo_env_ext')).toBe('')
    expect(validNewModelId('')).toContain('请填写')
    expect(validNewModelId('A-b')).toContain('小写')
    expect(validNewModelId('ab')).toContain('3–64')
  })
})
