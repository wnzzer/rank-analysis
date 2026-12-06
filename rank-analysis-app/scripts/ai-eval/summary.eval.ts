/**
 * 汇总 results/*.jsonl → results/summary.md（指标表 + 门槛判定）。逻辑在 summary.ts。
 * 用法：npm run eval:summary
 */
import { describe, it } from 'vitest'
import fs from 'node:fs'
import path from 'node:path'
import { summarizeDir } from './summary'

const DIR = path.resolve(__dirname)

describe('ai-eval summary', () => {
  it('writes summary.md', () => {
    const { markdown } = summarizeDir(path.join(DIR, 'results'))
    fs.writeFileSync(path.join(DIR, 'results/summary.md'), markdown)
    console.log(markdown)
  })
})
