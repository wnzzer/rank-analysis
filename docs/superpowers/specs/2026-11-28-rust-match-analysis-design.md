# 对局分析核心迁移到 Rust（子项目 1）设计

日期：2026-11-28

## 背景

项目取向是「重 Rust 轻 Node」，但复盘的计算逻辑——快照组装、时间线卡片、阵亡归责、指标、评分、标签——目前都在 TS（`src/services/ai/shared/`，约 3300 行），基准构建 / 消融 / 评测脚本又直接 import 这些 TS 代码，整条链被迫留在 Node。

迁移拆成三个子项目，各自走设计 → 计划 → 实施：

1. **本文：Rust 分析核心 + 对拍**。把计算逻辑移植到 Rust，与 TS 逐局对拍；不切换调用方，线上行为不变。
2. **切换调用方、删除 TS**：新增 command，前端改为消费 Rust 结果，删掉 TS 计算代码与对拍脚本。
3. **基准管线迁 Rust**：采集 / 构建 / 消融 / 评测改为 Rust 离线程序，删掉 Node 脚本。依赖本子项目的 SGP 适配层。

## 范围

做：

- `src-tauri/src/match_analysis/`：中立输入结构与两个适配层（LCU / SGP）、模式判定、分路、对位事实、时间线卡片、阵亡归责、指标、评分、标签
- 移植全部相关 TS 单元测试
- 整局黄金对拍基础设施与预期差异登记表

不做：

- 新 command、前端改动、删除 TS（子项目 2）
- 基准管线（子项目 3）
- AI 提示词拼装与证据接地校验（`matchDetail/`，之后单独评估）
- 胜率模型（已在 `win_prob/`，不动）

## 移植原则：允许边移植边修，但每处修复必须登记

- 每处有意的行为改变登记为一条**预期差异**：编号、字段路径匹配规则、TS 行为、Rust 行为、原因、对应测试名
- 对拍只放行命中登记表的差异；登记表外的任何不一致都视为移植错误
- 影响总分或标签的登记项，必须附 106 条线上玩家标注的复测结果，队内口径一致率不得低于现状 51%（复测脚本见 `scratchpad/ablation/`）

## 架构

### 模块结构

按子领域拆，类型与函数同模块：

```
src-tauri/src/match_analysis/
  mod.rs              对外入口 analyze(&MatchInput) -> MatchAnalysis 与对外类型
  input.rs            MatchInput 中立结构 + 适配层：
                        from_lcu(LCU 对局, Option<SlimTimeline>, 名称表) —— app
                        from_sgp(SGP SUMMARY, Option<SlimTimeline>, 名称表) —— 子项目 3
  js.rs               复刻 JS 行为的数值辅助：js_round、js_to_fixed
  mode.rs             模式判定（TS modeContext.ts）
  position.rs         分路：SGP 真值 → 选秀槽位 → 推断（TS positionAssign.ts / positionInfer.ts / snapshot.ts 的真值部分）
  lane_facts.rs       终局对位差值、位置基准（TS laneFacts.ts）
  parity.rs           预期差异登记表（只给对拍程序与测试用）
  timeline/
    mod.rs            卡片生成、编号、数字提取、筛选（TS timeline/index.ts）
    labels.rs         方位 / 区域 / 野怪 / 建筑 / 技能槽中文（TS timeline/labels.ts）
    geometry.rs       时间格式、距离、插值位置、取帧（TS timeline/geometry.ts）
    team_context.rs   队伍上下文（TS timeline/teamContext.ts）
    lane.rs death.rs fight.rs item.rs skill.rs vision.rs turn.rs   七类卡片（TS timeline/cards/*）
  scoring/
    death_attribution.rs   阵亡归责
    metrics.rs             终局与时间线指标
    sub_scores.rs          分项分与权重（TS subScores.ts + weights.ts）
    baseline.rs            基准与阈值查询、z 归一化（TS baseline.ts / thresholds.ts / normalize.ts / data.ts）
    labels.rs              标签与减责证据
    score.rs               打分主流程（TS scorePlayers.ts / match.ts 的打分部分）
```

基准与阈值数据保持原位置 `src/data/baseline/{baseline,thresholds}.json`，Rust 用 `include_str!` 读入；子项目 3 由 Rust 管线生成时再决定是否挪位置。

### 输入 `MatchInput`

- 对局元信息：gameId、队列、gameMode、地图、时长（秒）
- 每名玩家：participantId、teamId、win、championId、英雄中文名、召唤师技能（id 与名称）、KDA、对英雄伤害、经济、补刀、视野分、对建筑 / 野怪伤害、控制时长、LCU 的 lane / role、puuid、是否本人，以及 TS 快照用到的其余终局字段（以 `snapshot.ts` 读取的字段为准逐项列入）
- 可选时间线：`SlimTimeline`（participantId 已是 LCU 口径）
- SGP 真值分路（来自 `SlimParticipant.team_position`）

