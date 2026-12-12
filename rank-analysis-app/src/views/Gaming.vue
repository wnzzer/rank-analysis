<!--
  注意：本组件被 Framework 的 <Transition mode="out-in"> 包裹，模板根层级
  （含各 v-if 分支的直接子级）必须保持单元素——dev 模式下模板注释会保留成
  vnode，与元素并列会让根变成 Fragment，离场过渡卡死（表现为切页黑屏、点不回去）。
  要写注释请放元素内部或这里。
-->
<template>
  <template v-if="!sessionData.phase && showReport">
    <div class="gaming-report-page">
      <!-- 没有对局时：保留最近一局的战报，直到下一局进选人 -->
      <PostGameReport :report="postGame.report.value!" @dismiss="postGame.dismiss" />
    </div>
  </template>
  <template v-else-if="!sessionData.phase">
    <LoadingComponent :hint="isConnected ? '进入英雄选择后这里会自动展示对局分析' : undefined">
      <!-- 已连接时不提示「启动客户端」——那会跟左下角的绿色连接灯自相矛盾 -->
      {{ isConnected ? '等待加入游戏...' : '未连接到客户端' }}
    </LoadingComponent>
  </template>
  <template v-else>
    <div class="gaming-page">
      <n-button
        circle
        secondary
        type="primary"
        class="gaming-config-btn"
        @click="showConfig = true"
      >
        <template #icon>
          <n-icon><settings-outline /></n-icon>
        </template>
      </n-button>

      <!-- AI 分析按钮 -->
      <n-tooltip v-model:show="showAITooltip" placement="left" :duration="5000">
        <template #trigger>
          <!--
            刻意不用 :loading —— naive-ui Button 在 loading 时根本不 emit click
            （node_modules/naive-ui/es/button/src/Button.mjs:146），会把用户锁在
            面板外面。进行中改用 spin 图标表达，按钮始终可点、随时能开回面板。
          -->
          <n-button
            circle
            secondary
            type="info"
            class="gaming-ai-btn"
            :disabled="!sessionData.phase"
            @click="ai.openPanel"
          >
            <template #icon>
              <n-spin v-if="ai.loading.value" :size="14" />
              <n-icon v-else><sparkles-outline /></n-icon>
            </template>
          </n-button>
        </template>
        ✨ AI分析功能：选人阶段分析阵容情报，对局中分析双方阵容和玩家战绩
      </n-tooltip>

      <n-modal v-model:show="showConfig" preset="card" title="显示设置" style="width: 400px">
        <n-form-item label="战绩显示数量">
          <n-input-number
            v-model:value="matchCount"
            :min="1"
            :max="20"
            @update:value="handleUpdateConfig"
          />
        </n-form-item>
        <span class="gaming-config-hint">设置将在下一次刷新或对局时生效</span>
      </n-modal>

      <!-- AI 分析结果弹窗 -->
      <n-modal
        v-model:show="ai.showPanel.value"
        preset="card"
        :title="ai.panelTitle.value"
        style="width: 600px"
      >
        <template #header-extra>
          <n-button size="small" tertiary type="primary" @click="ai.rerun"> 重新分析 </n-button>
        </template>
        <div
          v-if="ai.renderedResult.value"
          class="ai-result-content ai-report"
          v-html="ai.renderedResult.value"
        ></div>
        <!-- 首块文本到达前给骨架屏：这里曾经是纯空白弹窗，看着像坏了 -->
        <div v-else-if="ai.loading.value" class="ai-result-skeleton">
          <div class="ai-result-skeleton-label">AI 正在分析本局...</div>
          <n-skeleton text :repeat="4" />
          <n-skeleton text style="width: 60%" />
        </div>
        <div v-else class="ai-result-empty">暂无分析结果，点「重新分析」生成。</div>
      </n-modal>

      <PostGameReport
        v-if="showReport && isEndPhase"
        :report="postGame.report.value!"
        @dismiss="postGame.dismiss"
      />

      <div class="gaming-intel-banner">
        <div class="banner-main" :class="{ 'banner-main-split': champSelectStage }">
          <!-- 阶段 stepper：预选/禁用/选人/确认，仅 stage 非空时展示；'' 时保留原有单行文案 -->
          <div v-if="champSelectStage" class="stage-stepper">
            <template v-for="(step, i) in STAGE_STEPS" :key="step.key">
              <div
                class="stage-step"
                :class="{
                  'stage-step-active': i === currentStageIndex,
                  'stage-step-done': i < currentStageIndex
                }"
              >
                <span class="stage-dot"></span>
                <span class="stage-label">{{ step.label }}</span>
              </div>
              <span
                v-if="i < STAGE_STEPS.length - 1"
                class="stage-connector"
                :class="{ 'stage-connector-done': i < currentStageIndex }"
              ></span>
            </template>
          </div>
          <div class="banner-meta">
            <template v-if="bannerPhaseLabel">{{ bannerPhaseLabel }} · </template
            >{{ sessionData.typeCn }}
            <template v-if="opggStatus">
              · OP.GG {{ opggStatus.patch
              }}<span v-if="opggStatus.stale" class="banner-stale">（数据滞后）</span>
            </template>
            <!-- 段位仅对 ranked 快照有意义：aram 快照没有段位概念，
                 在那里给下拉等于承诺一个不存在的能力 -->
            <n-select
              v-if="opggMode === 'ranked'"
              :value="opggTier"
              :options="TIER_OPTIONS"
              :loading="opggTierLoading"
              :disabled="opggTierLoading"
              size="tiny"
              class="banner-tier-select"
              @update:value="onTierChange"
            />
          </div>
        </div>

        <!-- 双方 ban 条：位于 stepper 下、grid 上，任一方有 ban 才展示整块 -->
        <div v-if="hasBans" class="ban-bar">
          <div class="ban-group">
            <span class="ban-group-label">我方禁用</span>
            <div v-if="myBans.length > 0" class="ban-icons">
              <img
                v-for="id in myBans"
                :key="`my-ban-${id}`"
                class="ban-icon"
                :src="getChampionUrl(id)"
                :alt="`ban-${id}`"
              />
            </div>
            <span v-else class="ban-group-empty">-</span>
          </div>
          <div class="ban-group">
            <span class="ban-group-label">敌方禁用</span>
            <div v-if="theirBans.length > 0" class="ban-icons">
              <img
                v-for="id in theirBans"
                :key="`their-ban-${id}`"
                class="ban-icon"
                :src="getChampionUrl(id)"
                :alt="`ban-${id}`"
              />
            </div>
            <span v-else class="ban-group-empty">-</span>
          </div>
        </div>

        <!-- 有操作台快照时用操作台（可手动预选 / 确认）；快照缺失时退回只读的决策带 -->
        <BpCommandPanel
          v-if="bpPanel.view.value"
          v-bind="bpPanel.view.value"
          :secs-left="bpPanel.secsLeft.value"
          :total-secs="bpPanel.totalSecs.value"
          :champion-options="bpPanel.championOptions.value"
          @hover="bpPanel.hover"
          @confirm="bpPanel.confirm"
        />
        <BpDecisionBar
          v-else
          :decision="bp.decision.value"
          :display-secs="bp.displaySecs.value"
          @save-rule="handleSaveRule"
        />

        <BuildRecommendBar
          v-if="sessionData.phase === 'ChampSelect'"
          :build="championBuild.build.value"
          :loading="championBuild.loading.value"
          :options="championBuild.options.value"
          :selected-key="championBuild.selectedKey.value"
          :apply-state="championBuild.applyState.value"
          :auto-apply="autoApplyRunes"
          :paused="runeControl.paused"
          :pausing="pausingRunes || runeControl.revision < 0"
          :guarded="guardedRunes"
          @toggle-pause="toggleRunePause"
          :locked="myPlayer?.pickState === 'locked'"
          :is-auto-target="
            championBuild.autoTarget.value !== null &&
            championBuild.autoTarget.value === championBuild.selectedKey.value
          "
          :remembered="championBuild.remembered.value"
          @select="championBuild.select"
          @apply="handleApplyRunes"
          @toggle-remember="handleToggleRemember"
        />
      </div>

      <div class="gaming-grid" :class="{ 'gaming-grid-multi': sessionData.isMultiTeam }">
        <SubteamCard
          v-for="st of orderedSubteams"
          :key="`subteam-${st.subteamId}`"
          :subteam="st"
          :is-mine="st.subteamId === sessionData.mySubteamId"
          :expected-size="expectedSubteamSize"
          :type-cn="sessionData.typeCn"
          :mode-type="sessionData.type"
          :queue-id="sessionData.queueId"
          :tiers-by-subteam="tiersBySubteam"
          :density="density"
          :phase="sessionData.phase"
          :opgg-mode="opggMode"
          :my-champion-ids="myChampionIds"
          :my-puuid="mySummonerPuuid"
          :matchup-enabled="sessionData.gameMode === 'CLASSIC' && !sessionData.isMultiTeam"
          :opgg-tier="opggTier"
          :opgg-tier-loading="opggTierLoading"
          :unavailable-ids="matchupUnavailableIds"
          @change-tier="onTierChange"
        />
      </div>
    </div>
  </template>
