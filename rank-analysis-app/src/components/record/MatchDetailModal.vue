<template>
  <div v-if="game && mySummary" class="match-detail-page">
    <div class="match-detail-modal">
      <div class="match-detail-shell">
        <!-- Header -->
        <div
          class="match-detail-header"
          :class="mySummary.win ? 'match-detail-header--win' : 'match-detail-header--loss'"
        >
          <!-- 氛围底图：本局英雄放大重模糊，向右渐隐——赛后战报的环境感 -->
          <img
            class="match-detail-header-ambient"
            :src="assetPrefix + '/champion/' + mySummary.championId"
            alt=""
            aria-hidden="true"
          />
          <div class="match-detail-header-main">
            <div class="match-detail-title-row">
              <span
                class="match-detail-result-pill"
                :class="
                  mySummary.win ? 'match-detail-result-pill--win' : 'match-detail-result-pill--loss'
                "
              >
                {{ mySummary.win ? '胜利' : '失败' }}
              </span>
              <span class="match-detail-queue">{{ game.queueName }}</span>
              <span class="match-detail-meta">{{ formattedDate }} · {{ durationLabel }}</span>
            </div>
            <div class="match-detail-player-row">
              <LazyImg
                class="match-detail-hero"
                :class="mySummary.win ? 'match-detail-hero--win' : 'match-detail-hero--loss'"
                :src="assetPrefix + '/champion/' + mySummary.championId"
                alt="champion"
              />
              <div class="match-detail-player-copy">
                <div class="match-detail-player-name">{{ mySummary.displayName }}</div>
                <div class="match-detail-player-kda">
                  <span class="font-number">{{ mySummary.stats.kills }}</span>
                  <span>/</span>
                  <span
                    class="font-number"
                    :style="{ color: deathsColor(mySummary.stats.deaths, isDark) }"
                    >{{ mySummary.stats.deaths }}</span
                  >
                  <span>/</span>
                  <span class="font-number">{{ mySummary.stats.assists }}</span>
                  <span
                    class="font-number match-detail-kda-ratio"
                    :style="{ color: kdaColor(kdaRatio(mySummary.stats), isDark) }"
                  >
                    {{ kdaRatioLabel(mySummary.stats) }}
                  </span>
                  <span class="match-detail-meta"
                    >{{ formatCompactNumber(mySummary.stats.goldEarned) }} 金币</span
                  >
                  <span class="match-detail-meta">{{ totalCs(mySummary.stats) }} 补兵</span>
                </div>
              </div>
            </div>
          </div>

          <div class="match-detail-summary-side">
            <div class="match-detail-stats-strip">
              <div class="match-detail-stat">
                <span class="match-detail-stat-label">输出</span>
                <span class="match-detail-stat-value font-number">
                  {{ formatCompactNumber(mySummary.stats.totalDamageDealtToChampions) }}
                </span>
              </div>
              <span class="match-detail-stat-divider" />
              <div class="match-detail-stat">
                <span class="match-detail-stat-label">承伤</span>
                <span class="match-detail-stat-value font-number">
                  {{ formatCompactNumber(mySummary.stats.totalDamageTaken) }}
                </span>
              </div>
              <span class="match-detail-stat-divider" />
              <div class="match-detail-stat">
                <span class="match-detail-stat-label">推塔</span>
                <span class="match-detail-stat-value font-number">
                  {{ formatCompactNumber(mySummary.stats.damageDealtToTurrets) }}
                </span>
              </div>
            </div>

            <n-tooltip trigger="hover" placement="bottom-end">
              <template #trigger>
                <!--
                  进行中刻意不使用 :loading —— naive-ui Button 在 loading 态
                  根本不 emit click（Button.mjs:146），会让"进行中"意外等价于
                  "永久不可点"。这里只用 disabled 表达真正的不可用（客户端没开、
                  版本不符等），进行中靠 spin 图标与文案表达，语义不混。
                -->
                <n-button
                  size="small"
                  secondary
                  class="match-detail-replay-button"
                  :disabled="!replay.canPlay.value"
                  @click="replay.play"
                >
                  <template #icon>
                    <n-spin v-if="replay.busy.value" :size="14" />
                    <n-icon v-else><PlayCircleOutline /></n-icon>
                  </template>
                  {{ replay.buttonLabel.value }}
                </n-button>
              </template>
              {{ replay.disabledReason.value || '在游戏客户端中观看本局回放' }}
            </n-tooltip>

            <n-tooltip trigger="hover" placement="bottom-end">
              <template #trigger>
                <n-button
                  size="small"
                  secondary
                  type="info"
                  class="match-detail-ai-button"
                  @click="openReview()"
                >
                  <template #icon>
                    <n-icon><SparklesOutline /></n-icon>
                  </template>
                  复盘
                </n-button>
              </template>
              对位、经济曲线、阵亡责任、出装对比 + AI 点评
            </n-tooltip>
          </div>
        </div>

        <n-tabs
          :value="activeTab"
          type="line"
          size="small"
          class="match-detail-tabs"
          @update:value="activeTab = $event"
        >
          <n-tab name="board">记分板</n-tab>
          <n-tab name="review">复盘</n-tab>
        </n-tabs>

        <!-- Team Sections -->
        <div v-show="activeTab === 'board'" class="match-detail-body match-detail-body--board">
          <section
            v-for="team in teamSections"
            :key="team.teamId"
            class="match-detail-team-section"
            :class="sideOf(team.teamId) && `match-detail-team-section--${sideOf(team.teamId)!.key}`"
            :data-side="sideOf(team.teamId)?.key"
          >
            <div class="match-detail-team-header" :class="team.headerClass">
              <div class="match-detail-team-title-wrap">
                <span class="match-detail-team-accent" />
                <span class="match-detail-team-title">{{ team.title }}</span>
                <span
                  v-if="sideOf(team.teamId)"
                  class="match-detail-side-pill"
                  :class="`match-detail-side-pill--${sideOf(team.teamId)!.key}`"
                  data-test="side-pill"
                  >{{ sideOf(team.teamId)!.label }}</span
                >
                <span class="match-detail-team-subtitle font-number">
                  {{ team.kills }}/{{ team.deaths }}/{{ team.assists }} ·
                  {{ formatCompactNumber(team.gold) }} 金币
                </span>
              </div>
              <div class="match-detail-team-subtitle font-number">
                输出 {{ formatCompactNumber(team.damage) }} · 承伤
                {{ formatCompactNumber(team.taken) }}
              </div>
            </div>

            <div class="match-detail-team-card">
              <div class="match-detail-column-header">
                <span>玩家</span>
                <span class="match-detail-header-right">简评</span>
                <span>技能 / {{ usesAugments ? '海克斯' : '符文' }} / 装备</span>
                <span class="match-detail-header-right">KDA</span>
                <span class="match-detail-header-right">金钱</span>
                <span class="match-detail-header-right">补兵</span>
                <span class="match-detail-header-right">推塔 / 伤转</span>
                <span class="match-detail-header-right">参团 / 视野</span>
                <span class="match-detail-bars-header">输出 / 承伤 / 治疗 · 队内占比</span>
              </div>

              <div class="match-detail-team-rows">
                <div
                  v-for="player in team.players"
                  :key="player.participantId"
                  class="match-detail-row"
                  :class="{ 'match-detail-row-me': player.isMe }"
                >
                  <div class="match-detail-player-cell">
                    <div class="match-detail-player-main">
                      <LazyImg
                        class="match-detail-player-avatar"
                        :src="assetPrefix + '/champion/' + player.championId"
                        alt="champion"
                      />
                      <!-- 段位：固定宽度占位——即便无数据/未定级/请求失败也不渲染内容，
                           但槽位一直在，避免十行名字因为有的有段位、有的没有而参差不齐 -->
                      <div class="match-detail-player-rank">
                        <n-tooltip v-if="playerTier(player)" trigger="hover" placement="top">
                          <template #trigger>
                            <span class="match-detail-rank-badge">
                              <img
                                :src="playerTier(player)?.imgUrl"
                                class="match-detail-rank-icon"
                                alt="段位"
                              />
                              <span class="match-detail-rank-text">{{
                                playerTier(player)?.shortText
                              }}</span>
                            </span>
                          </template>
                          {{ playerTier(player)?.tooltipText }}
                        </n-tooltip>
                      </div>
                      <div class="match-detail-player-text">
                        <div class="match-detail-player-text-row">
                          <n-tooltip v-if="player.mvpTag" trigger="hover" placement="top">
                            <template #trigger>
                              <span
                                class="match-detail-mvp-chip"
                                :class="
                                  player.mvpTag === 'MVP'
                                    ? 'match-detail-mvp-chip--mvp'
                                    : 'match-detail-mvp-chip--svp'
                                "
                                >{{ player.mvpTag }}</span
                              >
                            </template>
                            {{ player.win ? '胜方' : '败方' }}简评最高
                          </n-tooltip>
                          <span class="match-detail-player-display">{{ player.displayName }}</span>
                          <n-button
                            text
                            size="tiny"
                            class="match-detail-player-copy"
                            @click.stop="copy(player.displayName)"
                          >
                            <template #icon>
                              <n-icon><CopyOutline /></n-icon>
                            </template>
                          </n-button>
                          <span v-if="player.puuid" @click.stop>
                            <PlayerNoteBadge
                              :puuid="player.puuid"
                              :game-name="player.gameName"
                              :tag-line="player.tagLine"
                              :encounter="buildEncounter(player)"
                              size="normal"
                            />
                          </span>
                          <n-tag v-if="player.isMe" size="small" :bordered="false" type="success"
                            >我</n-tag
                          >
                          <n-tooltip trigger="hover" placement="top">
                            <template #trigger>
                              <n-button
                                quaternary
                                circle
                                size="tiny"
                                class="match-detail-player-ai-trigger"
                                @click.stop="openReview(player.participantId, true)"
                              >
                                <template #icon>
                                  <n-icon><SparklesOutline /></n-icon>
                                </template>
                              </n-button>
                            </template>
                            AI 单人分析
                          </n-tooltip>
                        </div>
                        <div class="match-detail-badge-row">
                          <n-tooltip
                            v-for="badge in player.badges"
                            :key="badge.key"
                            trigger="hover"
                            placement="top"
                          >
                            <template #trigger>
                              <span class="match-detail-badge-icon" :class="badge.className">
                                <n-icon :size="10">
                                  <component :is="badge.icon" />
                                </n-icon>
                              </span>
                            </template>
                            {{ badge.label }}
                          </n-tooltip>
                        </div>
                      </div>
                    </div>
                  </div>

                  <button
                    v-if="player.score !== null"
                    type="button"
                    class="match-detail-rating font-number"
                    :class="
                      player.score >= 8
                        ? 'match-detail-rating--great'
                        : player.score >= 5
                          ? 'match-detail-rating--good'
                          : ''
                    "
                    :title="`${player.scoreLabel} · 终局表现百分位 ÷ 10，纳入时间线后可能变化。点击查看该玩家复盘`"
                    @click.stop="openReview(player.participantId)"
                  >
                    {{ player.score.toFixed(1) }}
                  </button>
                  <span v-else class="match-detail-header-right">—</span>
                  <div class="match-detail-build-cell">
                    <div class="match-detail-build-topline">
                      <div class="match-detail-spells">
                        <n-tooltip
                          v-for="(spellId, index) in [player.spell1Id, player.spell2Id]"
                          :key="`${player.participantId}-spell-${spellId}-${index}`"
                          trigger="hover"
                          placement="top"
                          :disabled="!assets.detailOf('spell', spellId)"
                        >
                          <template #trigger>
                            <img
                              :src="assets.srcOf('spell', spellId)"
                              class="match-detail-spell-icon"
                              alt="spell"
                              loading="lazy"
                              decoding="async"
                            />
                          </template>
                          <AssetTooltipContent
                            v-if="assets.detailOf('spell', spellId)"
                            :icon-src="assets.srcOf('spell', spellId)"
                            :name="assets.detailOf('spell', spellId)?.name ?? ''"
                            :description="assets.detailOf('spell', spellId)?.description ?? ''"
                          />
                        </n-tooltip>
                      </div>
                      <!-- 符文/海克斯都跟 spells 同行 (密集布局) -->
                      <div class="match-detail-perks">
                        <n-tooltip
                          v-for="(perkId, index) in displayedPerkIds(player.stats)"
                          :key="`${player.participantId}-perk-${perkId}-${index}`"
                          trigger="hover"
                          placement="top"
                          :disabled="!usesAugments && !assets.detailOf('perk', perkId)"
                        >
                          <template #trigger>
                            <span
                              v-if="usesAugments"
                              :class="[
                                'match-detail-augment-icon-shell',
                                augmentRarityClass(
                                  assets.detailOf('perk', perkId)?.rarity,
                                  'match-detail-augment'
                                )
                              ]"
                            >
                              <img
                                :src="assets.srcOf('perk', perkId)"
                                class="match-detail-augment-icon"
                                alt="augment"
                                loading="lazy"
                                decoding="async"
                              />
                            </span>
                            <img
                              v-else
                              :src="assets.srcOf('perk', perkId)"
                              :class="[
                                'match-detail-perk-icon',
                                { 'match-detail-perk-icon-sub': index === 1 }
                              ]"
                              alt="perk"
                              loading="lazy"
                              decoding="async"
                            />
                          </template>
                          <AssetTooltipContent
                            :icon-src="assets.srcOf('perk', perkId)"
                            :name="
                              assets.detailOf('perk', perkId)?.name ??
                              (usesAugments ? `海克斯 #${perkId}` : `符文 #${perkId}`)
                            "
                            :description="assets.detailOf('perk', perkId)?.description ?? ''"
                            :rarity="assets.detailOf('perk', perkId)?.rarity"
                          />
                        </n-tooltip>
                      </div>
                    </div>
                    <div class="match-detail-items">
                      <template
                        v-for="(itemId, index) in itemIds(player.stats)"
                        :key="`${player.participantId}-${index}`"
                      >
                        <n-tooltip
                          v-if="itemId > 0"
                          trigger="hover"
                          placement="top"
                          :disabled="!assets.detailOf('item', itemId)"
                        >
                          <template #trigger>
                            <img
                              :src="assets.srcOf('item', itemId)"
                              class="match-detail-item-icon"
                              :class="{ 'match-detail-item-trinket': index === 6 }"
                              alt="item"
                              loading="lazy"
                              decoding="async"
                            />
                          </template>
                          <AssetTooltipContent
                            v-if="assets.detailOf('item', itemId)"
                            :icon-src="assets.srcOf('item', itemId)"
                            :name="assets.detailOf('item', itemId)?.name ?? ''"
                            :description="assets.detailOf('item', itemId)?.description ?? ''"
                          />
                        </n-tooltip>
                        <!-- 空装备格：内凹暗槽占位，而非黑块（黑块像图片加载失败） -->
                        <span
                          v-else
                          class="match-detail-item-empty"
                          :class="{ 'match-detail-item-trinket': index === 6 }"
                        />
                      </template>
                    </div>
                  </div>

                  <div class="match-detail-value-cell match-detail-kda-value-cell">
                    <div class="match-detail-kda-line font-number">
                      <span>{{ player.stats.kills }}</span>
                      <span class="match-detail-kda-separator">/</span>
                      <span :style="{ color: deathsColor(player.stats.deaths, isDark) }">{{
                        player.stats.deaths
                      }}</span>
                      <span class="match-detail-kda-separator">/</span>
                      <span>{{ player.stats.assists }}</span>
                    </div>
                    <div
                      class="match-detail-cell-sub font-number"
                      :style="{ color: kdaColor(kdaRatio(player.stats), isDark) }"
                    >
                      {{ kdaRatio(player.stats).toFixed(1) }} KDA
                    </div>
                  </div>
                  <div class="match-detail-value-cell">
                    <div class="font-number">
                      {{ formatCompactNumber(player.stats.goldEarned) }}
                    </div>
                    <div class="match-detail-cell-sub font-number">
                      {{ goldPerMin(player.stats) }}/分
                    </div>
                  </div>
                  <div class="match-detail-value-cell">
                    <div class="font-number">{{ totalCs(player.stats) }}</div>
                    <div class="match-detail-cell-sub font-number">
                      {{ csPerMin(player.stats) }}/分
                    </div>
                  </div>
                  <div class="match-detail-value-cell">
                    <div class="font-number">
                      {{ formatCompactNumber(player.stats.damageDealtToTurrets) }}
                    </div>
                    <div
                      class="match-detail-cell-sub font-number"
                      title="伤害转化率 = 对英雄伤害 ÷ 获得金币"
                    >
                      {{
                        formatDamageConversion(
                          player.stats.totalDamageDealtToChampions,
                          player.stats.goldEarned
                        )
                      }}
                    </div>
                  </div>

                  <div class="match-detail-value-cell" data-test="participation-cell">
                    <div class="font-number">
                      {{
                        player.participation === null ? '—' : `${Math.round(player.participation)}%`
                      }}
                    </div>
                    <div class="match-detail-cell-sub font-number">
                      {{ player.vision === null ? '—' : `视野 ${player.vision}` }}
                    </div>
                  </div>

                  <!-- 输出/承伤/治疗：按全场最大值刻度的横向对比条（一眼看出谁 carry） -->
                  <div class="match-detail-bars-cell">
                    <n-tooltip
                      v-for="bar in playerBars(player)"
                      :key="`${player.participantId}-${bar.key}`"
                      trigger="hover"
                      placement="left"
                    >
                      <template #trigger>
                        <div class="match-detail-bar-row">
                          <span class="match-detail-bar-value font-number">{{
                            bar.valueText
                          }}</span>
                          <span class="match-detail-bar-track">
                            <span
                              class="match-detail-bar-fill"
                              :class="bar.fillClass"
                              :style="{ width: bar.width }"
                            />
                          </span>
                          <span class="match-detail-bar-share font-number">{{
                            bar.shareText
                          }}</span>
                        </div>
                      </template>
                      {{ bar.tooltip }}
                    </n-tooltip>
                  </div>
                </div>
              </div>
            </div>
          </section>
        </div>

        <!-- 复盘：首次切到该标签才挂载（打开即生成整局点评），之后 v-show 保留状态 -->
        <div
          v-if="reviewMounted"
          v-show="activeTab === 'review'"
          class="match-detail-body match-detail-body--review"
        >
          <ReviewTab ref="reviewTab" :game="game" />
        </div>
      </div>
    </div>
  </div>
  <div v-else class="match-detail-empty-state">
    <span class="match-detail-empty-title">暂无对局详情</span>
    <span class="match-detail-empty-copy">回到战绩页重新打开一场对局即可。</span>
  </div>