**LCU 适配层**负责 TS `remapTimeline` 的工作：按 puuid 把 SGP participantId 映射为 LCU participantId（puuid 重复或缺失的不信任，映射为 0 并丢弃对应帧数据，与 TS 一致）。

**名称不查表**：英雄名、召唤师技能名由适配层从调用方传入的名称表填入，核心计算不依赖外部状态，保证测试与对拍确定性。

### 输出 `MatchAnalysis`

对应 TS 的 `MatchSnapshot` + `PlayerScore[]`：

- 玩家：分路及其来源（真值 / 槽位 / 推断）、对位差值、位置基准等快照字段
- 队伍汇总
- `timeline: Option<…>`：卡片、队伍上下文、阵亡归责、时间线指标
- `scores`：每人分项分、总分、分位带、贡献、减责证据、标签、阵亡列表

字段名与 TS 一致（serde camelCase），子项目 2 切换时前端类型可直接对应。

## 对拍

### 第 1 层：单元测试移植

TS 现有相关单测（`scoring/__tests__`、`timeline` 卡片、`positionAssign` / `positionInfer`、`laneFacts`、`modeContext` 等）逐条翻成 Rust 测试，期望值不变；仅登记过的修复点可改期望值，并在测试中注明登记编号。

### 第 2 层：整局黄金对拍

- **TS 黄金生成**：临时 vitest 脚本 `rank-analysis-app/scripts/parity/`（子项目 2 删除），对每局输入跑现有 TS 组装与评分，输出 `{ input, output }` JSON
- **语料**：

  | 语料 | 来源 | 入库 |
  |---|---|---|
  | 回归局 A、B | 现有 fixture（`scoring/__tests__/fixtures/regression-{a,b}.json`） | 是，`cargo test` 常跑 |
  | 本人最近 50 局（LCU 对局 + 时间线） | 本机现拉 | 否（含 puuid / 召唤师名） |
  | 基准语料抽 300 局（SGP 路径，只对评分部分） | `scripts/baseline/raw` | 否 |

- **Rust 比对**：`cargo run --example parity_check -- <目录>`，逐局比较 `analyze` 输出与黄金输出：数值 |差| ≤ 1e-9；字符串（卡片文字、标签、减责理由）完全一致；列表顺序一致。按字段路径汇总差异，登记表外有差异则非零退出
- **完成标准**：两层全绿；登记表每条有理由、有测试，影响分数 / 标签的有复测数据

## 已知风险与对策

| 风险 | 对策 |
|---|---|
| 取整差异：JS `Math.round(-0.5) = -0`，Rust `round` = −1；JS `toFixed` 平分向大取，Rust 按精确十进制 | `js.rs` 提供 `js_round` / `js_to_fixed`，展示文字与取整一律用它们，边界值单测 |
| 排序稳定性 | JS `sort` 稳定；Rust 一律 `sort_by`（稳定），禁止 `sort_unstable`；比较器相等时的先后与 TS 一致 |
| 浮点运算顺序 | 累加顺序、先和后均等与 TS 逐行一致 |
| 名称数据 | 适配层传入，核心不查表 |
| 体量（Rust 约 4000~5000 行 + 测试） | 分三期、每期一个 PR，按任务审查 |

## 分期

| 期 | 内容 | 对拍覆盖 |
|---|---|---|
| P1 | `input`（两个适配层）、`js`、`mode`、`position`、`lane_facts`；对拍基础设施（TS 黄金生成、`parity_check`、`parity.rs`） | 快照的玩家 / 分路 / 对位部分 |
| P2 | `timeline/` 全部 | 卡片全文、队伍上下文 |
| P3 | `scoring/` 全部 | 分数、标签、阵亡归责、时间线指标 |

P3 拆成两步合并：**P3a**（纯评分移植，对拍零差异，即当前分支）与 **P3b**（P3-L1 新标签体系 + P2-F2 重做并重新登记）。子项目 1 随 P3b 合并才算完成。

每期合并后：Rust 代码与测试全绿、线上行为不变。子项目 1 随 P3b 合并完成（见上）。实施计划按期分别编写，P1 合并后再写 P2 的计划，以吸收前一期的经验。

## 已登记差异

经用户 2026-11-28 批准，P1 通过登记表修复以下 TS 疑似问题（TS 代码不改，子项目 2 切换调用方时随之生效）。登记表在 `src-tauri/src/match_analysis/parity.rs` 的 `EXPECTED_DIFFS`。每条登记可以限定队列（`queues`），也可以带取值谓词（`when(TS 值, Rust 值)`）。只有路径命中、队列符合、谓词成立三者同时满足，差异才算登记内。

