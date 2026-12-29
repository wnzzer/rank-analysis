/** 战绩卡与首页共用的终局简评、伤转和队内名次。 */
import { REMAKE_MAX_SECONDS } from '@renderer/services/ai/matchDetail'
import type { Game } from '@renderer/types/domain/match'
import { formatCompactNumber, formatDamageConversion } from './format'

const highlights = { participation: '参团', taken: '承伤', heal: '治疗', vision: '视野' }

export function isRemake(game: Game) {
  return game.gameDuration < REMAKE_MAX_SECONDS
}

/** 旧卡保留原有数字格式，首页可传入紧凑格式并在非峡谷局隐藏视野。 */
export function recordStats(game: Game, format = formatCompactNumber, hideVision = false) {
  const player = game.participants[0]
  const stats = player.stats
  const remake = isRemake(game)
  const quick = remake ? undefined : game.quickScores?.[player.participantId]
  const rating = quick?.rating ?? 0
  const tier = rating >= 8 ? 'great' : rating >= 7 ? 'good' : ''
  const conversion = formatDamageConversion(stats.totalDamageDealtToChampions, stats.goldEarned)
  const comparison = conversion === '—' ? undefined : quick?.comparison
  const delta = comparison?.relative ?? 0
  const relative =
    Math.abs(delta) < 0.05 ? '持平' : `${delta > 0 ? '高' : '低'} ${Math.abs(delta).toFixed(1)}%`
  const standing = quick?.standing
  const place = (name: string, value: string | undefined, rank?: number) => ({
    name,
    value,
    rank,
    text: rank == null ? value : `第 ${rank}`,
    tone: rank === 1 ? 'first' : standing && rank === standing.size ? 'last' : ''
  })
  const places = [
    place('输出', format(stats.totalDamageDealtToChampions), standing?.damage),
    place('经济', format(stats.goldEarned), standing?.gold)
  ]
  const participation = place(
    '参团',
    quick?.participation == null ? undefined : percentText(quick.participation),
    standing?.participation
  )
  if (standing) {
    const values = {
      participation: participation.value,
      taken: format(stats.totalDamageTaken),
      heal: format(stats.totalHeal),
      vision: quick?.vision?.toString()
    }
    // 未知指标、缺名次或不适用时，名称与名次一起回退。
    const picked = standing.highlight
    const key =
      picked in highlights && standing[picked] != null && !(hideVision && picked === 'vision')
        ? picked
        : 'participation'
    places.push(place(highlights[key], values[key], standing[key]))
  }
  const title = quick ? `终局简评 · ${quick.label} ${quick.rating.toFixed(1)} 分` : undefined
  const reason = remake
    ? '重开 · 不评分'
    : quick
      ? undefined
      : game.gameDetail?.participants?.length
        ? '本局暂无评分数据'
        : '缺少完整对局数据，暂不评分'
  const details = remake
    ? []
    : [
        quick?.summary,
        reason,
        `伤转 ${conversion} · 对英雄伤害 ÷ 获得金币`,
        comparison &&
          `同英雄${comparison.laned ? '同位置' : ''}基准 ${comparison.baseline.toFixed(1)}% · ${relative}`
      ].filter(Boolean)
  const explanations = [
    standing &&
      '名次为队内排名。第三格取参团、承伤、治疗、视野中名次最靠前的一项，完整数据见对局详情。',
    quick && '终局表现百分位 ÷ 10，复盘加入时间线后可能变化。'
  ].filter(Boolean)
  return {
    remake,
    quick,
    tier,
    conversion,
    comparison,
    relative,
    places: remake ? [] : places,
    participation,
    title,
    reason,
    details,
    explanations
  }
}

/** 占比以百分数传入，异常数据不超过 100%。 */
export function percentText(value: number) {
  return `${Math.round(Math.min(100, Math.max(0, value)))}%`
}