</template>

<script lang="ts" setup>
import { computed, nextTick, ref, watch, onMounted, toRef } from 'vue'
import { CopyOutline, PlayCircleOutline, SparklesOutline } from '@vicons/ionicons5'
import { NButton, NIcon, NTab, NTabs, NTag, NTooltip } from 'naive-ui'
import { invoke } from '@tauri-apps/api/core'
import { useCopy } from '@renderer/composables/useCopy'

import { useTheme } from '@renderer/composables/useTheme'
import { assetPrefix } from '@renderer/services/http'
import type { Game, ParticipantStats } from '@renderer/types/domain/match'
import type { Summoner } from '@renderer/types/domain/player'
import AssetTooltipContent from './AssetTooltipContent.vue'
import ReviewTab from './review/ReviewTab.vue'
import LazyImg from '@renderer/components/common/LazyImg.vue'
import PlayerNoteBadge from '@renderer/components/common/PlayerNoteBadge.vue'
import { deathsColor, kdaColor } from '@renderer/utils/colors'
import { formatCompactNumber, formatDamageConversion } from '@renderer/utils/format'
import { augmentRarityClass } from '@renderer/utils/augment'
import { useRecordAssets } from '@renderer/composables/useRecordAssets'
import {
  useMatchDetailPlayers,
  type DetailPlayer
} from '@renderer/composables/useMatchDetailPlayers'
import { useMatchReplay } from '@renderer/composables/useMatchReplay'
import { useMatchPlayerRanks } from '@renderer/composables/useMatchPlayerRanks'
import type { OneGamePlayer } from '@renderer/types/domain/analysis'

