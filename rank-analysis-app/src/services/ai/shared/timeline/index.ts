export type CardKind = 'lane' | 'death' | 'item' | 'skill' | 'vision' | 'fight' | 'turn'

/**
 * 事实卡片：TS 从时间线算好的一行事实，模型只能转述并用 [id] 引用。
 * @property id - 前缀 + 序号，如 D3（前缀见 index.ts 的 PREFIX）
 * @property subjects - 涉及玩家；subjects[0] 是卡片"主人"（死者/出装者等），F/T 卡无主人语义
 * @property minute - 事件分钟（浮点，排序用）
 * @property numbers - text 中出现的全部数字（validator 核对用）
 * @property weight - 重要度，选卡排序用（越大越重要）
 */
export interface TimelineCard {
  id: string
  kind: CardKind
  subjects: number[]
  minute: number
  text: string
  numbers: number[]
  weight: number
}

export type TimelineStatus = 'ok' | 'disabled' | 'unavailable'