</template>

<script lang="ts" setup>
import { computed, onMounted, ref, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { useRouter } from 'vue-router'
import { getConfigByIpc, putConfigByIpc } from '@renderer/services/ipc'
import { SettingsOutline, SparklesOutline } from '@vicons/ionicons5'
import { useMessage } from 'naive-ui'

import LoadingComponent from '@renderer/components/LoadingComponent.vue'
import SubteamCard from '@renderer/components/gaming/SubteamCard.vue'
import BpCommandPanel from '@renderer/components/gaming/BpCommandPanel.vue'
import BpDecisionBar from '@renderer/components/gaming/BpDecisionBar.vue'
import BuildRecommendBar from '@renderer/components/gaming/BuildRecommendBar.vue'
import PostGameReport from '@renderer/components/gaming/PostGameReport.vue'
import { usePostGameReport } from '@renderer/composables/usePostGameReport'
import { useGamingAIAnalysis } from '@renderer/composables/useGamingAIAnalysis'
import { useBpDecision } from '@renderer/composables/useBpDecision'
import { useBpPanel } from '@renderer/composables/useBpPanel'
import { useChampionBuild } from '@renderer/composables/useChampionBuild'
import { useSessionSync } from '@renderer/composables/useSessionSync'
import { useSessionTiers } from '@renderer/composables/useSessionTiers'
import { useGameState } from '@renderer/composables/useGameState'
import { useAssetUrl } from '@renderer/composables/useAssetUrl'
import { usePickRules, useBanRules } from '@renderer/composables/useRules'
import {
  ensureOpggData,
  getOpggStatus,
  queueIdToOpggMode,
  TIER_OPTIONS,
  type OpggStatus,
  type OpggTier
} from '@renderer/services/opgg'
import { useOpggTier } from '@renderer/composables/useOpggTier'
import { applyFailureText } from '@renderer/services/championBuild'
import { CONFIG_KEYS } from '@renderer/services/configKeys'
import { buildRuleDraft } from '@renderer/services/bpRuleDraft'
import { getChampionName, loadChampionNames } from '@renderer/services/ai/champion-names'
import type { Position, PickRule, BanRule } from '@renderer/types/rules'
import type { ChampSelect } from '@renderer/types/domain/gaming'

/** 选人阶段 stepper 的四步定义，顺序与展示文案固定 */
const STAGE_STEPS: Array<{ key: string; label: string }> = [
  { key: 'planning', label: '预选' },
  { key: 'banning', label: '禁用' },
  { key: 'picking', label: '选人' },
  { key: 'finalization', label: '确认' }
]

const { sessionData, requestSessionData } = useSessionSync()
const tiersBySubteam = useSessionTiers(sessionData)
const { getChampionUrl } = useAssetUrl()
const { isConnected, summoner: mySummoner } = useGameState()

/** 自己的 puuid，用于在玩家卡上标出「我」 */
const mySummonerPuuid = computed(() => mySummoner.value?.puuid ?? '')

/** 赛后战报：排位结束后在对局页顶部展示，回到大厅后保留到下一局选人 */
const postGame = usePostGameReport(
  () => sessionData.phase,
  () => sessionData.queueId,
  () => mySummonerPuuid.value
)
const showReport = computed(() => !!postGame.report.value && !postGame.dismissed.value)
const isEndPhase = computed(
  () => sessionData.phase === 'PreEndOfGame' || sessionData.phase === 'EndOfGame'
)

const density = computed<'normal' | 'compact'>(() =>
  sessionData.isMultiTeam ? 'compact' : 'normal'
)

const expectedSubteamSize = computed(() => (sessionData.isMultiTeam ? 2 : 5))

const orderedSubteams = computed(() => {
  // 我方排第一格；其它按 subteamId 升序
  const my = sessionData.subteams.find(s => s.subteamId === sessionData.mySubteamId)
  const others = sessionData.subteams
    .filter(s => s.subteamId !== sessionData.mySubteamId)
    .sort((a, b) => a.subteamId - b.subteamId)
  return my ? [my, ...others] : others
})

/** 当前对局对应的 OP.GG 数据模式（ARAM 队列走 aram，其余走 ranked） */
const opggMode = computed(() => queueIdToOpggMode(sessionData.queueId))

/** 我方已亮出的英雄 id 列表（用于敌方情报卡的克制提示，过滤未选中的 0/负值） */
const myChampionIds = computed(
  () =>
    orderedSubteams.value
      .find(s => s.subteamId === sessionData.mySubteamId)
      ?.players.map(p => p.championId)
      .filter(id => id > 0) ?? []
)

/**
 * 最后一次选人期快照。
 *
 * 离开选人期后后端不再下发 champSelect，sessionData.champSelect 会被 undefined 覆盖，
 * 但 ban 条与阶段条要留着供对局中/赛后回看，故前端自留一份。
 */
const lastChampSelect = ref<ChampSelect | undefined>(undefined)

// 新一局进入选人期时，新的 champSelect 数据还没到达——这个窗口里若不清掉快照，
// 横幅会误显示上一局的 ban（比什么都不显示更糟：用户会以为那是本局的）。
// phase 一变成 ChampSelect 立即清空，等新数据到达后由下面的 watch 重新填入。
watch(
  () => sessionData.phase,
  (newVal, oldVal) => {
    if (newVal === 'ChampSelect' && oldVal !== 'ChampSelect') {
      lastChampSelect.value = undefined
    }
  }
)

watch(
  () => sessionData.champSelect,
  cs => {
    if (cs !== undefined) lastChampSelect.value = cs
  }
)

/** 展示用 champSelect：实时数据优先，选人期结束后回退到最后一次快照，供离开选人期后继续展示阶段/ban 条 */
const displayChampSelect = computed(() => sessionData.champSelect ?? lastChampSelect.value)

/** 选人阶段结构化视图的 stage 字段（''=未知，驱动 stepper 是否展示） */
const champSelectStage = computed(() => displayChampSelect.value?.stage ?? '')
/** 当前 stage 在 STAGE_STEPS 中的下标，未匹配（如 '' 或非法值）时为 -1，stepper 各步均不高亮 */
const currentStageIndex = computed(() =>
  STAGE_STEPS.findIndex(s => s.key === champSelectStage.value)
)
/** 我方 / 敌方已 ban 英雄 id 列表，非选人期或无 ban 数据时为空数组 */
const myBans = computed(() => displayChampSelect.value?.myBans ?? [])
const theirBans = computed(() => displayChampSelect.value?.theirBans ?? [])
/** 任一方存在 ban 记录才展示 ban 条整块 */
const hasBans = computed(() => myBans.value.length > 0 || theirBans.value.length > 0)

/**
 * 横幅首段状态文案，随 sessionData.phase 变化（横幅不再限定选人期展示，见 Gaming.vue 模板）。
 * - `ChampSelect` → 选人中
 * - `GameStart` / `InProgress` → 对局中（`GameStart` 是选人结束到正式进圈前的过渡态，
 *   目前后端 `process_session_data` 的 `valid_phases` 未下发它，但 `useSessionSync`
 *   的重试/轮询逻辑仍多处按这个取值判断，这里一并纳入保持口径一致）
 * - `PreEndOfGame` / `EndOfGame` → 对局结束
 * - 其余取值（如 `Lobby`/`Matchmaking`/`ReadyCheck`）目前不会真正到达这里——
 *   `.gaming-page` 只在 `sessionData.phase` 非空时渲染，而后端只在上述四个阶段才会
 *   下发非空 phase，这里仅作防御性兜底：不编造一个无法验证含义的状态词，
 *   直接不给前缀，只显示 `typeCn`
 */
const bannerPhaseLabel = computed(() => {
  switch (sessionData.phase) {
    case 'ChampSelect':
      return '选人中'
    case 'GameStart':
    case 'InProgress':
      return '对局中'
    case 'PreEndOfGame':
    case 'EndOfGame':
      return '对局结束'
    default:
      return ''
  }
})

/** OP.GG 数据状态（版本号/是否滞后），驱动选人期数据横幅 */
const opggStatus = ref<OpggStatus | null>(null)
watch(opggMode, m => getOpggStatus(m).then(s => (opggStatus.value = s)), { immediate: true })

/**
 * 选人期 BP 决策预告。与 useSessionSync 平行——决策快照是会话级单例、
 * 一次算完、纯展示，不进 per-player 的同步链。
 */
const bp = useBpDecision(() => sessionData.phase)

/** 选人期 BP 操作台：候选打分 + 手动预选 / 确认。快照缺失时页面退回上面的决策带 */
const bpPanel = useBpPanel(() => sessionData.phase, {
  icon: getChampionUrl,
  onError: text => message.error(text)
})

const router = useRouter()

/** 会话里标着「我」的那名玩家；自己的 puuid 未知或尚未入会话时为 undefined */
const myPlayer = computed(() =>
  orderedSubteams.value
    .flatMap(s => s.players)
    .find(p => p.summoner.puuid === mySummonerPuuid.value)
)

/** 我的分路，取自会话里标着「我」的那名玩家；ARAM 等无分路模式为 null */
const myPosition = computed<Position | null>(() => {
  const p = myPlayer.value?.assignedPosition?.toLowerCase()
  return p === 'top' || p === 'jungle' || p === 'middle' || p === 'bottom' || p === 'utility'
    ? p
    : null
})

/**
 * 选人期推荐符文。championId 是「我这一格展示的英雄」（已锁定，否则悬停意向），
 * 悬停时就能预览；模式由后端按 gameMode 判定，分路原样透传。
 */
const championBuild = useChampionBuild(() => ({
  active: sessionData.phase === 'ChampSelect',
  gameMode: sessionData.gameMode,
  championId: myPlayer.value?.championId ?? 0,
  position: myPlayer.value?.assignedPosition ?? null
}))

const showConfig = ref(false)
const matchCount = ref(4)
const message = useMessage()

const { tier: opggTier, loading: opggTierLoading, loadTier, switchTier } = useOpggTier()
/** 对位列表只标记公开的已选/禁用英雄，不假设未知的拥有状态。 */
const matchupUnavailableIds = computed(() => [
  ...new Set(
    [
      ...sessionData.subteams.flatMap(team => team.players.map(player => player.championId)),
      ...(sessionData.champSelect?.myBans ?? []),
      ...(sessionData.champSelect?.theirBans ?? [])
    ].filter(id => id > 0)
  )
])
onMounted(loadTier)

/**
 * 段位切换。成功后补刷 opggStatus——换段位可能连补丁号一起变，
 * 横幅上的版本号不跟着更新就会和卡片数据对不上。
 */
const onTierChange = async (next: OpggTier) => {
  const ok = await switchTier(next)
  if (ok) {
    opggStatus.value = await getOpggStatus(opggMode.value)
  } else {
    message.error('段位数据拉取失败，已保持原段位显示')
  }
}

const showAITooltip = ref(false)

/** AI 功能提示状态（内存中存储，每次打开软件只提示一次） */
let hasShownAITip = false

/**
 * AI 分析状态。面板显隐与请求生命周期是分开的两件事——按钮只管「打开面板」，
 * 关掉面板后随时能点回来看进度或已有结果，不会白烧一次调用。见
 * {@link useGamingAIAnalysis}。
 */
const ai = useGamingAIAnalysis(sessionData)

/** 存规则进行中标志：防连点导致两次 reload 同一基线、后写覆盖先写丢规则 */
const savingRule = ref(false)

/**
 * 把当前决策固化成一条规则并跳转到配置页。
 *
 * 选人期只读、不提供就地编辑——30 秒窗口内改配置不现实。
 */
async function handleSaveRule(): Promise<void> {
  if (savingRule.value) return
  const d = bp.decision.value
  if (!d) return
  const draft = buildRuleDraft({
    decision: d,
    myPosition: myPosition.value,
    championName: getChampionName
  })
  if (!draft) {
    message.warning('当前没有可保存的目标')
    return
  }

  savingRule.value = true
  try {
    // ban 阶段没人 hover 过任何英雄时，英雄名缓存可能从未被触发加载
    // （ChampionIntelCard 只在有人 hover 后才加载）——存规则前先兜底加载一次，
    // 避免把「对位英雄60」这种占位文案写进持久化规则名。loadChampionNames
    // 本身幂等（缓存非空时立即返回），重复调用无副作用。
    await loadChampionNames()
    // 必须先 reload——usePickRules/useBanRules 每次调用都返回全新的空 ref，
    // 直接 save 会把已有规则整个清掉。
    if (d.action_type === 'Ban') {
      const { rules, reload, save } = useBanRules()
      await reload()
      await save([...rules.value, draft as BanRule])
    } else {
      const { rules, reload, save } = usePickRules()
      await reload()
      await save([...rules.value, draft as PickRule])
    }

    message.success(`已存为规则「${draft.name}」`)
    await router.push('/Settings/Automation')
  } catch (e) {
    message.error('保存规则失败: ' + (e instanceof Error ? e.message : String(e)))
  } finally {
    savingRule.value = false
  }
}

/**
 * 自动应用推荐符文开关。只在挂载时读一次：开关在设置页，切过去再回来本页会重新挂载。
 */
const autoApplyRunes = ref(false)
type RuneControl = { paused: boolean; revision: number }
const runeControl = ref<RuneControl>({ paused: false, revision: -1 })
const pausingRunes = ref(false)
const guardedRunes = ref(false)
function updateRuneControl(state: RuneControl) {
  if (state && state.revision >= runeControl.value.revision) runeControl.value = state
}
watch(
  () => sessionData.phase,
  (phase, _, cleanup) => {
    guardedRunes.value = false
    runeControl.value = { paused: false, revision: -1 }
    if (phase !== 'ChampSelect') return
    let active = true
    const subscription = listen<RuneControl>('rune-control', event => {
      if (active) updateRuneControl(event.payload)
    })
    cleanup(() => {
      active = false
      void subscription.then(off => off()).catch(() => {})
    })
    void subscription
      .then(async () => {
        const state = await invoke<RuneControl>('get_rune_control')
        if (active) updateRuneControl(state)
        const last = await invoke('get_last_applied_rune')
        if (active && last) guardedRunes.value = true
      })
      .catch(() => {})
  },
  { immediate: true }
)

async function toggleRunePause() {
  if (pausingRunes.value) return
  pausingRunes.value = true
  try {
    const state = await invoke<RuneControl>('set_rune_paused', {
      paused: !runeControl.value.paused,
      revision: runeControl.value.revision
    })
    updateRuneControl(state)
  } catch {
    message.warning('未能切换本局符文状态，请重试')
  } finally {
    pausingRunes.value = false
  }
}
onMounted(async () => {
  try {
    autoApplyRunes.value = (await getConfigByIpc<boolean>(CONFIG_KEYS.applyRunesSwitch)) ?? false
  } catch (e) {
    console.error(e)
  }
})

/**
 * 手动应用选中的方案；失败原因用 toast 讲清楚（页满时让用户自己删页，我们不删）。
 * 我的方案被客户端拒绝多半是版本更新删了其中某个符文，提示重新记住。
 */
async function handleApplyRunes(): Promise<void> {
  const fromPreset = championBuild.selected.value?.source === 'preset'
  const result = await championBuild.apply()
  if (result?.ok) guardedRunes.value = true
  if (!result || result.ok) return
  const stale = fromPreset && result.reason === 'lcu_rejected'
  message.error(applyFailureText(result.reason) + (stale ? '，方案可能已过期，可重新记住' : ''))
}

/** 记住 / 取消记住选中的方案；总开关关着时照样保存，但要说清楚「下次自动」还差一步 */
async function handleToggleRemember(): Promise<void> {
  const outcome = await championBuild.toggleRemember()
  if (outcome === 'remembered') {
    message.success(
      autoApplyRunes.value
        ? '已记住，下次锁定这个英雄会自动写入'
        : '已记住。开启「自动应用符文」后下次自动写入'
    )
  } else if (outcome === 'forgotten') {
    message.info('已取消记住')
  } else {
    message.warning('暂时无法确定分路，稍后再记住')
  }
}

const handleUpdateConfig = async (value: number | null) => {
  if (!value) return
  try {
    await putConfigByIpc('matchHistoryCount', value)
    // 立即重拉 session，让新 matchHistoryCount 立刻生效（无需等下局）
    await requestSessionData()
    message.success('设置已保存，已刷新当前对局数据')
  } catch (e) {
    message.error('保存失败')
  }
}

onMounted(async () => {
  try {
    const val = await getConfigByIpc<number>('matchHistoryCount')
    if (typeof val === 'number') {
      matchCount.value = val
    }
  } catch (e) {
    console.error(e)
  }

  // 英雄名缓存懒加载：此前只有 ChampionIntelCard 在有人 hover 后才触发，
  // 导致 ban 阶段（尚无人 hover）整段时间决策带只能显示「英雄157」占位符。
  // 提前在页面挂载时触发一次，幂等（已加载时立即返回）。
  void loadChampionNames()

  // 每次打开软件只展示一次 AI 功能提示
  if (!hasShownAITip) {
    setTimeout(() => {
      showAITooltip.value = true
      hasShownAITip = true
      setTimeout(() => {
        showAITooltip.value = false
      }, 5000)
    }, 2000)
  }

  // OP.GG 数据兜底刷新：后端启动已预热，此处 fire-and-forget 兜底软件长开超 12h 未重启的场景。
  // 两个模式都刷新完成后，重新拉取当前模式状态以更新横幅（版本号/滞后标记跟着变化）。
  void Promise.all([ensureOpggData('ranked'), ensureOpggData('aram')]).then(() =>
    getOpggStatus(opggMode.value).then(s => (opggStatus.value = s))
  )
})
</script>

<style lang="css" scoped>
.gaming-report-page {
  padding: var(--space-16);
  max-width: 960px;
}
.gaming-page {
  padding: var(--space-16);
  /* 右缘悬浮按钮（设置/AI）占一条竖向通道，多留白避免压在卡片内容上 */
  padding-right: calc(var(--space-16) + 40px);
  height: 100%;
  box-sizing: border-box;
  position: relative;
  overflow-y: auto;
}

.gaming-config-btn {
  position: absolute;
  right: 0;
  top: 50%;
  transform: translateY(-50%);
  z-index: 100;
  opacity: 0.6;
}

.gaming-ai-btn {
  position: absolute;
  right: 0;
  top: calc(50% + 50px);
  transform: translateY(-50%);
  z-index: 100;
  opacity: 0.6;
}

.gaming-config-hint {
  font-size: var(--font-size-sm);
  color: var(--text-tertiary);
}

.gaming-intel-banner {
  margin-bottom: var(--space-8);
}

.banner-main {
  text-align: center;
  font-size: 12px;
  opacity: 0.7;
}

/* stage 非空时：左 stepper、右数据源信息并排 */
.banner-main-split {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-16);
  text-align: left;
}