| 编号 | 字段路径 | 队列 / 取值谓词 | TS 行为 | Rust 行为 | 影响评分 | 测试 |
|---|---|---|---|---|---|---|
| P1-F1 | `modeContext.{kind,description,hasLanes,championAssignment}`；`players[*]` 与 `teams[*].players[*]` 的 `teamPosition` / `vsLaneOpponent` | 仅 400 | 400 不在 `RANKED_QUEUE_IDS`，兜底成大乱斗：无分路、无对位差值 | 400 归入有分路的排位类，分路走选秀槽位 | 是，标注复测：P3（**复测空转**：106 条标注里 0 局是 400，对一致率的影响未测得；按用户 P1 决定接受） | `mode::should_classify_400_as_ranked_with_lanes`、`snapshot::should_assign_slot_positions_for_normal_draft_400`、`parity::should_match_ts_golden_regression_a_queue_400` |
| P1-F3 | `players[*].controlWardsPlaced`、`teams[*].players[*].controlWardsPlaced` | 全部；TS 为 0 或 null，Rust 为数字且等于同一玩家 Rust 的 `visionWardsBought` | 读已废弃的 `sightWardsBoughtInGame`（恒为 0） | 读 `visionWardsBoughtInGame`（真眼购买数） | 否（评分的真眼指标取自时间线） | `snapshot::should_read_control_wards_from_vision_wards_bought`、`parity::should_require_control_wards_to_match_rust_vision_wards_bought`、`parity::should_flag_control_ward_mutation_outside_predicate`、`parity::should_match_ts_golden_regression_{a,b,a_queue_400,a_missing_names}` |
| P1-F4 | `players[*].name`、`teams[*].players[*].name` 及两处 `vsLaneOpponent.opponentName` | 全部；TS 为 `g#` / `g#undefined` 时 Rust 须恰为 g；TS 以 `#` / `undefined#` 开头时 Rust 不含 `#`、`undefined`（`undefined` 只按整段匹配） | 拼 `gameName#tagLine`：原始 LCU 缺字段时出现 `undefined`，app 路径空串时出现 `丙#` / `#9` / `#`；缺 `player` 时抛错 | `gameName#tagLine` → `gameName` → `summonerName` → `未知玩家`；整条身份缺失时仍为 `玩家<pid>`；本人键用同一规则 | 否 | `input::should_build_display_name_with_fallbacks`、`input::should_name_missing_player_and_missing_identity`、`input::should_mark_me_when_tag_line_missing`、`parity::should_accept_only_rule_shaped_display_name_fallbacks`、`parity::should_match_ts_golden_regression_a_missing_names`、`parity::should_match_ts_golden_regression_a_app_blank_names` |
| P2-F1 | 整张卡 `timelineCards[*]`（比对前预处理产生） | 全部；TS 卡为视野卡（kind `vision`、单一主体、minute 0、weight 0.5），主体在名册里、在 remap 后时间线任何帧里都没出现，文本恰为该玩家的全 0 视野卡，且 Rust 无此卡 | 名册里每人一张视野卡，remap 失配（puuid 对不上，帧被丢、事件记成 0）的玩家也出一张全 0 卡 | 帧里一次都没出现的玩家不出视野卡 | 否 | `vision::should_skip_vision_card_for_player_without_frames`、`parity::should_match_ts_golden_regression_a_remap_miss`、`parity::should_strip_only_all_zero_vision_card_of_unmapped_player`、`parity::should_flag_vision_card_kept_for_unmapped_player`、`parity::should_renumber_vision_cards_and_selection_after_strip`、`parity::should_fail_loudly_on_non_contiguous_vision_ids` |
| P2-F3 | 转折卡 `timelineCards[*].text`、`timelineCards[*].numbers[*]`、`timelineCards[*].numbers.length` | 全部；TS 与 Rust 都是转折卡，时间窗与「期间」原文相同，两侧首尾经济差恰为各自口径在 Rust remap 后时间线首尾两帧上的取值（两口径之差恰为名册外玩家经济，一倍）；两侧 `numbers` 恰由各自文本派生。名册外玩家改变窗口选择时不放行 | 逐帧经济差按名册查队伍，查不到队伍的 pid 记进红方 | 名册外 pid 两边都不计（名册内非蓝方仍记红方） | 否 | `turn::should_ignore_frame_players_missing_from_roster`、`parity::should_accept_only_unrostered_gold_shift_in_turn_card`、`parity::should_parse_turn_card_text` |
| P3-L1（P3b，分阶段登记） | `scores[*].label` | 全部；按 Rust 自身分数重建 `LabelInput` 逐人重算：前一阶段标签 = TS 原判定、本阶段标签 = 新判定，且（旧, 新, 胜负）在 12 种转移白名单内（`P3_L1_TRANSITIONS`，即「落地方式」所列）；阶段内其他路径的变化不放行 | `decideLabel`：Carry → 尽力 → 被连累 → 被爆 → 犯罪 → 缚地灵 → 正常 | `decide_label_p3`：胜方 Carry → 碾压 → 缚地灵（按条件）→ 正常；败方 甩锅 → 缚地灵（按条件，旧标签犯罪时保持犯罪）→ 尽力（≥ P50）→ 原判定（被爆 / 犯罪 / 正常） | 是（只改标签、不改总分；106 条标注 96/188 不变） | `labels::should_*_under_p3_l1`（13 条）、`score::should_apply_p3_l1_only_when_fix_enabled`、`parity::should_attribute_label_changes_to_p3_l1_stage`、`parity::should_recompute_p3_l1_labels_and_reject_tampering`、`parity::should_not_absorb_wrong_p3_l1_labels_in_stage_report`、`parity::should_allow_only_listed_p3_l1_transitions`、`parity::should_flag_player_whose_label_failed_to_change_in_stage`、`parity::should_accept_dominant_only_when_recomputed_from_lane_and_gold_diff`、`examples/baseline_dist --freq`、`baseline_build::report::tests` |
| P2-F2（P3b，分阶段登记） | 死亡卡 `timelineCards[*].text`、`.numbers[*]`、`.numbers.length` | 全部；前后为同一张死亡卡，只有「队友」段从 `最近队友约 N 码` 改成 `最近存活队友约 N′ 码（K 名队友已先倒）`（N′ ≥ N，K ≥ 1）或 `存活队友：无（K 名队友已先倒）`（K ≥ 1），`numbers` 由文本派生；阶段逐卡重算队友段。`deaths` / `metrics` / `scores` 的任何变化都不放行 | 已阵亡队友（帧坐标停在倒地处）也算最近队友 | 按 `timeline::respawn` 估算阵亡区间，只看未倒队友并写出先倒人数；无人先倒时文本不变。**阵亡归责不变**（见待办 (e)） | 是（按全局约束登记为影响评分并跑标注闸门；实际卡片不进评分，闸门 96/188 不变、0 处标签变化） | `death::should_*_under_p2_f2`、`death_attribution::should_keep_ts_attribution_order_regardless_of_p2_f2`、`parity::should_accept_only_ally_segment_changes_in_death_cards`、`parity::should_reject_score_and_death_changes_in_p2_f2_stage`、`parity::should_flag_death_card_whose_ally_segment_failed_to_change`、`parity::should_attribute_dead_ally_changes_to_p2_f2_stage`、`parity::should_run_earlier_stage_verifies_in_later_stages`、`respawn::tests` |

