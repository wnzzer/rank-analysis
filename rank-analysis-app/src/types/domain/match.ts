/**
 * 对局领域模型：原始 LCU 对局、参与者、数据统计
 */

export interface MatchPlayerIdentity {
  player: {
    accountId: number
    platformId: string
    gameName: string
    tagLine: string
    summonerName: string
    summonerId: number
    puuid: string
  }
}

export interface ParticipantStats {
  win: boolean
  item0: number
  item1: number
  item2: number
  item3: number
  item4: number
  item5: number
  item6: number
  perk0: number
  perkPrimaryStyle: number
  perkSubStyle: number
  playerAugment1: number
  playerAugment2: number
  playerAugment3: number
  playerAugment4: number
  /** 新斗魂(queueId 1750+) 才会返回 5/6；旧斗魂未返回时为 0 */
  playerAugment5: number
  playerAugment6: number
  kills: number
  deaths: number
  assists: number
  /** 多杀次数（LCU/SGP 同名字段；旧缓存缺失时 Rust 补 0） */
  doubleKills: number
  tripleKills: number
  quadraKills: number
  pentaKills: number
  goldEarned: number
  goldSpent: number
  totalDamageDealtToChampions: number
  totalDamageDealt: number
  totalDamageTaken: number
  totalHeal: number
  totalMinionsKilled: number
  neutralMinionsKilled: number
  damageDealtToTurrets: number
  /** 对野怪+建筑总伤害（LCU gameDetail 有；旧缓存可能缺） */
  damageDealtToObjectives: number | null
  visionWardsBoughtInGame?: number
  /** 控制他人总时长（秒） */
  timeCCingOthers: number | null
  groupRate: number
  goldEarnedRate: number
  damageDealtToChampionsRate: number
  damageTakenRate: number
  healRate: number
  /** CHERRY/斗魂模式：1~8 玩家所属小队 ID；非 CHERRY 局为 0 */
  playerSubteamId: number
  /** CHERRY/斗魂模式：1~8 小队最终名次（1=冠军）；非 CHERRY 局为 0 */
  subteamPlacement: number
}

export interface Participant {
  participantId: number
  teamId: number
  championId: number
  spell1Id: number
  spell2Id: number
  stats: ParticipantStats
}

export interface GameDetail {
  endOfGameResult: string
  gameCreationDate: string
  gameDuration: number
  gameMode: string
  gameType: string
  mapId: number
  queueId: number
  platformId: string
  gameVersion: string
  participantIdentities: MatchPlayerIdentity[]
  participants: Participant[]
}

export interface QuickScore {
  rating: number
  label: string
  award: 'MVP' | 'SVP' | ''
  summary: string
  comparison?: {
    baseline: number
    relative: number
    band: 'high' | 'normal' | 'low'
    laned: boolean
  }
  /** 参团率（0~100）；斗魂竞技场缺省 */
  participation?: number
  /** 视野得分；对局数据未提供时缺省 */
  vision?: number
  /** 队内名次；斗魂竞技场或队伍不足两人时缺省 */
  standing?: TeamStanding
}

/**
 * 玩家各项数据的队内名次（1 = 队内最高，数值相同并列）
 * @property size - 队伍人数，名次等于它即队内垫底
 * @property vision - 任一队友缺视野得分时缺省
 * @property highlight - 战绩卡第三格展示的指标，由后端按名次挑选
 */
export interface TeamStanding {
  size: number
  damage: number
  gold: number
  participation: number
  taken: number
  heal: number
  vision?: number
  highlight: 'participation' | 'taken' | 'heal' | 'vision'
}

export interface Game {
  mvp: string
  quickScores?: Record<number, QuickScore>
  gameDetail: GameDetail
  gameId: number
  gameCreationDate: string
  gameDuration: number
  gameMode: string
  gameType: string
  mapId: number
  queueId: number
  queueName: string
  platformId: string
  participantIdentities: MatchPlayerIdentity[]
  participants: Participant[]
}

export interface MatchHistory {
  platformId: string
  begIndex: number
  endIndex: number
  games: {
    games: Game[]
  }
}