const props = defineProps<{ game: Game | null }>()

const { isDark } = useTheme()

const currentSummoner = ref<Summoner | null>(null)

/** 优先使用当前登录用户匹配"我"，未获取到则回退到 game 的第一个参与者 */
const currentPlayerKey = computed(() => {
  if (currentSummoner.value) {
    return `${currentSummoner.value.gameName}#${currentSummoner.value.tagLine}`
  }
  const identity = props.game?.participantIdentities?.[0]?.player
  if (!identity) return ''
  return `${identity.gameName}#${identity.tagLine}`
})

const gameRef = toRef(() => props.game)
const { detailPlayers, mySummary, teamSections } = useMatchDetailPlayers(gameRef, currentPlayerKey)

/** teamId 100 = 蓝方，200 = 红方；斗魂等 subteam 编号（1~4）无阵营，返回 null */
function sideOf(teamId: number): { key: 'blue' | 'red'; label: string } | null {
  if (teamId === 100) return { key: 'blue', label: '蓝方' }
  if (teamId === 200) return { key: 'red', label: '红方' }
  return null
}
const replay = useMatchReplay(gameRef)
const assets = useRecordAssets()
const { copy } = useCopy()
// 段位跟随本局队列（440 灵活组排 / 其余单双排），语义与 useSessionTiers 的 pickQueueInfo 一致
const { tiersByPuuid } = useMatchPlayerRanks(detailPlayers, () => props.game?.queueId)