说明：

- **P1-F2（isMe 按 puuid）是有意不登记的行为修复**：`MatchInput.me_puuid` 与玩家 puuid 都非空时按 puuid 判定，否则退回显示名比较。对拍的 `me_puuid` 取输入里的战绩查询对象（`LcuGame::queried_puuid`，即顶层身份第一个的 puuid，也是 app 调用方将传入的值），不看 TS 结果。A/B 与本人 50 局的 isMe 差异均为零。改名或显示名撞车的局如果出现，会作为登记表外差异暴露，交给人判断。行为由 `input::should_mark_me_by_puuid_when_renamed` 覆盖。
- **P1-F3 依据**：回归局 A/B 共 20 人，`sightWardsBoughtInGame` 全为 0。`visionWardsBoughtInGame` 有 16 人非 0；20 人中 16 人与时间线 `ITEM_PURCHASED` itemId 2055（真眼）的次数相等，不相等的 4 人都是辅助位，且 LCU 的数更大。
- **入库黄金**：除 A/B 外，还有三份由回归局 A 派生、经 TS 脚本实际生成的黄金。`regression-a-q400` 把 `game.queueId` 改为 400；`regression-a-missing-names` 修改了 gameDetail 身份：pid 3 删 `tagLine`，pid 7 删 `gameName`/`tagLine` 并加 `summonerName`，pid 8 的名字字段全删；`regression-a-app-blank-names` 先经 app `Game` serde 往返（与本人语料同形），再把 pid 3 的 tagLine、pid 7 的 gameName/tagLine（另设 summonerName）、pid 8 的 gameName/summonerName 置为空串。`cargo test` 会钉住每份黄金的登记内差异计数（按登记编号）。
- **P2 登记项（2026-11-29，用户批准修复 TS 疑似问题 1–3；问题 2 即 P2-F2 已撤回、推迟到 P3，见「规划待办」(d)）**：卡片层的修复编号 `P2-Fn`，谓词可读 Rust 侧整局上下文（名册、remap 后时间线）。P2-F1 是「整卡缺失」，叶子路径表达不了：`check_golden` 在比对前用同一谓词从 TS 卡片里摘卡，每张记一处 P2-F1 差异；随后按 TS 编号规则（每类按排序后次序编号）把剩余视野卡重编号，并对 TS `cardSelection` 做同样的改名、删掉被摘卡的 id。没有可摘的卡时 TS 期望原样不动；重编号推不出的选卡变化会以登记表外差异暴露。新增入库黄金 `regression-a-remap-miss`：把回归局 A 里 DETAILS 侧（`input.slim.participants`）LCU pid 7 那人的 puuid 改成名册里没有的值，由 TS 脚本实际生成。
- **P2-F3 可达性**：LCU 路径的 remap 会丢掉对不上名册的帧玩家，入库黄金、本人 50 局均 0 处命中；SGP 路径不 remap，SUMMARY 缺人时可能出现。**因此 P2-F3 只可能出现在 SGP 来源的时间线上；而卡片层目前没有 SGP 对拍（SGP 冒烟只查快照），其覆盖只有谓词测试与单元测试。**
- **TS 疑似问题 4 / 6 / 7 不修（用户 2026-11-29 决定）**：4——Rust `NameTable` 从不返回空名，TS 的空英雄名分支在 Rust 不可达；6——只影响合成测试名，真实数据不触发；7——精简时间线已丢 `LEVEL_UP` 事件、帧为分钟粒度，没有更准的等级来源，NORMAL 加点次数本就约等于英雄等级。
- **P2 对拍口径（修复垫片，2026-11-29）**：黄金升到 v2，`expected` 追加 `timelineCards` / `teamContext` / `cardSelection`。这三段由 TS 生成器在两个修复垫片下产出：P1-F1 用 `vi.mock` 把 `classifyMode(400, 非 CHERRY)` 换成 `classifyMode(420, …)`；P1-F4 因 `buildDisplayName` 是模块私有函数而 mock 不到，改为重建 `CardInput`（先断言与 `snapshot.timeline` 逐字节相同）后把名册名字换成 F4 规则重算。`expected.snapshot` 仍是纯 TS，P1 登记项与各黄金的钉住计数不变；垫片本身不给卡片层引入登记项；卡片层只有上条的 P2-Fn，其余差异都是移植错误。`parity.rs` 同时接受 v1（只比 P1 部分）与 v2。
- **P3 对拍口径（2026-11-29）**：LCU 黄金升到 v3，`expected` 追加 `deaths` / `metrics` / `scores`，取自 F1 垫片打开的快照（`snapshot.timeline.deaths` / `.metrics` 与 `scoreSnapshot`，入库基准）；F4 只改名字、评分不读名字，不需要垫片。新增 SGP 评分黄金（`kind: "sgp"`，`scripts/parity/sgpGolden.eval.ts`），口径是基线管线 `toScoringInputs`，Rust 对应 `scoring::score::scoring_inputs_from_summary`；入库一份由回归局 A 合成的 `regression-a-sgp`，基准语料抽 300 局只在本机跑。P3 纯移植不新增登记项，各黄金的钉住计数不变。`selectVerdicts` 已移植（`score::select_verdicts`），但不进 `MatchAnalysis` 与黄金。
- **P3 标注评测（2026-11-29）**：`examples/label_agreement` 在 106 条标注上逐人复现 TS 总分与命中（`sgp-inputs` 模式，关键 45/92 + 犯罪 51/96 = 96/188，51.1%）；`app` 模式（`from_sgp` + `analyze`）同为 96/188 = 51.1%，两条装配的差异（待办 (b)）在这 106 条标注上没有改变命中。参与评测的 106 条全为 420 / 440（另有 1 条 450 不在评测口径内、被跳过），P1-F1 只影响 400，对一致率的影响为 0 局。
- **P3 分阶段登记（2026-11-29）**：P3-L1 与 P2-F2 在 Rust 里各有一个开关（`match_analysis::Fixes`，生产全开），登在 `parity::STAGED_FIXES`。对拍先关掉全部开关与 TS 黄金比（R₀ = P3a 纯移植，登记表外必须为 0），再按 L1 → F2 逐项打开、只比相邻两阶段；P3-L1 逐人重算新旧标签，P2-F2 逐卡重算死亡卡「队友」段，`deaths` / `metrics` / `scores` 一律不放行；后一阶段仍重跑前面各阶段的核对（累积核对）。黄金仍是 TS 纯行为，不随修复重生成；子项目 2 删除对拍时一并删除开关。实测（登记外均为 0）：入库 9 局 P3-L1 ×34、P2-F2 卡片 text 289 / numbers 33 / numbers.length 245；本人 50 局 P3-L1 ×125、P2-F2 text 1428 / numbers 64 / numbers.length 1343；SGP 评分 300 局 P3-L1 ×792（无卡片层）；SGP 冒烟 300 局违例 0。
- **P2-F2 复活常数**：取值、核实口径与结果见「规划待办」(d)（`examples/respawn_check`，违例率低于 10‰ 门槛）。

