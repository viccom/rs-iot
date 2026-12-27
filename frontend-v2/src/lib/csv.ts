// frontend-v2/src/lib/csv.ts
// CSV 单元格转义（RV-22）：统一双引号包裹 + 双写内部引号；对公式起始字符加前缀单引号防注入。
const FORMULA_RE = /^[=+\-@\t\r]/

export function csvCell(value: unknown): string {
  let s = value === null || value === undefined ? '' : String(value)
  if (FORMULA_RE.test(s)) s = `'${s}`
  return `"${s.replace(/"/g, '""')}"`
}

export function toCsvRow(values: unknown[]): string {
  return values.map(csvCell).join(',')
}
