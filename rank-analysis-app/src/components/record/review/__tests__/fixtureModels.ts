/**
 * 复盘组件测试用的真实视图模型：入库匿名回归局 B（单双排，本人 pid 9 红方下路，对位 pid 4）。
 * 变体：无时间线、大乱斗（无分路）、斗魂竞技场（无基准）。
 */
import type { Game } from '@renderer/types/domain/match'
import type { ReviewModel } from '@renderer/services/ai/review/buildReviewModel'
import b from '../../../../../src-tauri/tests/fixtures/match-review/regression-b.json'
import ranked from './fixtures/ranked.json'
import notl from './fixtures/notl.json'
import aram from './fixtures/aram.json'
import kiwi from './fixtures/kiwi.json'
import arena from './fixtures/arena.json'
export function gameB(patch: Partial<Game> = {}): Game {
  return { ...b.game, ...patch } as unknown as Game
}
export function modelB(opts: { patch?: Partial<Game>; timeline?: boolean } = {}): ReviewModel {
  const queue = opts.patch?.queueId
  const view =
    queue === 1700
      ? arena
      : queue === 450
        ? aram
        : queue === 2400
          ? kiwi
          : opts.timeline === false
            ? notl
            : ranked
  return structuredClone(view) as unknown as ReviewModel
}
