<template>
  <n-tag :bordered="false" size="small">
    <template #avatar>
      <!-- 紧凑间距：保证 5 个头像在战绩卡固定列宽内单行排布（队伍感依赖单行） -->
      <n-flex :size="4" :wrap="false">
        <n-button
          v-for="(identity, idx) in slotIdentities"
          :key="idx"
          v-tip="nameTip(identity)"
          text
          :aria-label="nameOf(identity)"
          @click.stop="navigate(identity)"
        >
          <n-avatar
            :bordered="true"
            :src="avatarSrcAt(idx)"
            :fallback-src="itemNull"
            :style="{ borderColor: borderColorFor(identity) }"
          />
        </n-button>
      </n-flex>
    </template>
  </n-tag>
</template>

<script setup lang="ts">
/**
 * 队伍头像列表
 *
 * 在战绩卡右侧展示一队 5 个队友的英雄头像，
 * 当前查询的玩家用 `--semantic-win` 高亮边框，其他人用淡描边，
 * 颜色随 CSS 主题变量自动切换。
 */
import { computed, h } from 'vue'
import { NTag, NFlex, NButton, NAvatar } from 'naive-ui'
import type { MatchPlayerIdentity, Participant } from '@renderer/types/domain/match'
import itemNull from '@renderer/assets/imgs/item/null.png'
import { assetPrefix } from '@renderer/services/http'
import { vTip, type TipSpec } from '@renderer/ui/tip'

const props = defineProps<{
  /** 全部 10 名玩家的身份信息（蓝队 5 + 红队 5） */
  identities: MatchPlayerIdentity[]
  /** 全部 10 名玩家的对局参与数据 */
  participants: Participant[]
  /** 当前队伍偏移：0 表示蓝队，5 表示红队 */
  teamOffset: 0 | 5
  /** 当前正在查询的玩家 key（gameName#tagLine） */
  currentPlayerKey: string
  /**
   * 是否暗色主题（仅保留以兼容父组件调用签名，
   * 实际配色已迁到 CSS 变量自动跟随主题）
   */
  isDark?: boolean
}>()

const emit = defineEmits<{
  'nav-to-name': [name: string]
}>()

const slotIdentities = computed(() =>
  props.identities.slice(props.teamOffset, props.teamOffset + 5)
)

function nameOf(identity: MatchPlayerIdentity | undefined) {
  if (!identity) return ''
  return `${identity.player.gameName}#${identity.player.tagLine}`
}

/** 名字气泡跟随主题（亮色为白底），区别于图标的深底提示 */
function nameTip(identity: MatchPlayerIdentity): TipSpec {
  return { variant: 'popover', content: () => h('span', nameOf(identity)) }
}

function avatarSrcAt(idx: number) {
  const championId = props.participants[props.teamOffset + idx]?.championId
  return championId ? `${assetPrefix}/champion/${championId}` : itemNull
}

function isCurrentPlayer(identity: MatchPlayerIdentity | undefined) {
  return nameOf(identity) === props.currentPlayerKey
}

/**
 * 决定头像描边颜色：当前查询玩家用 `--semantic-win` 高亮，其他人用 `--text-tertiary` 淡描边。
 * 两个值都来自全局 CSS 变量，主题切换会自动跟随。
 */
function borderColorFor(identity: MatchPlayerIdentity | undefined) {
  return isCurrentPlayer(identity) ? 'var(--semantic-win)' : 'var(--text-tertiary)'
}

function navigate(identity: MatchPlayerIdentity | undefined) {
  const name = nameOf(identity)
  if (name) emit('nav-to-name', name)
}
</script>