.banner-meta {
  white-space: nowrap;
}

/* 横幅是辅助信息密度，下拉必须收窄，否则压垮整行版式 */
.banner-tier-select {
  display: inline-block;
  width: 96px;
  margin-left: var(--space-8);
  vertical-align: middle;
}

.banner-stale {
  /* 品牌 token 名为 --semantic-loss（无对应 --semantic-lose 定义） */
  color: var(--semantic-loss);
}

/* ---- 阶段 stepper：预选/禁用/选人/确认，当前步高亮，切换带 transition ---- */
.stage-stepper {
  display: flex;
  align-items: center;
  gap: 6px;
}

.stage-step {
  display: flex;
  align-items: center;
  gap: 4px;
  color: var(--text-tertiary);
  font-size: 12px;
  transition: color var(--dur-normal) var(--ease-expo);
}

.stage-step-active {
  color: var(--semantic-win);
  font-weight: 600;
}

.stage-step-done {
  color: var(--text-secondary, var(--text-tertiary));
}

.stage-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: var(--text-tertiary);
  transition:
    background-color var(--dur-normal) var(--ease-expo),
    box-shadow var(--dur-normal) var(--ease-expo);
}

.stage-step-active .stage-dot {
  background: var(--semantic-win);
  box-shadow: 0 0 6px 1px rgba(61, 155, 122, calc(0.55 * var(--fx-glow)));
}

