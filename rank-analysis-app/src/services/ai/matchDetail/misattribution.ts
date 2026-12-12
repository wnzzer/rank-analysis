type StatField =
  | 'kills'
  | 'deaths'
  | 'assists'
  | 'kda'
  | 'gold'
  | 'cs'
  | 'csm'
  | 'damageShare'
  | 'damageTakenShare'
  | 'goldShare'
  | 'killParticipation'
  | 'teamKills'

/** 单个玩家的身份与指标 */
export interface EntityFacts {
  participantId: number
  /** 可能在正文里出现的称呼：英雄名、召唤师名 */
  aliases: string[]
  /** 该玩家各指标的值（teamKills = 所在队伍总击杀） */
  stats: Partial<Record<StatField, number>>
  /** 属于他的全部数字（含对位差绝对值、击杀参与数、队伍总数据）：命中任一即视为合理引用 */
  numbers: number[]
}

/** 渲染层需要的全部材料 */
export interface MisattributionMaterial {
  players: EntityFacts[]
  /** 单人复盘的目标玩家：未点名的「你/本人」句子按他核对 */
  subjectId?: number
}