### 子项目 2 待办 / 待用户决定

- **【子项目 2 必做】P1-F3 在 app 路径尚未生效**：app 的 Rust `Stats` 没有声明 `visionWardsBoughtInGame`（`sightWardsBoughtInGame` 同样没有），所以经 `LcuGame::from_app_game` 进来的对局里 `controlWardsPlaced` / `visionWardsBought` 恒为 null。子项目 2 切换调用方时，必须把该字段带进 app 路径（`Stats` 加字段，或让 command 直接读原始 LCU JSON）。
- **【待用户决定】斗魂 1750「2v2」描述错误**：本机 LCU 队列表显示，当前开放的 1750 是「斗魂竞技场 3x6」（18 人，3 人一队），但 `classify_mode` 只要 `gameMode == CHERRY` 就给出「2v2 配对（每队两人）」的描述，TS 与 Rust 都是如此。原计划 P1-F5 只核实了 1700：`numPlayersPerTeam=16`、`maximumParticipantListSize=16` 是整局人数（16 = 8×2，与 2v2 相容），不能证明 1700 不是 2 人一队，所以未改。是否按 queueId 区分 2 人 / 3 人描述，由用户决定。

## P2 / P3 / 子项目 3 规划待办（P1 终审）

- **(a) P1-F1 级联**：400 局里，P2 / P3 阶段所有依赖分路的卡片、子分、标签与总分都会出现差异。P2 计划里要在两条路中选一：
  - TS 生成器加「修复垫片」：mock `modeContext` 把 400 算进去，黄金直接体现 F1，登记项保持在叶子字段层级；
  - 400 只保留快照黄金，不进评分黄金。
  
  终审倾向垫片。F4 若卡片文本含玩家名，同一问题同样适用。

  **P2 已落实（2026-11-29）**：卡片层用垫片（见「已登记差异」的「P2 对拍口径」）；死亡卡文本含玩家名，F4 同样走垫片。P3 的分数 / 标签黄金沿用同一机制，F1 影响评分的标注复测仍在 P3 执行。
