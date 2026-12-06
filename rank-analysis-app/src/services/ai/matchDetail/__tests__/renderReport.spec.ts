import { describe, it, expect } from 'vitest'
import { renderAnalysisReport as render } from '../renderReport'
import { cleanReportMarkdown, type SectionVerdict } from '../postprocess'
import type { MisattributionMaterial } from '../misattribution'
import type { TimelineCard } from '../../shared/timeline'

/** 旧 renderAnalysisReport 的等价组合：TS 清洗 + 纯渲染（继续作为清洗 oracle 的回归） */
function renderAnalysisReport(
  markdown: string,
  verdicts?: SectionVerdict[],
  allowedNumbers?: Set<number>,
  cards?: TimelineCard[],
  entityFacts?: MisattributionMaterial
): string {
  return render(
    cleanReportMarkdown(markdown, { verdicts, allowedNumbers, cards, entityFacts }),
    cards
  )
}

describe('renderAnalysisReport citation normalization', () => {
  const cards = [
    { id: 'I4', kind: 'item', subjects: [1], minute: 1, text: '出装卡', numbers: [], weight: 1 }
  ] as unknown as TimelineCard[]

  it('normalizes spaced citations and drops bogus tags when cards are present', () => {
    const html = renderAnalysisReport(
      '## 一句话定论\n出装慢 [ i4 ]，系统 [TS] 说的。',
      undefined,
      undefined,
      cards
    )
    expect(html).toContain('>I4</sup>')
    expect(html).not.toContain('[TS]')
  })

  it('repairs a wrong citation id by time before rendering the badge', () => {
    const cs = [
      { id: 'D1', text: '1:34 死亡' },
      { id: 'D2', text: '1:59 死亡' }
    ] as unknown as Parameters<typeof renderAnalysisReport>[3]
    const html = renderAnalysisReport('## 关键证据\n1:59 死了 [D1]。', undefined, undefined, cs)
    expect(html).toContain('>D2</sup>')
    expect(html).not.toContain('>D1</sup>')
  })

  it('leaves bracket tags untouched without cards', () => {
    const html = renderAnalysisReport('## 一句话定论\n保留 [TS] 原样。')
    expect(html).toContain('[TS]')
  })
})

describe('renderAnalysisReport', () => {
  it('空输入返回空串', () => {
    expect(renderAnalysisReport('')).toBe('')
  })

  it('已知章节标题 → h2 带对应 section class', () => {
    const html = renderAnalysisReport(
      [
        '## 一句话定论',
        '红温局',
        '',
        '## 谁尽力了',
        '- a',
        '',
        '## 谁要背锅',
        '- b',
        '',
        '## 谁被打爆 / 被连累',
        '- c',
        '',
        '## 关键证据',
        '- d'
      ].join('\n')
    )
    expect(html).toContain('ai-section--verdict')
    expect(html).toContain('ai-section--effort')
    expect(html).toContain('ai-section--blame')
    expect(html).toContain('ai-section--crushed')
    expect(html).toContain('ai-section--evidence')
  })

  it('未知/未拼全的标题 → 仅中性 base class，不带 modifier', () => {
    const html = renderAnalysisReport('## 谁要\n内容')
    expect(html).toContain('class="ai-section"')
    expect(html).not.toContain('ai-section--blame')
  })

  it('数字（含 % 与小数）被包成 ai-num', () => {
    const html = renderAnalysisReport('## 关键证据\n- 伤害占比 32% KDA 7.5 共 12 杀')
    expect(html).toContain('<span class="ai-num">32%</span>')
    expect(html).toContain('<span class="ai-num">7.5</span>')
    expect(html).toContain('<span class="ai-num">12</span>')
  })

  it('列表项首个「：」前的名字被加粗为 ai-name', () => {
    const html = renderAnalysisReport('## 谁要背锅\n- 张三：送了一血 — 死太多')
    expect(html).toContain('<strong class="ai-name">张三</strong>')
  })

  it('无冒号的列表项不加 ai-name', () => {
    const html = renderAnalysisReport('## 关键证据\n- 团队总伤害领先')
    expect(html).not.toContain('ai-name')
  })

  it('XSS：markdown 内嵌 raw HTML 仍被转义，不产生真实标签', () => {
    const html = renderAnalysisReport(
      '## 一句话定论\n<script>alert(1)</script>\n<img src=x onerror=alert(1)>'
    )
    expect(html).not.toContain('<script')
    expect(html).not.toContain('<img')
  })

  it('部分/流式中途的 markdown 不抛异常', () => {
    expect(() => renderAnalysisReport('## 谁尽力')).not.toThrow()
    expect(() => renderAnalysisReport('- 张三：')).not.toThrow()
  })

  it('gaming 章节标题（对局前分析）也映射到对应配色', () => {
    const html = renderAnalysisReport(
      [
        '## 一句话判断',
        'x',
        '',
        '## 优势点',
        '- a',
        '',
        '## 风险点',
        '- b',
        '',
        '## 重点盯防',
        '- c',
        '',
        '## 建议',
        '- d'
      ].join('\n')
    )
    expect(html).toContain('ai-section--verdict') // 一句话判断
    expect(html).toContain('ai-section--effort') // 优势点
    expect(html).toContain('ai-section--crushed') // 风险点
    expect(html).toContain('ai-section--blame') // 重点盯防
    expect(html).toContain('ai-section--evidence') // 建议
  })
})