/** 某玩家的段位展示数据；无数据/未定级/请求失败/加载中统一返回 null（模板据此不渲染，只占位） */
function playerTier(player: DetailPlayer) {
  return tiersByPuuid.value[player.puuid] ?? null
}

function totalCs(stats: ParticipantStats) {
  return stats.totalMinionsKilled + stats.neutralMinionsKilled
}
function kdaRatio(stats: ParticipantStats) {
  return (stats.kills + stats.assists) / Math.max(1, stats.deaths)
}
function kdaRatioLabel(stats: ParticipantStats) {
  return `${kdaRatio(stats).toFixed(1)} KDA`
}
function itemIds(stats: ParticipantStats) {
  return [stats.item0, stats.item1, stats.item2, stats.item3, stats.item4, stats.item5, stats.item6]
}

/** 每分钟补兵（一位小数）；时长缺失时按 1 分钟兜底避免除零 */
function csPerMin(stats: ParticipantStats) {
  const minutes = Math.max(1, (props.game?.gameDuration ?? 60) / 60)
  return (totalCs(stats) / minutes).toFixed(1)
}

/** 每分钟金钱（整数）；与补兵/分同一口径 */
function goldPerMin(stats: ParticipantStats) {
  const minutes = Math.max(1, (props.game?.gameDuration ?? 60) / 60)
  return Math.round(stats.goldEarned / minutes)
}

/** 全场（双方 10 人）各项最大值——对比条的刻度，谁 carry 一眼可见 */
const gameMax = computed(() => {
  let damage = 1
  let taken = 1
  let heal = 1
  for (const p of detailPlayers.value) {
    damage = Math.max(damage, p.stats.totalDamageDealtToChampions)
    taken = Math.max(taken, p.stats.totalDamageTaken)
    heal = Math.max(heal, p.stats.totalHeal)
  }
  return { damage, taken, heal }
})

/** 单名玩家的三根对比条（输出/承伤/治疗）：宽度按全场最大值刻度，队内占比常显在条右侧 */
function playerBars(player: DetailPlayer) {
  const s = player.stats
  const m = gameMax.value
  const mk = (
    key: string,
    label: string,
    value: number,
    max: number,
    fillClass: string,
    teamPct: number
  ) => ({
    key,
    label,
    valueText: formatCompactNumber(value),
    shareText: `${teamPct}%`,
    width: `${Math.max(3, Math.round((value / max) * 100))}%`,
    fillClass,
    tooltip: `${label} ${value.toLocaleString()} · 占己方 ${teamPct}%`
  })
  return [
    mk(
      'damage',
      '输出',
      s.totalDamageDealtToChampions,
      m.damage,
      'match-detail-bar-fill--damage',
      player.teamRelative.damage
    ),
    mk(
      'taken',
      '承伤',
      s.totalDamageTaken,
      m.taken,
      'match-detail-bar-fill--taken',
      player.teamRelative.taken
    ),
    mk('heal', '治疗', s.totalHeal, m.heal, 'match-detail-bar-fill--heal', player.teamRelative.heal)
  ]
}
function playerAugmentIds(stats: ParticipantStats) {
  return [
    stats.playerAugment1,
    stats.playerAugment2,
    stats.playerAugment3,
    stats.playerAugment4,
    stats.playerAugment5,
    stats.playerAugment6
  ].filter(id => id > 0)
}
function displayedPerkIds(stats: ParticipantStats) {
  if (usesAugments.value) {
    const ids = playerAugmentIds(stats)
    if (ids.length > 0) return ids
  }
  return [stats.perk0, stats.perkSubStyle].filter(id => id > 0)
}

const formattedDate = computed(() => {
  if (!props.game) return ''
  return new Intl.DateTimeFormat('zh-CN', {
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    hour12: false
  }).format(new Date(props.game.gameCreationDate))
})

/**
 * 由某玩家 + 当前对局拼出一条"遇见记录"（{@link OneGamePlayer}），
 * 保存备注时并入该玩家的遇见列表，复刻"遇见过"效果。
 * @param player - 详情页玩家
 */
function buildEncounter(player: DetailPlayer): OneGamePlayer | undefined {
  const g = props.game
  if (!g || !player.puuid) return undefined
  return {
    gameCreatedAt: g.gameCreationDate,
    index: 0,
    gameId: g.gameId,
    puuid: player.puuid,
    gameName: player.gameName,
    tagLine: player.tagLine,
    championId: player.championId,
    win: player.win,
    kills: player.stats.kills,
    deaths: player.stats.deaths,
    assists: player.stats.assists,
    isMyTeam: player.teamId === mySummary.value?.teamId,
    queueIdCn: g.queueName ?? ''
  }
}

const durationLabel = computed(() => {
  if (!props.game) return ''
  const minutes = Math.floor(props.game.gameDuration / 60)
  const seconds = props.game.gameDuration % 60
  return `${minutes}分${seconds.toString().padStart(2, '0')}秒`
})

const usesAugments = computed(() => {
  if (!props.game) return false
  // 斗魂所有变种（CHERRY）或海克斯大乱斗（2400）都使用 augment 系统
  const isAugmentMode = props.game.gameMode === 'CHERRY' || props.game.queueId === 2400
  if (!isAugmentMode) return false
  return detailPlayers.value.some(p => playerAugmentIds(p.stats).length > 0)
})

/** 记分板 / 复盘标签 */
const activeTab = ref<'board' | 'review'>('board')
/** 复盘标签是否已挂载（首次打开才挂载，避免没看复盘也拉时间线、烧 AI 调用） */
const reviewMounted = ref(false)
const reviewTab = ref<InstanceType<typeof ReviewTab> | null>(null)

watch(activeTab, tab => {
  if (tab === 'review') reviewMounted.value = true
})

/**
 * 切到复盘标签；带 participantId 时选中该玩家（withAi 同时生成其单人点评）。
 * 首次挂载需等一帧拿到 ReviewTab 实例。
 */
async function openReview(participantId?: number, withAi = false): Promise<void> {
  activeTab.value = 'review'
  reviewMounted.value = true
  if (participantId === undefined) return
  await nextTick()
  reviewTab.value?.focusPlayer(participantId, withAi)
}

function loadAssetsIfNeeded() {
  if (!props.game) return
  const itemIdsToLoad = new Set<number>()
  const perkIdsToLoad = new Set<number>()
  const spellIdsToLoad = new Set<number>()
  for (const player of detailPlayers.value) {
    for (const id of itemIds(player.stats)) if (id > 0) itemIdsToLoad.add(id)
    for (const id of displayedPerkIds(player.stats)) perkIdsToLoad.add(id)
    if (player.spell1Id > 0) spellIdsToLoad.add(player.spell1Id)
    if (player.spell2Id > 0) spellIdsToLoad.add(player.spell2Id)
  }
  assets.preload([
    { kind: 'item', ids: [...itemIdsToLoad] },
    { kind: 'perk', ids: [...perkIdsToLoad] },
    { kind: 'spell', ids: [...spellIdsToLoad] }
  ])
}