.stage-step-done .stage-dot {
  background: var(--semantic-win);
  opacity: 0.5;
}

.stage-connector {
  width: 16px;
  height: 1px;
  background: var(--border-subtle);
  transition: background-color var(--dur-normal) var(--ease-expo);
}

.stage-connector-done {
  background: var(--semantic-win);
  opacity: 0.5;
}

/* ---- 双方 ban 条：位于 stepper 下、grid 上 ---- */
.ban-bar {
  display: flex;
  gap: var(--space-24);
  margin-top: var(--space-8);
  font-size: 12px;
}

.ban-group {
  display: flex;
  align-items: center;
  gap: var(--space-8);
}

.ban-group-label {
  color: var(--text-tertiary);
  white-space: nowrap;
}

.ban-group-empty {
  color: var(--text-tertiary);
}

.ban-icons {
  display: flex;
  gap: 4px;
}

.ban-icon {
  width: 28px;
  height: 28px;
  border-radius: 6px;
  object-fit: cover;
  filter: grayscale(1) brightness(0.7);
  border: 1px solid rgba(196, 92, 92, 0.5);
  /* 新 ban 弹入：仅在元素首次挂载时播放一次（列表增长时旧图标不会重新触发） */
  animation: ban-pop 0.24s var(--ease-expo) both;
}