describe('renderAnalysisReport + 数字接地过滤(单人复盘)', () => {
  it('传入 allowedNumbers 时编造数字的句子不出现在 HTML 里', () => {
    const md = '## 责任归因\n\n你没拖后腿。数字上是负资产——14次死亡、参团率25%。'
    const html = renderAnalysisReport(md, undefined, new Set([8, 3, 18, 75]))
    expect(html).toContain('你没拖后腿')
    expect(html).not.toContain('14次死亡')
  })

  it('不传 allowedNumbers 时不过滤(整局锐评路径回归)', () => {
    const md = '## 责任归因\n\n14次死亡。'
    // 数字会被 ai-num 高亮 span 包裹,断言拆开的两段
    expect(renderAnalysisReport(md)).toContain('次死亡')
  })
})

describe('renderAnalysisReport + 评分黑话兜底', () => {
  it('始终剔除含分数黑话的句子', () => {
    const html = renderAnalysisReport('- 张三：总分 -0.2（P30~P40）。补刀差 39。')
    expect(html).not.toContain('P30')
    expect(html).toContain('补刀差')
  })
})

describe('renderAnalysisReport + 张冠李戴过滤', () => {
  const entityFacts = {
    players: [
      {
        participantId: 2,
        aliases: ['赵信'],
        stats: { gold: 9500, kills: 1, deaths: 11 },
        numbers: [9500, 1, 11]
      },
      {
        participantId: 7,
        aliases: ['男枪'],
        stats: { gold: 15000, kills: 10, deaths: 3 },
        numbers: [15000, 10, 3]
      }
    ]
  }

  it('传入 entityFacts 时把别人的数字写在点名对象头上的句子不出现在 HTML 里', () => {
    const md = '## 谁要背锅\n\n- 赵信：被打穿了。对位男枪自己只有 9500 金币。'
    const html = renderAnalysisReport(md, undefined, undefined, undefined, entityFacts)
    expect(html).toContain('被打穿了')
    expect(html).not.toContain('自己只有')
  })
})

describe('renderAnalysisReport + 引用与张冠李戴同时生效', () => {
  it('有卡片时：带引用的句子渲染角标，张冠李戴句仍被剔除', () => {
    const cards = [
      {
        id: 'D1',
        kind: 'death',
        subjects: [2],
        minute: 5,
        text: '5:10 赵信阵亡',
        numbers: [],
        weight: 1
      }
    ] as unknown as Parameters<typeof renderAnalysisReport>[3]
    const entityFacts = {
      players: [
        { participantId: 2, aliases: ['赵信'], stats: { gold: 9500 }, numbers: [9500] },
        { participantId: 7, aliases: ['男枪'], stats: { gold: 15000 }, numbers: [15000] }
      ]
    }
    const md = '## 关键证据\n\n- 赵信：5:10 被抓 [D1]。男枪只有 9500 金币。'
    const html = renderAnalysisReport(md, undefined, undefined, cards, entityFacts)
    expect(html).toContain('>D1</sup>')
    expect(html).not.toContain('只有')
  })
})
