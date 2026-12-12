import type { VerdictLabel } from '../matchDetail/types'
import type { ShareFact } from './shareFacts'
type ScoreLevel = '大幅落后' | '落后' | '持平' | '领先' | '大幅领先'
type DeathKind = 'solo' | 'isolated' | 'ganked' | 'fight' | 'collapse' | 'other'
type SubScoreKey =
  'lane' | 'teamfight' | 'deathQuality' | 'growth' | 'resources' | 'vision' | 'duty'
type ItemKind = 'legendary' | 'boots' | 'other'
/** 阵营（固定配色：蓝/红） */
export type Side = 'blue' | 'red'

/** 阵亡责任分档（颜色：自身问题红 / 部分黄 / 情有可原绿 / 团战中与其他灰） */
export type Responsibility = 'self' | 'partial' | 'excused' | 'fight' | 'other'

/** 责任分档中文 */
export const RESPONSIBILITY_CN: Record<Responsibility, string> = {
  self: '自身问题',
  partial: '部分责任',
  excused: '情有可原',
  fight: '团战中',
  other: '其他'
}

/** 责任分档展示顺序 */
export const RESPONSIBILITY_ORDER: Responsibility[] = [
  'self',
  'partial',
  'excused',
  'fight',
  'other'
]

/** 分项水平条的截断范围（单位：基准标准差） */
export const BAR_LIMIT = 3
export const LATE_ITEM_MINUTES = 2

const LANE_ORDER = ['TOP', 'JUNGLE', 'MIDDLE', 'BOTTOM', 'UTILITY'] as const
export type LanePosition = (typeof LANE_ORDER)[number]

/**
 * 标题行
 * @property winner - 胜方阵营；胜负缺失为 null
 * @property keyReason - 系统生成的胜负关键（无分数、无卡片编号）
 */
export interface ReviewHeader {
  winner: Side | null
  queueName: string
  durationText: string
  kills: { blue: number; red: number }
  keyReason: string
}

/**
 * 对位总览的一行（有分路模式）
 * @property goldDiff14 - 14 分钟对位经济差，以蓝方为正；无时间线为 null
 */
export interface LaneRow {
  position: LanePosition
  posCn: string
  blue: number
  red: number
  goldDiff14: number | null
}

/** 对位总览：有分路按五路成行；无分路（或分路凑不齐）按队伍并列、队内按总分降序 */
export type Matchup =
  | { kind: 'lanes'; rows: LaneRow[] }
  | { kind: 'teams'; teams: Array<{ teamId: number; side: Side; players: number[] }> }

/**
 * 个人卡的一个分项
 * @property value - 分项分（一位小数，只用于画条，不展示数字）
 * @property bar - 截断到 ±BAR_LIMIT 的条长
 * @property stats - 1~2 条驱动该分项的真实数据
 */
export interface ScorePartView {
  key: SubScoreKey
  cn: string
  value: number
  bar: number
  level: ScoreLevel
  stats: string[]
}

/**
 * 一次阵亡
 * @property index - 该玩家阵亡序号（0 起），列表/地图/曲线联动用
 * @property cardId - 对应 D 卡编号（AI 引用定位）；无卡为 null
 * @property x / y - 地图坐标（召唤师峡谷 0~14870）；时间线里找不到对应击杀事件时为 null（地图不画点）
 * @property blame - 本人责任（已含以少打多 / 搭档缺位修正，即 AttributedDeath.responsibility）
 * @property enemies / allies - 敌方参与人数 / 我方在场人数（含本人），战报图说「4 包 1」用
 * @property traded - 以少打多被拖住且 60 秒内己方换到了资源/建筑（牵制换资源）
 */
export interface DeathView {
  index: number
  cardId: string | null
  ms: number
  time: string
  zone: string
  killer: string
  assists: string[]
  kind: DeathKind
  kindCn: string
  resp: Responsibility
  blame: number
  enemies: number
  allies: number
  traded: boolean
  x: number | null
  y: number | null
}