@keyframes ban-pop {
  from {
    opacity: 0;
    transform: scale(0.75);
  }
  to {
    opacity: 1;
    transform: none;
  }
}

@media (prefers-reduced-motion: reduce) {
  .ban-icon {
    animation: none;
  }
}

.ai-result-content {
  padding: var(--space-16);
  line-height: 1.8;
  font-size: var(--font-size-md);
  max-height: 600px;
  overflow-y: auto;
}

/* 首块文本到达前的占位：与复盘标签 AiCommentary 的骨架屏同一形态 */
.ai-result-skeleton {
  display: flex;
  flex-direction: column;
  gap: var(--space-8);
  padding: var(--space-16);
}

.ai-result-skeleton-label {
  font-size: var(--font-size-md);
  color: var(--text-secondary);
  padding-bottom: var(--space-6);
}

.ai-result-empty {
  padding: var(--space-24) var(--space-16);
  text-align: center;
  color: var(--text-secondary);
}

/* 报告内容样式（章节着色 / hero / 数字名字高亮）由共享 styles/ai-report.css 提供，
   容器同时挂了 class `ai-report`，此处只保留弹窗布局。 */

.gaming-grid {
  height: 100%;
  display: grid;
  /* auto-fit: 窄屏 (<1000px) 自动堆 1 列, 宽屏 2 列, 自适应 */
  grid-template-columns: repeat(auto-fit, minmax(min(100%, 480px), 1fr));
  /* 整体居中, 4K 下 2600 max 保证 card 有横向空间放大 */
  max-width: 2600px;
  margin: 0 auto;
  gap: var(--space-16);
}

.gaming-grid-multi {
  height: auto;
  grid-template-columns: repeat(auto-fit, minmax(min(100%, 480px), 1fr));
  grid-auto-rows: minmax(220px, auto);
  max-width: 2600px;
}
</style>
