import type { VerdictLabel } from '../matchDetail/types'
import type { ReviewModel } from './buildReviewModel'

/** 口吻：炫耀 / 洗冤 / 平常 / 自嘲 */
export type ShareTone = 'brag' | 'vindicate' | 'neutral' | 'roast'

/** 分享入口的显眼程度：primary 直接展开；secondary 收起；opt-in 只给「自嘲版」入口 */
export type ShareTier = 'primary' | 'secondary' | 'opt-in'

/**
 * 标签在战报图上的文案
 * @property tagline - 标签下的一句人话：收图的人没用过工具也要看得懂
 */
export interface LabelCopy {
  tagline: string
  tone: ShareTone
  tier: ShareTier
}

/**
 * 标签 → 文案 / 口吻 / 入口级别。
 * 文案用第一人称：图是玩家自己发出去的，读起来是本人在说。
 * 分享动机强弱见 spec「谁最想分享」：甩锅（洗冤）与 Carry（炫耀）最强。
 */
export const LABEL_COPY: Record<VerdictLabel, LabelCopy> = {
  Carry: { tagline: '这把我带飞', tone: 'brag', tier: 'primary' },
  碾压: { tagline: '这把对线打穿了', tone: 'brag', tier: 'primary' },
  尽力: { tagline: '输了，但我尽力了', tone: 'vindicate', tier: 'primary' },
  甩锅: { tagline: '输了，但锅不在我', tone: 'vindicate', tier: 'primary' },
  被连累: { tagline: '输了，但锅不在我', tone: 'vindicate', tier: 'primary' },
  被爆: { tagline: '被针对了，情有可原', tone: 'vindicate', tier: 'secondary' },
  正常: { tagline: '不功不过的一局', tone: 'neutral', tier: 'secondary' },
  缚地灵: { tagline: '发育拉满，团战不见人', tone: 'roast', tier: 'opt-in' },
  犯罪: { tagline: '这把……确实怪我', tone: 'roast', tier: 'opt-in' }
}

export type FactKind = 'traded' | 'blame' | 'contrast' | 'standout' | 'rank'

/**
 * 一条候选事实
 * @property headline - 当标题时的主句
 * @property detail - 补一句依据；没有为 null
 * @property score - 稀有度分，越高越值得说
 * @property polarity - good 给炫耀 / 洗冤 / 平常用，bad 只给自嘲版
 */
export interface ShareFact {
  kind: FactKind
  headline: string
  detail: string | null
  score: number
  polarity: 'good' | 'bad'
}
export const MAX_ANGLES = 3
export const SUPPORT_COUNT = 2
/** 按口吻筛事实：自嘲只要负面，其余只要正面 */
export function factsForTone(facts: ShareFact[], tone: ShareTone): ShareFact[] {
  const want = tone === 'roast' ? 'bad' : 'good'
  return facts.filter(f => f.polarity === want)
}

/**
 * 某个角度下的标题与支撑
 * @param angle - 第几个角度（0 起），超出 MAX_ANGLES / 事实数时取模轮换
 */
export function pickAngle(
  facts: ShareFact[],
  angle: number
): { headline: ShareFact | null; support: ShareFact[] } {
  if (!facts.length) return { headline: null, support: [] }
  const span = Math.min(MAX_ANGLES, facts.length)
  const i = ((angle % span) + span) % span
  const headline = facts[i]
  return { headline, support: facts.filter(f => f !== headline).slice(0, SUPPORT_COUNT) }
}

/** 角度个数（「换个角度」按钮只在 > 1 时显示） */
export const angleCount = (facts: ShareFact[]): number => Math.min(MAX_ANGLES, facts.length)

/**
 * 战报图数据
 * @property facts - 已按口吻筛过、按分数排好的事实
 * @property parts - 分项等级条（只取等级词，不展示分数）
 */
export interface ShareCard {
  label: VerdictLabel
  copy: LabelCopy
  name: string
  champion: string
  championId: number
  roleCn: string
  win: boolean
  kda: string
  facts: ShareFact[]
  parts: Array<{ cn: string; level: string; bar: number }>
}

/**
 * 从复盘视图模型构建本人的战报图；找不到本人返回 null
 * @param tone - 指定口吻（自嘲版传 'roast'）；缺省按标签
 */
export function buildShareCard(model: ReviewModel, tone?: ShareTone): ShareCard | null {
  const players = Object.values(model.players)
  const me = players.find(p => p.isMe)
  if (!me) return null
  const copy = LABEL_COPY[me.label]
  return {
    label: me.label === '被连累' ? '甩锅' : me.label,
    copy,
    name: me.name,
    champion: me.champion,
    championId: me.championId,
    roleCn: me.roleCn,
    win: me.win,
    kda: `${me.kills}/${me.deaths}/${me.assists}`,
    facts: factsForTone(me.shareFacts ?? [], tone ?? copy.tone),
    parts: me.parts.map(p => ({ cn: p.cn, level: p.level, bar: p.bar }))
  }
}