- **(b) SGP 两条路径的装配不一致**：TS 基线 `scripts/baseline/corpus.ts#toScoringInputs` 直接用原始 `teamPosition`、不做推断，`mapId` 写死，名字为空；Rust 的 `from_sgp` + `build_snapshot` 会解析分路，并优先取 `summary.map_id`。SGP 冒烟只检查有真值分路的玩家。P3 / 子项目 3 要么让 `toScoringInputs` 输出真正的 SGP 对拍目标，要么把这处差异登记并附标注复测数据。

  **P3 进展（2026-11-29）**：Rust 侧有了 `toScoringInputs` 的镜像（`scoring_inputs_from_summary`）与 SGP 评分黄金，SGP 评分层可逐局对拍；`from_sgp` + `build_snapshot` 这条装配仍未对拍，`label_agreement --mode app` 给出它在 106 条标注上的一致率作对照。子项目 3 仍须二选一：基线管线改走 `from_sgp` + `analyze`（并以标注复测验收），或保留 `toScoringInputs` 口径。

  **子项目 3a 关闭（2026-12，规格 `2026-12-02-baseline-pipeline-rust-design.md`）**：基准管线迁 Rust（`examples/baseline_{collect,build,check,dist,diagnose}`，共用计算在 `match_analysis/baseline_build/`），两条 SGP 装配统一到 app 口径（`--input app`：`from_sgp` → 快照 → 时间线段 → `snapshot_scoring_inputs`）。R₀：`--input ts-compat` 与 TS 在同一份 raw 上逐键一致（容差 1e-9），`baseline_check` 报告逐字节一致、`baseline_dist` 逐值一致。R₁ 实测：67414 局 / 9252 DETAILS，806 格不变，单格最大偏移 0.03σ，`baseline_check` 通过，106 条标注 `sgp-inputs` 与 `app` 均 96/188、标签变化 0 条（与 R₀ 相同）。`scoring_inputs_from_summary` 只剩 `--input ts-compat` 与对拍在用，随子项目 2 删除；对拍改用钉住的 R₀ 数据（`src-tauri/tests/fixtures/scoring-data-r0/`）。`examples/label_freq` 并入 `baseline_dist --freq`，`P3_L1_TRANSITIONS` 移到 `scoring::labels`，`should_mirror_parity_transition_whitelist` 随之删除（两处引用同一常量）。3a 性能项已完成：`js_to_fixed` 快速路径、`lookup_stats`。TS 版脚本留作对照，手动跑法：`npx vitest run --config scripts/baseline/vitest.baseline.config.ts scripts/baseline/<build|sanity|distribution|diagnose>.eval.ts`。
