# 局内 / 选人 AI 分析迁 Rust（子项目 3c-1）设计

日期：2026-12-11

## 背景

用户 2026-11-30 决定计算、离线管线与全部 AI 都迁 Rust、TS 只做展示，每期迁完即切换对应前端。已完成：3a 基准管线（#222）、3b-1 AI 复盘（#224）、3b-2 ai-eval（#225）。

剩余 AI 功能（2026-12-11 摸底）：局内分析、选人分析、对局搜索、标签建议、标签申诉，均经 TS `stream.ts` → Rust `stream_ai_analysis` 调模型，提示词在 TS。用户 2026-12-11 决定：

- **标签申诉并入子项目 2**（其输入 `PlayerView` 来自 TS 复盘评分模型，随子项目 2 一起切 Rust）
- **3c 拆两期**：3c-1 局内 + 选人分析（本文）；3c-2 对局搜索 + 标签建议 + 设置页模型选择显示

现状（3c-1 范围）：

- 入口：`src/services/ai/index.ts` 的 `analyzeGameWithAIStream`（场景 `inGame`，提示词 `prompts/team.ts` 240 行）与选人分支（场景 `champSelect`，`prompts/champSelect.ts` 201 行），共用 composable `useGamingAIAnalysis`（按 `phase === 'ChampSelect'` 分流）
- 输入：前端 `useSessionSync` 的 `SessionData`（`get_session_data` + 会话事件）
- 提示词依赖的 IO：英雄名（`get_champion_options`）、`aiUsePlayerNotes` 开关、备注（pinia `usePlayerNotesStore`）、OP.GG（`get_champion_meta` / `get_lane_counters`）、版本改动（`get_champion_patch_note`）；纯函数辅助 `player-insight.ts`（150）、`prompts/shared/{discipline,opggIntel,patchNotes}.ts`
- 模型：`resolveModel(scene, DEFAULT_MODEL)` + 流式，非 JSON 模式；输出经 `cleanReportMarkdown` 后 `renderAnalysisReport` 渲染
- 无缓存；**无法取消**（`stream.ts` 不传请求 ID）
- 测试：team 9、teamPlayer 6、champSelect 26、`useGamingAIAnalysis` 7；无快照
- 死代码：`analyzeGameWithAI`、单人分支（`team-player.ts`、`buildPlayerAnalysisPrompt`）无生产调用；`shared/recentProfile*` 无非测试引用

## 范围

做：

- Rust 模块 `src-tauri/src/ai_game/` 与 command `analyze_game_ai`
- 提示词 TS↔Rust 逐字对拍
- 切换 `useGamingAIAnalysis` 为订阅事件；删除对应 TS（`prompts/`、`player-insight.ts`、`noteBrief.ts`、`index.ts` 分析函数、单人分支、`analyzeGameWithAI`）与死代码 `shared/recentProfile*`

不做：

- 对局搜索、标签建议、设置页模型显示（3c-2）；标签申诉（子项目 2）
- 提示词内容改动（纯迁移）；新增缓存

## 结构

`src-tauri/src/ai_game/`（类型与函数同模块）：

| 模块 | 内容（对应 TS） |
|---|---|
| `prompt/team.rs` | 局内整队分析（`team.ts`），含玩家洞察（`player-insight.ts`） |
| `prompt/champ_select.rs` | 选人分析（`champSelect.ts`） |
| `prompt/shared.rs` | 纪律约束（`discipline.ts`）、OP.GG 情报格式化（`opggIntel.ts`）、版本改动摘要（`patchNotes.ts`）、备注速览（`noteBrief.ts`，可复用 3b-1 `prompt/profile.rs` 的备注逻辑则复用） |
| `mod.rs` | 编排：取会话 → 英雄名 / OP.GG / 版本改动 / 备注 → 拼提示词 → 流式 → 每块清洗 → 推完整 markdown；IO 经 trait 抽象以便测试 |

复用：3b-1 的 `command::ai::stream_chat` / 取消登记 / `cancel_ai_stream`、`ai_model` 场景解析（`inGame` / `champSelect`，回退 `DEFAULT_MODEL`）、`ai_review::grounding::clean_report`（无额外材料，等同 TS `cleanReportMarkdown(x)`）；OP.GG 与版本改动直接调已有 Rust 函数（省一次 IPC）。

## Command 与事件

`analyze_game_ai({ requestId }, onEvent: Channel)`：