/**
 * 首屏数据就绪：当前召唤师决定「我」是谁（头部主角与「我」行高亮），
 * 详情窗据此决定何时亮出，避免亮窗后头部再换人。
 *
 * 两队同帧渲染（原 80ms 分批已移除）：详情窗在隐藏状态下完成首屏，分批错峰
 * 反而会让败方在亮窗后才插入；图片仍经 LazyImg 淡入，尺寸固定不挤布局。
 */
let resolveReady: () => void = () => {}
const ready = new Promise<void>(resolve => {
  resolveReady = resolve
})

onMounted(async () => {
  try {
    currentSummoner.value = await invoke<Summoner>('get_my_summoner')
  } catch (error) {
    console.error('获取当前用户信息失败:', error)
  } finally {
    resolveReady()
  }
  loadAssetsIfNeeded()
})

watch(
  () => props.game?.gameId,
  () => {
    loadAssetsIfNeeded()
  },
  { immediate: true }
)

defineExpose({
  /** 首屏数据（「我」已确定）就绪后 resolve；失败也会 resolve，不阻塞亮窗 */
  whenReady: (): Promise<void> => ready
})
</script>

<style scoped>
.match-detail-page {
  width: 100%;
  height: 100%;
  padding: var(--space-2) var(--space-4) var(--space-4);
  box-sizing: border-box;
  background: var(--bg-base);
}

.match-detail-modal {
  width: 100%;
  height: 100%;
  max-height: none;
  padding: 0;
  overflow: hidden;
  border: 1px solid var(--border-subtle);
  border-radius: var(--radius-lg);
  box-sizing: border-box;
  color: var(--text-primary);
  background:
    radial-gradient(
      circle at top left,
      color-mix(in srgb, var(--semantic-win) calc(14% * var(--fx-wash)), transparent),
      transparent 28%
    ),
    radial-gradient(
      circle at top right,
      color-mix(in srgb, var(--accent-blue) calc(16% * var(--fx-wash)), transparent),
      transparent 32%
    ),
    var(--bg-base);
}

.match-detail-shell {
  display: flex;
  flex-direction: column;
  height: 100%;
}

.match-detail-header {
  --hdr-color: var(--semantic-win);
  position: relative;
  overflow: hidden;
  /* 头部是固定内容区，绝不参与压缩：它是 .match-detail-shell（flex column, height:100%）
     的子项，默认 flex-shrink:1 会在窗口高度不足时被挤扁。一旦挤扁，比左栏更高的右侧
     按钮列（统计条 + 观看回放 + 复盘）就会超出头部，被上面的 overflow:hidden
     裁掉底部——表现为「复盘」按钮缺一截。窗口越矮越明显。
     该滚动的是下面的正文区，不是头部。 */
  flex-shrink: 0;
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto;
  align-items: center;
  gap: var(--space-8);
  padding: var(--space-10) var(--space-12);
  border-bottom: 1px solid var(--border-subtle);
  /* 头部表面：暗色一层极轻渐变与正文分层，亮色为白卡面（token 见 global.css） */
  background: var(--detail-header-bg);
}

.match-detail-header--win {
  --hdr-color: var(--semantic-win);
}

.match-detail-header--loss {
  --hdr-color: var(--semantic-loss);
}

/* 胜负环境光：左上角一团结果色的径向光晕——不依赖英雄图明暗，始终可见且克制 */
.match-detail-header::before {
  content: '';
  position: absolute;
  inset: 0;
  background: radial-gradient(
    120% 190% at 7% 18%,
    color-mix(in srgb, var(--hdr-color) calc(17% * var(--fx-wash)), transparent),
    transparent 56%
  );
  pointer-events: none;
}

/* 氛围底图：英雄图放大重模糊、向右渐隐——页面级环境光，非组件毛玻璃 */
.match-detail-header-ambient {
  /* 源图仅 128px：重模糊会糊成看不见的色雾。改为"幽灵浮雕"——
     大尺寸 + 轻模糊保留轮廓 + 径向渐隐，英雄的脸若隐若现衬在标题后 */
  position: absolute;
  left: -36px;
  top: 50%;
  transform: translateY(-50%);
  width: 300px;
  height: 300px;
  object-fit: cover;
  filter: blur(2px) brightness(1.3) saturate(1.15);
  /* 亮色 --fx-ambient=0：白底上的英雄虚影读作脏污，整体隐去 */
  opacity: calc(0.3 * var(--fx-ambient));
  pointer-events: none;
  -webkit-mask-image: radial-gradient(circle at 34% 50%, rgba(0, 0, 0, 0.9) 22%, transparent 68%);
  mask-image: radial-gradient(circle at 34% 50%, rgba(0, 0, 0, 0.9) 22%, transparent 68%);
}

.match-detail-header-main,
.match-detail-summary-side {
  position: relative;
  z-index: 1;
}

/* 结果徽章：色字 + 淡底 + 内描边微光，比通用 tag 更有份量 */
.match-detail-result-pill {
  --result-color: var(--semantic-win);
  padding: var(--space-2) var(--space-10);
  border-radius: var(--radius-pill);
  font-size: var(--font-size-sm);
  font-weight: 700;
  letter-spacing: 0.08em;
  color: var(--result-color);
  background: color-mix(in srgb, var(--result-color) 13%, transparent);
  box-shadow:
    inset 0 0 0 1px color-mix(in srgb, var(--result-color) 38%, transparent),
    0 0 12px color-mix(in srgb, var(--result-color) calc(16% * var(--fx-glow)), transparent);
}

.match-detail-result-pill--win {
  --result-color: var(--semantic-win);
}

.match-detail-result-pill--loss {
  --result-color: var(--semantic-loss);
}

.match-detail-title-row {
  display: flex;
  align-items: center;
  gap: 5px; /* 标签之间紧凑间距,介于 4 和 6 */
  margin-bottom: var(--space-4);
}

.match-detail-queue {
  font-size: var(--font-size-xl);
  font-weight: 700;
  color: var(--text-primary);
}

.match-detail-meta {
  color: var(--text-secondary);
  font-size: var(--font-size-xs);
}

.match-detail-player-row {
  display: flex;
  align-items: center;
  gap: 7px; /* 头像与文字间距,介于 6 和 8 */
}

.match-detail-hero {
  /* 头部主视觉，比正文头像大一档；设计宽 1280 下的定值，整体缩放见 useDetailZoom */
  width: 50px;
  height: 50px;
  border-radius: var(--radius-lg);
  border: 1px solid var(--border-subtle);
  display: block;
}

/* 胜负色环：双层描边（内深外发光），头部一眼读出结果 */
.match-detail-hero--win {
  border-color: color-mix(in srgb, var(--semantic-win) 55%, transparent);
  box-shadow:
    0 0 0 1px color-mix(in srgb, var(--semantic-win) 25%, transparent),
    0 0 14px color-mix(in srgb, var(--semantic-win) calc(22% * var(--fx-glow)), transparent);
}