- **(c) app 路径字段丢失风险（F3 待办的推广）**：app 的 `Stats` 里没有的任何 `LcuStats` 字段，经往返后都会变成 0 / None；个人语料两侧都有同一个洞，对拍看不出来。子项目 2 要加测试，确认每个 `LcuStats` 键都能在 `Game` 序列化后保留，或改成 command 直接读原始 LCU JSON。
- **(d) 【P3 必做】P2-F2「最近队友排除已阵亡队友」推迟到 P3（2026-11-29 审查撤回）**：P2 曾按「阵亡前 30 秒内被击杀即视为阵亡」修过 `nearest_ally_distance`，审查发现三处问题后撤回，卡片层恢复与 TS 逐字节一致：① 登记谓词放行任意距离增大，有漏判空洞；② TS `deathAttribution` 先判 `isolated`（最近队友 > 2000）再判 `collapse`，排除阵亡队友会把团灭阵亡（collapse，责任 0.3）翻成 isolated（责任 1.0），归责变差；③ 固定 30 秒两头都错（前期复活约 10–16 秒，后期 40–60 秒以上）。依据：时间线无复活事件，阵亡玩家的帧坐标停在倒地处（本人 50 局：阵亡后首帧 55% 仍在倒地点 300 码内，仅 11% 已在己方基地，37% 之后再没出现在基地），「下一帧出现在泉水」推不出复活。P3 重做方案：
  - 阵亡区间 `[t_kill, t_kill + respawn(level, 游戏时间)]`，等级取帧 `level`；复活常数须按当前版本核实后再用；
  - 归责先判 collapse 再判 isolated（或仅在附近没有队友先倒时才判 isolated）；
  - 卡片文本改为「最近存活队友约 N 码（K 名队友已先倒）」这类写法，让模型看得到队友先倒；
  - 用区间内的插眼 / 击杀 / 助攻事件校验区间（区间内有本人主动事件即说明已复活，估算有误）；
    - **2026-11-29 已核实（`examples/respawn_check`）**：常数取 wiki「Death」现行口径（基础 6–52.5 秒 × (1 + 时间影响系数)），未调。存活信号为再次阵亡（零宽限）、插眼 / 排眼（> 1 秒）、击杀（> 10 秒）；违例率入库黄金 1/526（1.9‰）、v3 黄金 4/2987（1.3‰）、ablation 22/6828（3.2‰），合计 27/10341（2.6‰），低于 10‰ 门槛。
    - **助攻不作存活信号**（用户决定）：首轮含助攻时违例 357/10341（34.5‰），其中 332 例是助攻；区间整体缩到 50% 仍有 26.3‰，说明问题在信号不在常数；塞恩（死后被动）9/31。残留技能、召唤物、持续伤害都能让阵亡者在死后很久仍被记助攻，现只单列参考（32.2‰），不进门槛。
    - 估算偏短一侧只能看 slack（区间终点到首个存活信号，不含助攻与再次阵亡）：p1 7 秒、p5 15 秒、中位 41 秒；p1 远小于 20 秒，未见系统性偏短。
  - 106 条标注复测，队内一致率不低于现状，并作为 P3 登记项（影响评分）。
  - **2026-11-29 落地结果**：归责顺序改动（先判队友先崩、孤立只看未倒的最近队友）试过，106 条标注 96→95/188（`sgp-inputs` 与 `app` 相同），3 处翻转：关键 −2、犯罪 +1。用户决定只落死亡卡文本（登记 P2-F2，只含卡片路径），归责改动另立待办 (e)。
  - **P3 已落实（2026-11-29）**：见「已登记差异」P2-F2 行与「P3 分阶段登记」说明；死亡卡文本写成「最近存活队友约 N 码（K 名队友已先倒）」/「存活队友：无（K 名队友已先倒）」，无人先倒时文本不变；阵亡归责与评分不变。
- **(e) 【待标注扩充】阵亡归责「先判队友先崩、孤立只看最近存活队友」**：2026-11-29 实测见 (d)，在 106 条标注上降 1 个命中，暂不落地；复活区间与 `respawn::ally_proximity` 已就绪。标注扩充到约 200 条后用消融重新评估。
- **P3 前性能项**：`js_to_fixed` 每次调用要格式化约 1100 个字符，在基线规模使用前需要加快速路径。P3 评分路径（归责、指标、打分）不调用 `js_to_fixed`，本项仍是子项目 3 在基线规模使用前的前置。
- **【子项目 2 清理】删前端内置基线**：切到 Rust 评分后，删掉前端 `src/services/ai/shared/scoring/data.ts` 对 `src/data/baseline/*.json` 的 import，避免约 0.5MB 数据在前端与 Rust 里各打包一份。
- **【子项目 3 性能项】** `lookup_stats` 的 key 字符串分配、`tl.clone()`：基线规模使用前需要优化。
- **SGP 宽容度**：非 Option 字段出现显式 `null` 会让整行被拒收，子项目 3 前需要做宽容处理。

## P3 附加：新标签体系（用户 2026-11-29 决定）

背景：败方打得不错的玩家缺少「安慰」性质的正面标签（例：TJ100_301085580005，败方 21/14/13 只得「正常」）；胜方「尽力」与 Carry 区分度低。用户决定重新规划个人标签，**直接在 Rust 版实现**（P3 评分移植之后落地），不先改 TS。

### 规则（按顺序判定，命中即停）

**胜方**

1. **Carry**：本队唯一最高分，且总分 ≥ 同位置 P90（沿用现状）
2. **碾压**：对线分项 ≥ 同位置 P90，且 14 分钟对位经济差 ≥ +1500；无分路或无时间线不出
3. **缚地灵**：团战分项 ≤ P10 且发育分项 ≥ P60（沿用现状）；**按条件判定，不看旧标签**（旧标签为尽力 / 被爆的胜方，满足条件同样是缚地灵）
4. **正常**