- 会话由 Rust 自取（`get_session_data` 同一逻辑），前端不再传 `SessionData`
- 选人阶段走选人分析，其余走局内分析（与现 composable 分流一致）
- 备注读配置 `playerNotes`（pinia 备注的持久化位置；3b-1 AI 复盘同此读法），`aiUsePlayerNotes` 开关照常生效
- 事件：`content { markdown }`（清洗后完整文本，每块一次）；终止事件 `done` / `error { message }` 每请求恰好一个
- 取消：`cancel_ai_stream(requestId)` 真中断，不推终止事件

## 出错处理

| 情况 | 处理 |
|---|---|
| 不在选人 / 对局中（拿不到会话） | `error`「当前不在对局中」，不调模型 |
| OP.GG / 版本改动 / 英雄名拉取失败 | 对应段落缺省，继续（同现状） |
| 备注读取失败 | 当作无备注 |
| 模型调用失败（超时、HTTP 错误） | `error`，文案沿用现 composable |
| 重新点分析 / 关面板 / 离开对局页 | 取消旧请求，不推事件；前端丢弃过期请求事件 |
| `invoke` 返回而无终止事件 | 1.5 秒后结束加载并提示重试（沿用 3b-1） |

## 验收

1. **提示词对拍**：TS 用合成会话数据生成黄金（system + user），Rust 逐字一致。覆盖局内 / 选人、5v5 / 大乱斗、有无备注、OP.GG 有无数据、版本改动有无、选人禁用与阶段的各种状态。入库黄金只用合成数据
2. **单元测试**：TS 原有测试（team、teamPlayer 中仍有生产路径的部分、champSelect、composable）全部移植或改写；编排用假后端测取消、失败、不在对局中
3. **真机**：dev 版在选人与对局中各点一次分析，确认流式、重新点能中断旧请求、内容与原来同类；需用户开局，不满足则推迟
4. **门禁**：`npm run check`、`npm run test`、`cargo test`、`cargo test --examples`

## 隐私

入库黄金只用合成数据；日志不打印提示词、模型输出、玩家名、备注。

## 收尾

- 删除上述 TS；`stream.ts` / `modelConfig.ts` 仍服务 3c-2 范围的功能，本期保留
- 更新 `docs/superpowers/specs/2026-11-28-rust-match-analysis-design.md` 的迁移进度备注（若有对应段落）

## 落地备注（3c-1，2026-12）

- Rust 模块：`ai_game/{prompt/{shared,team,champ_select},synthetic,parity,io}`；命令 `analyze_game_ai`（请求 `{ request: { requestId } }`）注册在 `main.rs`，取消复用 `cancel_ai_stream`
- `opggMode` 由 Rust 按 `queueId`（450 → aram）判定；备注只在局内分支读，与 AI 复盘共用 `ai_review::io::load_note_briefs`
- 事件：`content { markdown }`（每块 `clean_report`）/ `done` / `error { message }`；错误文本为原始原因，前端加前缀；空原因 → 「AI 请求失败」
- **用户决定 2026-12-11「激进风格」**：迁移中修掉两处既有缺陷而非原样移植——`mainPosition` 未知时省略（分路数据不存在）；近期胜率按真实胜负场计算，0 负场不再记 0%。`recentProfile*` 已删除，`buildRecentProfile` 等内联进 `scripts/parity/recentProfile.ts`，供 3b-1 黄金生成器使用
  - 选人提示词对该模式无对局的玩家写「近期该模式暂无对局」，不再写「近期胜率 0% KDA 0.00」
- **偏离规格**：关面板不取消请求，保留「关面板再回来看进度」的既有行为（与出错处理表不同）；重新分析与卸载（离开对局页）会取消，加载中「重新分析」按钮保持可点
- **Rust 会话镜像**（`command/session_mirror.rs`）：观察 `session.rs` 的 5 处会话推送与 game-state-changed；新一轮选人开始时重置；结构性测试守护这些钩子。存在原因：不能重跑 `get_session_data`（它会领新序列号，作废前端在途任务）；空 phase 忽略，结算后仍可分析
- **提示词对拍**：16 份合成黄金（局内 9、选人 7）逐字节一致。生成器已删除，黄金现为冻结基线（`ai_game::parity` 测试校验份数、输入一致、矩阵覆盖与残缺拒收）；以后改提示词须同时更新黄金
- **真机验收（Task 9）推迟**：用户当时不在对局中
- 另修：`get_champion_options` 不再因锁中毒 panic；长空白线性测试改稳（8 倍缩放、阈值 24）；`tests/ai-features.eval.ts` 不再引用已删提示词
- 删除：`services/ai/prompts/`、`player-insight.ts`、`shared/noteBrief.ts`、`shared/recentProfile.batch.ts`（含 spec）与 `index.ts` 的分析函数
- 留给 3c-2：对局搜索、标签建议、设置页模型展示；`stream.ts`、`modelConfig.ts`、`endpoint.ts` 保留至此