.match-detail-hero--loss {
  border-color: color-mix(in srgb, var(--semantic-loss) 50%, transparent);
  box-shadow:
    0 0 0 1px color-mix(in srgb, var(--semantic-loss) 22%, transparent),
    0 0 14px color-mix(in srgb, var(--semantic-loss) calc(18% * var(--fx-glow)), transparent);
}

.match-detail-player-copy {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
}

.match-detail-player-name {
  /* 设计宽 1280 下的定值；整体缩放见 useDetailZoom */
  font-size: 16px;
  font-weight: 700;
  color: var(--text-primary);
}

.match-detail-player-kda {
  display: flex;
  align-items: center;
  gap: 5px;
  flex-wrap: wrap;
  font-size: var(--font-size-sm);
  color: var(--text-primary);
}

.match-detail-kda-ratio {
  margin-left: var(--space-4);
  font-size: var(--font-size-xs);
  font-weight: 600;
}

/* 头部右侧：一条无边框统计带 + 一颗 AI 主按钮（替代旧的两层边框盒子） */
.match-detail-summary-side {
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: var(--space-6);
}

.match-detail-stats-strip {
  display: flex;
  align-items: center;
  gap: var(--space-10);
}

.match-detail-stat {
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 1px;
}

.match-detail-stat-label {
  color: var(--text-tertiary);
  font-size: var(--font-size-2xs);
  letter-spacing: 0.06em;
}

.match-detail-stat-value {
  font-size: var(--font-size-md);
  font-weight: 700;
  color: var(--text-primary);
  font-variant-numeric: tabular-nums;
}

.match-detail-stat-divider {
  width: 1px;
  height: 22px;
  background: var(--border-subtle);
}

.match-detail-ai-button,
.match-detail-replay-button {
  -webkit-app-region: no-drag;
}

.match-detail-body {
  overflow: auto;
  padding: var(--space-8) var(--space-12) var(--space-10);
  display: flex;
  flex-direction: column;
  gap: var(--space-12);
}

.match-detail-tabs {
  flex-shrink: 0;
  padding: 0 var(--space-12);
}

/* 复盘标签自带卡片底色，正文区不再加列间距 */
.match-detail-body--review {
  display: block;
}

/*
 * 缩放只按记分板定：useDetailZoom 测量期间在缩放容器（详情窗）上挂 data-zoom-measuring，
 * 此时无视当前标签强制显示记分板、隐藏复盘（!important 压过 v-show 的内联 display:none）。
 * 同步测量后立即移除，不会被绘制。
 */
[data-zoom-measuring] .match-detail-body--board {
  display: flex !important;
}

[data-zoom-measuring] .match-detail-body--review {
  display: none !important;
}

/* 细滚动条，替代系统默认宽条 */
.match-detail-body::-webkit-scrollbar {
  width: 6px;
}

.match-detail-body::-webkit-scrollbar-thumb {
  border-radius: var(--radius-xs);
  background: color-mix(in srgb, var(--text-tertiary) 35%, transparent);
}

.match-detail-body::-webkit-scrollbar-thumb:hover {
  background: color-mix(in srgb, var(--text-tertiary) 55%, transparent);
}

.match-detail-body::-webkit-scrollbar-track {
  background: transparent;
}

/* 区块 = 排版式标签 + 卡片（去一层盒子：标题悬于卡片之上，不再是"卡片里的色条"） */
.match-detail-team-section {
  display: flex;
  flex-direction: column;
  gap: var(--space-4);
  flex-shrink: 0;
}

/* 红蓝方：区块左侧细色边 + 标题旁小药丸（颜色与复盘标签一致，见 global.css） */
.match-detail-team-section--blue {
  --side-color: var(--side-blue);
}

.match-detail-team-section--red {
  --side-color: var(--side-red);
}

.match-detail-team-section[data-side] {
  border-left: 3px solid var(--side-color);
  padding-left: var(--space-6);
}

.match-detail-side-pill {
  padding: 1px var(--space-6);
  border-radius: var(--radius-xs);
  font-size: var(--font-size-xs);
  font-weight: 600;
  color: var(--side-color);
  background: color-mix(in srgb, var(--side-color) 16%, transparent);
  border: 1px solid color-mix(in srgb, var(--side-color) 45%, transparent);
  line-height: 1.4;
}

.match-detail-team-card {
  border: 1px solid color-mix(in srgb, var(--border-subtle) 80%, transparent);
  border-radius: var(--radius-lg);
  overflow: hidden;
  background: var(--detail-team-card-bg);
  box-shadow: var(--detail-team-card-shadow);
}

/* 队伍标签行：色点 + 色字 + 数据，纯排版、无底无框 */
.match-detail-team-header {
  --team-color: var(--semantic-win);
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: var(--space-6);
  padding: 0 var(--space-4);
}

.match-detail-team-header-win {
  --team-color: var(--semantic-win);
}

.match-detail-team-header-loss {
  --team-color: var(--semantic-loss);
}

.match-detail-team-accent {
  width: 4px;
  height: 16px;
  border-radius: var(--radius-xs);
  background: var(--team-color);
  box-shadow: 0 0 8px color-mix(in srgb, var(--team-color) calc(55% * var(--fx-glow)), transparent);
  flex-shrink: 0;
}

.match-detail-team-title-wrap {
  display: flex;
  align-items: center;
  gap: var(--space-8);
}

.match-detail-team-title {
  font-size: var(--font-size-md);
  font-weight: 700;
  color: var(--team-color);
  letter-spacing: 0.02em;
}

.match-detail-team-subtitle {
  font-size: var(--font-size-xs);
  color: var(--text-secondary);
  font-variant-numeric: tabular-nums;
}

.match-detail-column-header,
.match-detail-row {
  display: grid;
  /* build 列锁定 216px：弹性只留给玩家列，避免中部出现大片死空间；
     数字列全部右对齐双行，主数值基线全表一条直线 */
  grid-template-columns: minmax(180px, 1fr) 40px 216px 78px 65px 58px 68px 56px 167px;
  gap: var(--space-6);
  align-items: center;
}

.match-detail-column-header {
  /* 水平 padding 与数据行统一 12px；透明底 + 发丝线，弱化表头存在感 */
  padding: var(--space-4) var(--space-12);
  color: var(--text-tertiary);
  font-size: var(--font-size-2xs);
  font-weight: 600;
  letter-spacing: 0.08em;
  background: var(--detail-column-header-bg);
  border-bottom: 1px solid var(--border-subtle);
  text-transform: none;
}

/* 表头数字列与数据行 text-align 对齐 */
.match-detail-header-right {
  text-align: right;
}

/* 条形区列头与条形区内容同步左缩进 */
.match-detail-bars-header {
  padding-left: var(--space-8);
}

.match-detail-team-rows {
  display: flex;
  flex-direction: column;
}

.match-detail-row {
  /* 垂直 6px 呼吸感 + 水平 12px 与列头统一 */
  padding: var(--space-6) var(--space-12);
  border-bottom: 1px solid color-mix(in srgb, var(--border-subtle) 50%, transparent);
  transition: background var(--dur-fast) var(--ease-expo);
  position: relative;
}