胜方不再有「尽力」（原分位 ≥ P80 的胜方玩家落到「碾压」或「正常」）。

**败方**

1. **甩锅**：即原「被连累」改名，判定不变（总分 ≥ P70，或本队唯一最高且 ≥ P40）
2. **缚地灵**：判定沿用现状（团战 ≤ P10 且发育 ≥ P60），**按条件判定，不看旧标签**（旧标签为被爆的败方，满足条件同样是缚地灵）；**犯罪优先于缚地灵**（败方旧标签为犯罪时保持犯罪，不转缚地灵）；**排在「尽力」之前**，负面信号不被总分盖掉（用户 2026-11-29 决定）
3. **尽力**：总分 ≥ 同位置 P50，但不够「甩锅」
4. **被爆 / 犯罪**：判定与顺序沿用现状
5. **正常**

### 大盘频率（2026-11-29，3000 局排位，有时间线；按修订后的顺序（缚地灵按条件、先于尽力，犯罪优先）由 Rust `examples/baseline_dist --freq`（原 `label_freq`，2026-12 并入）重算，初版 TS 脚本 `scratchpad/labels2/zzLabelFreq.eval.ts` 的数与之差 ≤ 0.02）

| 胜方 | 每局人数 | 出现局占比 | 败方 | 每局人数 | 出现局占比 |
|---|---|---|---|---|---|
| Carry | 0.61 | 61% | 甩锅 | 1.00 | 87% |
| 碾压 | 0.24 | 20% | 尽力 | 0.49 | 37% |
| 缚地灵 | 0.16 | 14% | 犯罪 | 0.83 | 71% |
| 正常 | 3.99 | — | 被爆 | 0.57 | 27% |
| | | | 缚地灵 / 正常 | 0.05 / 2.05 | 5% / — |

### 落地方式

- P3 先把 TS `labels.ts` 原样移植并对拍零差异，再以登记项 **P3-L1** 落地新规则。谓词必须同时满足：
  - Rust 新标签能由 Rust 自身的分数按上面规则重算得出（逐人一致）；
  - TS 旧标签 → Rust 新标签只允许以下对应（其余必须相同）：
    - 被连累 → 甩锅
    - 胜方：尽力 → 碾压 / 正常；正常 / 缚地灵 / 被爆 → 碾压；被爆 → 正常（胜方不再有「被爆」）；尽力 / 被爆 → 缚地灵（满足缚地灵条件时，用户 2026-11-29 决定）
    - 败方：正常 / 被爆 → 尽力（败方「缚地灵」排在「尽力」之前，不会转成尽力）；被爆 → 缚地灵（满足缚地灵条件时，负面信号不被总分盖掉）
    每条转换仍须与 Rust 分数重算结果一致；落地时报告各转换命中人数。
- 新标签不改总分：106 条标注的队内一致率（按总分）不受影响；「犯罪」规则未变，最犯罪口径不变。
- 类型：新增「甩锅」「碾压」，取消「被连累」（保留为只读旧名，用于解析存量快照）；「尽力」仅败方。
- **P3 已落实（2026-11-29）**：登记项 P3-L1（分阶段，12 种转移白名单）；3000 局大盘 `baseline_dist --freq`（原 `label_freq`）全部在容差内、转移全在白名单内；106 条标注 96/188 不变。

### 子项目 2 下游映射（前端切换到 Rust 结果时一并做）

| 位置 | 改动 |
|---|---|
| 标签徽章配色 | Carry / 碾压 金色；甩锅 / 尽力 琥珀或绿色；被爆 橙色；犯罪 / 缚地灵 红色 |
| AI 复盘章节 | Carry / 碾压 / 甩锅 / 尽力 →「谁打得好」（由「谁尽力了」改名）；被爆 →「谁被打爆」；犯罪 / 缚地灵 →「谁要背锅」 |
| 赛后弹卡、分享卡文案 | 新增「甩锅」（如「这把真不怪你」）、「碾压」（如「对位被你打穿了」）文案 |
| 「尽力」语义变化（**无报错的隐性坑**） | 尽力从胜败都可能变为**仅败方**：`shareFacts.ts` 的尽力文案（现为「赢了，我出力不少」）须改成败方口吻；`stage2-critique.ts` 里「谁尽力了」章节「败方不得出现」的约束须删除；`scoredAttribution.ts` 只匹配「被连累」的分支改为「甩锅」；TS 标签类型、`LABEL_COPY`、`LabelBadge` 配色、`critiqueTemplate` / `postprocess` 章节表、stage2 提示词补齐甩锅 / 碾压 |
| 旧标注展示 | 存量快照里的「被连累」展示为「甩锅」，不改写存量；旧的胜方「尽力」原样展示 |