/** 一件成型装（传说装或成型鞋） */
export interface ItemMark {
  itemId: number
  name: string
  kind: Exclude<ItemKind, 'other'>
  ms: number
  time: string
}

/**
 * 一名玩家的视图
 * @property rank - 「大约处于同位置玩家的前/后 X%」；本队列无国服基准时为 null
 * @property flags - 异常小标签（大招晚点、第一件传说装偏晚）
 * @property deathList / deathCounts - 无时间线时为 null
 * @property deathSummary - 阵亡归类小结（无时间线时为「阵亡 N 次（无时间线，无法细分）」）
 * @property opponentId - 同分路对位；无分路/缺对位为 null
 */
export interface PlayerView {
  reviewId?: string
  modelPicks?: { keyPid: number | null; blamePid: number | null }
  shareFacts?: ShareFact[]
  participantId: number
  teamId: number
  side: Side
  name: string
  champion: string
  championId: number
  isMe: boolean
  win: boolean
  kills: number
  deaths: number
  assists: number
  position: string
  roleCn: string
  label: VerdictLabel
  /** 总分（单位：基准标准差）；对局标注用它取「模型最关键 / 最犯罪」 */
  total: number
  rank: string | null
  parts: ScorePartView[]
  flags: string[]
  deathList: DeathView[] | null
  deathCounts: Record<Responsibility, number> | null
  deathSummary: string
  items: ItemMark[]
  opponentId: number | null
}

/** 经济差曲线上的一点（diff 以蓝方为正） */
export interface CurvePoint {
  minute: number
  diff: number
}

/**
 * 曲线标记：团战（id = F 卡编号，lines = 卡片各段：人头比/参战/缺席/团后资源）或资源（id = O 序号）
 */
export type CurveMarker =
  | { kind: 'fight'; id: string; minute: number; title: string; lines: string[] }
  | {
      kind: 'objective'
      id: string
      minute: number
      side: Side
      /** monsterType，如 DRAGON / BARON_NASHOR / RIFTHERALD / HORDE / ATAKHAN */
      monster: string
      /** monsterSubType，如 FIRE_DRAGON；非龙为空串 */
      subType: string
      title: string
    }

/** 胜率曲线上的一点（minute 为第几分钟，p 为蓝方胜率 0~1） */
export interface WinProbPoint {
  minute: number
  p: number
}

/** 胜率关键转折（from / to 为转折前后的蓝方胜率） */
export interface WinTurn {
  minute: number
  from: number
  to: number
  text: string
}

/**
 * 经济差曲线
 * @property maxAbs - 纵轴半幅（≥ MIN_CURVE_RANGE）
 * @property endMinute - 横轴终点（对局时长）
 */
export interface GoldCurve {
  points: CurvePoint[]
  markers: CurveMarker[]
  maxAbs: number
  endMinute: number
  /** 胜率模式数据；无分路或时间线没带胜率为 null */
  winProb: { points: WinProbPoint[]; turns: WinTurn[] } | null
  /** 本人所在方（图例「你在红方」）；拿不到本人为 null */
  mySide: 'blue' | 'red' | null
}

/**
 * 复盘视图模型
 * @property defaultPid - 默认选中（本人；找不到本人取第一名玩家；无玩家为 null）
 * @property goldCurve - 无时间线为 null
 * @property medianFirstLegendaryMs - 全场第一件传说装中位时刻（无分路的出装对比参照）
 * @property hasBaseline - 本队列是否有国服基准（无则个人卡不显示分位）
 */
export interface ReviewModel {
  header: ReviewHeader
  matchup: Matchup
  players: Record<number, PlayerView>
  defaultPid: number | null
  goldCurve: GoldCurve | null
  medianFirstLegendaryMs: number | null
  durationMs: number
  mapId: number
  hasTimeline: boolean
  hasLanes: boolean
  hasItemBuild: boolean
  hasBaseline: boolean
}