.match-detail-row:hover {
  background: var(--glass-bg-mid);
}

.match-detail-row:last-child {
  border-bottom: none;
}

/* "我" 行高亮：与主题 accent 同色系（wash + 左条），不再蓝绿混用 */
.match-detail-row-me {
  background: var(--detail-row-me-bg);
  box-shadow: inset 3px 0 0 0 var(--semantic-win);
}

.match-detail-row-me:hover {
  background: color-mix(in srgb, var(--semantic-win) 16%, transparent);
}

.match-detail-player-main {
  display: flex;
  align-items: center;
  gap: var(--space-6);
}

.match-detail-player-avatar {
  /* 密集模式；设计宽 1280 下的定值，整体缩放见 useDetailZoom */
  width: 33px;
  height: 33px;
  border-radius: var(--radius-md);
  border: 1px solid var(--border-subtle);
  flex-shrink: 0;
  display: block;
}

/* 段位：固定宽度占位列，插在头像和名字之间——「段位 → 名字」的阅读顺序，
   且即便没有数据（未定级/请求失败/加载中）也保留槽位，避免十行名字参差不齐。
   overflow:hidden 是兜底裁切——真正的溢出防护在文案源头（useMatchPlayerRanks.ts 的
   formatCompactTierText 对大师+ 段位省略 4 位数胜点），这里只是双保险：万一文案逻辑
   日后被改动又漏了这茬，也只会裁切/省略号，不会撑破槽位挤压右侧名字列 */
.match-detail-player-rank {
  width: 38px;
  flex-shrink: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  overflow: hidden;
}

.match-detail-rank-badge {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 1px;
  width: 100%;
  cursor: help;
}

.match-detail-rank-icon {
  /* 设计宽 1280 下的定值；整体缩放见 useDetailZoom */
  width: 21px;
  height: 21px;
  object-fit: contain;
  display: block;
}

/* 短文案如「钻石 IV」；灰度弱化，不与主名字抢视觉重量。
   overflow/ellipsis 是兜底：正常情况下不会触发（见上方 .match-detail-player-rank 注释） */
.match-detail-rank-text {
  font-size: var(--font-size-2xs);
  color: var(--text-tertiary);
  line-height: 1.2;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  max-width: 100%;
}

.match-detail-player-text {
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  /* 锁定两行高度：无徽章的行名字不再垂直居中漂移，
     全表玩家名保持同一条顶线（"歪"感的来源之一） */
  min-height: 34px;
  justify-content: flex-start;
}

.match-detail-player-text-row {
  display: flex;
  align-items: center;
  gap: 5px;
}

.match-detail-player-display {
  font-weight: 600;
  font-size: var(--font-size-sm);
  color: var(--text-primary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* 行内 AI 按钮：默认隐身，仅行 hover 时浮现——把每行常驻噪音降到最低 */
.match-detail-player-ai-trigger {
  --n-text-color: var(--text-secondary);
  opacity: 0;
  transition: opacity var(--dur-fast) var(--ease-expo);
}

.match-detail-row:hover .match-detail-player-ai-trigger {
  opacity: 1;
}

.match-detail-player-copy {
  --n-text-color: var(--text-tertiary);
  opacity: 0.6;
  transition: opacity var(--dur-fast) var(--ease-expo);
}

.match-detail-player-copy:hover {
  opacity: 1;
}

.match-detail-badge-row {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-4);
}

.match-detail-mvp-chip {
  --chip-color: var(--accent-gold);
  padding: 1px var(--space-6);
  border-radius: var(--radius-pill);
  font-size: var(--font-size-2xs);
  font-weight: 800;
  font-style: italic;
  letter-spacing: 0.04em;
  line-height: 1.3;
  color: var(--chip-color);
  background: color-mix(in srgb, var(--chip-color) 14%, transparent);
  box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--chip-color) 45%, transparent);
  flex-shrink: 0;
}

.match-detail-mvp-chip--mvp {
  --chip-color: var(--accent-gold);
}

.match-detail-mvp-chip--svp {
  --chip-color: #aab8c8;
}

.match-detail-player-text-row :deep(.n-tag) {
  color: var(--text-primary);
}

.match-detail-badge-icon {
  width: 16px;
  height: 16px;
  border-radius: var(--radius-pill);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  border: 1px solid var(--glass-border);
  box-shadow: var(--glass-highlight);
}

/* 战绩荣誉徽章配色：与战绩页 KDA/输出/承伤 色系一致 */
.match-detail-badge-kills {
  color: var(--accent-gold);
  background: color-mix(in srgb, var(--accent-gold) 14%, transparent);
}
.match-detail-badge-damage {
  color: var(--accent-gold-deep);
  background: color-mix(in srgb, var(--accent-gold-deep) 16%, transparent);
}
.match-detail-badge-assists {
  color: var(--semantic-win-bright);
  background: color-mix(in srgb, var(--semantic-win-bright) 14%, transparent);
}
.match-detail-badge-turrets {
  color: var(--accent-blue);
  background: color-mix(in srgb, var(--accent-blue) 14%, transparent);
}
.match-detail-badge-gold {
  color: var(--accent-gold);
  background: color-mix(in srgb, var(--accent-gold) 14%, transparent);
}
.match-detail-badge-taken {
  color: var(--semantic-loss-bright);
  background: color-mix(in srgb, var(--semantic-loss-bright) 14%, transparent);
}
.match-detail-badge-cs {
  color: var(--accent-blue);
  background: color-mix(in srgb, var(--accent-blue) 14%, transparent);
}

/* 多杀荣誉徽章：五杀金（底色更浓一档以示最高荣誉）/ 四杀琥珀 / 三杀蓝 */
.match-detail-badge-penta {
  color: var(--accent-gold);
  background: color-mix(in srgb, var(--accent-gold) 22%, transparent);
}
.match-detail-badge-quadra {
  color: var(--semantic-warn);
  background: color-mix(in srgb, var(--semantic-warn) 16%, transparent);
}
.match-detail-badge-triple {
  color: var(--accent-sky);
  background: color-mix(in srgb, var(--accent-sky) 14%, transparent);
}

.match-detail-build-cell {
  display: flex;
  flex-direction: column;
  /* 密集: topline 与 items 间距 4→2 */
  gap: var(--space-2);
}

.match-detail-build-topline {
  /* 技能+符文紧凑同组靠左——不再 space-between（会把符文推到列右缘，像悬空 bug） */
  display: flex;
  align-items: center;
  justify-content: flex-start;
  gap: var(--space-6);
}

.match-detail-spells {
  display: flex;
  gap: var(--space-2);
}

.match-detail-spell-icon,
.match-detail-item-icon,
.match-detail-perk-icon {
  /* 比旧 16 大一档，看得清图标细节；设计宽 1280 下的定值，整体缩放见 useDetailZoom */
  width: 19px;
  height: 19px;
  border-radius: var(--radius-control);
  border: 1px solid var(--border-subtle);
  background: var(--bg-elevated);
  object-fit: cover;
}

.match-detail-perks {
  display: flex;
  align-items: center;
  gap: var(--space-2);
}

