// frontend-v2/src/lib/csv.test.ts
import { describe, expect, it } from 'vitest'
import { csvCell, toCsvRow } from './csv'

describe('csvCell / toCsvRow（RV-22 转义 + 公式注入防护）', () => {
  it('逗号/引号/换行转义；公式前缀加单引号', () => {
    expect(csvCell('a,b')).toBe('"a,b"')
    expect(csvCell('say "hi"')).toBe('"say ""hi"""')
    expect(csvCell('l1\nl2')).toBe('"l1\nl2"')
    // 所有单元格统一双引号包裹（RFC 4180）；公式起始字符先加单引号再包裹
    expect(csvCell('=SUM(A1)')).toBe('"\'=SUM(A1)"')
    expect(csvCell('+1')).toBe('"\'+1"')
    expect(csvCell('-1')).toBe('"\'-1"')
    expect(csvCell('@cmd')).toBe('"\'@cmd"')
    expect(csvCell('=1,2')).toBe('"\'=1,2"')
    expect(toCsvRow(['a', 'b,c', '=x'])).toBe('"a","b,c","\'=x"')
  })
})
