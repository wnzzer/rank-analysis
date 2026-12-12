import { invoke } from '@tauri-apps/api/core'
import type { PlayerView } from './buildReviewModel'
import {
  modelPicks,
  type RebuttalCategory,
  type RebuttalStance
} from '@renderer/services/matchLabel'
export const REBUTTAL_MIN_NOTE = 4
export interface Guess {
  keyPid: number | null
  blamePid: number | null
}

/**
 * 一处分歧
 * @property kind - key = 最关键，blame = 最犯罪
 * @property mine - 玩家选的人
 * @property model - 模型选的人
 */
export interface Dispute {
  kind: 'key' | 'blame'
  mine: PlayerView
  model: PlayerView
}

/** 解析后的回应（不含模型名与指纹，由调用方补） */
export interface ParsedRebuttal {
  stance: RebuttalStance
  category: RebuttalCategory
  reply: string
}

/**
 * 找出玩家与模型的分歧
 * @param guess - 玩家的选择
 * @param players - 本局 10 人
 * @returns 只含玩家选了、且与模型不同的项；模型没有结论的项不算分歧
 */
export function findDisputes(guess: Guess, players: PlayerView[]): Dispute[] {
  const picks = modelPicks(players)
  const byPid = (pid: number | null): PlayerView | undefined =>
    pid === null ? undefined : players.find(p => p.participantId === pid)
  const out: Dispute[] = []
  const check = (kind: 'key' | 'blame', minePid: number | null, modelPid: number | null): void => {
    const mine = byPid(minePid)
    const model = byPid(modelPid)
    if (mine && model && mine.participantId !== model.participantId) {
      out.push({ kind, mine, model })
    }
  }
  check('key', guess.keyPid, picks.keyPid)
  check('blame', guess.blamePid, picks.blamePid)
  return out
}

/**
 * 是否该让 AI 回应：有分歧，且理由够长
 * @param disputes - {@link findDisputes} 的结果
 * @param note - 玩家写的理由
 */
export function shouldRebut(disputes: Dispute[], note: string): boolean {
  return disputes.length > 0 && [...note.trim()].length >= REBUTTAL_MIN_NOTE
}

/**
 * 回应所针对的「选择 + 理由」的指纹：没变就不重新调用
 * @returns 如 `1|6|他一直单带不参团`
 */
export function rebuttalBasis(guess: Guess, note: string): string {
  return `${guess.keyPid ?? ''}|${guess.blamePid ?? ''}|${note.trim()}`
}

export function requestRebuttal(
  disputes: Dispute[],
  gameId: number,
  note: string,
  requestId: string
): Promise<ParsedRebuttal & { model: string }> {
  return invoke('request_label_rebuttal', {
    gameId,
    reviewId: disputes[0]?.mine.reviewId,
    requestId,
    note,
    disputes: disputes.map(({ kind, mine }) => ({ kind, minePid: mine.participantId }))
  })
}