.match-detail-augment-icon-shell {
  --augment-border: rgba(172, 185, 201, 0.42);
  --augment-background: linear-gradient(180deg, rgba(56, 65, 78, 0.92), rgba(27, 32, 41, 0.96));
  --augment-filter: none;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  /* 紧凑，比 spell/item/perk 小一圈；设计宽 1280 下的定值 */
  width: 17px;
  height: 17px;
  border-radius: var(--radius-control);
  border: 1px solid var(--augment-border);
  background: var(--augment-background);
  box-sizing: border-box;
  overflow: hidden;
}

.match-detail-augment-icon {
  /* 内图标跟 shell 同步；设计宽 1280 下的定值 */
  width: 12px;
  height: 12px;
  object-fit: contain;
  filter: var(--augment-filter);
}

.match-detail-augment-prismatic {
  --augment-border: rgba(187, 125, 255, 0.92);
  --augment-background: linear-gradient(180deg, rgba(123, 82, 214, 0.9), rgba(55, 34, 110, 0.98));
  --augment-filter: brightness(0) saturate(100%) invert(79%) sepia(31%) saturate(2173%)
    hue-rotate(225deg) brightness(102%) contrast(101%);
}

.match-detail-augment-gold {
  --augment-border: rgba(244, 198, 88, 0.92);
  --augment-background: linear-gradient(180deg, rgba(121, 90, 18, 0.9), rgba(62, 46, 8, 0.98));
  --augment-filter: brightness(0) saturate(100%) invert(82%) sepia(51%) saturate(590%)
    hue-rotate(354deg) brightness(103%) contrast(104%);
}

.match-detail-augment-silver {
  --augment-border: rgba(191, 205, 227, 0.88);
  --augment-background: linear-gradient(180deg, rgba(86, 103, 126, 0.9), rgba(39, 48, 61, 0.98));
  --augment-filter: brightness(0) saturate(100%) invert(93%) sepia(10%) saturate(418%)
    hue-rotate(176deg) brightness(103%) contrast(99%);
}

.match-detail-augment-bronze {
  --augment-border: rgba(197, 132, 89, 0.9);
  --augment-background: linear-gradient(180deg, rgba(118, 67, 35, 0.9), rgba(59, 33, 17, 0.98));
  --augment-filter: brightness(0) saturate(100%) invert(76%) sepia(31%) saturate(740%)
    hue-rotate(338deg) brightness(98%) contrast(94%);
}

.match-detail-augment-default {
  --augment-border: rgba(172, 185, 201, 0.42);
  --augment-background: linear-gradient(180deg, rgba(56, 65, 78, 0.92), rgba(27, 32, 41, 0.96));
  --augment-filter: none;
}

.match-detail-perk-icon-sub {
  opacity: 0.88;
}

.match-detail-items {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-2);
}

/* 空装备格：内凹暗槽，与实图标同尺寸——避免黑块被误读为图片加载失败 */
.match-detail-item-empty {
  /* 与实图标同尺寸（设计宽 1280 下的定值） */
  width: 19px;
  height: 19px;
  border-radius: var(--radius-control);
  border: 1px solid color-mix(in srgb, var(--border-subtle) 55%, transparent);
  background: color-mix(in srgb, var(--bg-elevated) 45%, transparent);
  box-sizing: border-box;
  flex-shrink: 0;
}

/* 饰品格（第 7 格）与前六格之间留出一档间距分组 */
.match-detail-item-trinket {
  margin-left: var(--space-4);
}

/* 数字单元格：统一右对齐 + 双行（主值 + 副行），全表共用一套结构。
   主值 sm 字号——数字要有存在感 */
.match-detail-value-cell {
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 1px;
  font-weight: 600;
  font-size: var(--font-size-sm);
  color: var(--text-primary);
  font-variant-numeric: tabular-nums;
  text-align: right;
}

.match-detail-kda-line {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
}

.match-detail-kda-separator {
  color: var(--text-tertiary);
}

/* 副行：每分钟/比值等次要信息，全列统一字号与色阶 */
.match-detail-cell-sub {
  font-size: var(--font-size-2xs);
  font-weight: 500;
  color: var(--text-tertiary);
  line-height: 1.2;
}

.match-detail-rating {
  justify-self: end;
  font-size: var(--font-size-md);
  font-weight: 700;
  color: var(--text-secondary);
  background: transparent;
  border: 0;
  padding: 4px 0 4px 4px;
  cursor: pointer;
}
.match-detail-rating:hover {
  text-decoration: underline;
}
.match-detail-rating--good {
  color: var(--accent-sky);
}
.match-detail-rating--great {
  color: var(--accent-gold);
}

/* 输出/承伤/治疗对比条：值 + 按全场最大值刻度的横向条。
   左侧留一档缩进，与推塔数字列拉开——两簇数字不贴身（拥挤感来源之一） */
.match-detail-bars-cell {
  display: flex;
  flex-direction: column;
  gap: 3px;
  padding-left: var(--space-8);
}

.match-detail-bar-row {
  /* 标签不逐行重复（列头已说明），色彩+顺序+tooltip 即可辨识——条更长更干净 */
  display: grid;
  grid-template-columns: 44px 1fr 26px;
  align-items: center;
  gap: var(--space-4);
}

/* 队内占比：常显，不依赖悬浮提示 */
.match-detail-bar-share {
  font-size: var(--font-size-2xs);
  color: var(--text-tertiary);
  text-align: right;
  font-variant-numeric: tabular-nums;
  line-height: 1;
}

.match-detail-bar-value {
  font-size: var(--font-size-2xs);
  font-weight: 600;
  color: var(--text-secondary);
  text-align: right;
  font-variant-numeric: tabular-nums;
  line-height: 1;
}

.match-detail-bar-track {
  height: 4px;
  border-radius: var(--radius-xs);
  background: var(--track-bg);
  overflow: hidden;
}

.match-detail-bar-fill {
  display: block;
  height: 100%;
  border-radius: var(--radius-xs);
  transition: width var(--dur-normal) var(--ease-expo);
}

/* 三色与旧图标底色同系：输出琥珀 / 承伤蓝 / 治疗绿 */
.match-detail-bar-fill--damage {
  background: linear-gradient(
    90deg,
    color-mix(in srgb, var(--accent-gold-deep) 55%, transparent),
    color-mix(in srgb, var(--accent-gold-deep) 95%, transparent)
  );
}

.match-detail-bar-fill--taken {
  background: linear-gradient(
    90deg,
    color-mix(in srgb, var(--accent-blue) 50%, transparent),
    color-mix(in srgb, var(--accent-blue) 92%, transparent)
  );
}

.match-detail-bar-fill--heal {
  background: linear-gradient(90deg, rgba(88, 182, 109, 0.5), rgba(88, 182, 109, 0.92));
}

.match-detail-empty-state {
  width: 100%;
  height: 100%;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: var(--space-8);
  color: var(--text-secondary);
  background: var(--bg-base);
}

.match-detail-empty-title {
  color: var(--text-primary);
  font-size: var(--font-size-xl);
  font-weight: 700;
}

.match-detail-empty-copy {
  font-size: var(--font-size-sm);
}
</style>
