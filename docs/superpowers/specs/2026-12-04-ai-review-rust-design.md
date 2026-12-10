# AI 复盘迁 Rust（子项目 3b-1）设计

日期：2026-12-04

## 背景

用户 2026-11-30 决定计算、离线管线与全部 AI 都迁 Rust、TS 只做展示，并选择「每期迁完即切换对应前端」。分期：

| 期 | 内容 | 状态 |
|---|---|---|
| 3a | 基准管线 | 已合并（#222） |
| **3b-1（本文）** | 模型客户端补强 + AI 复盘（提示词、证据接地、后处理、缓存）迁 Rust 并切前端 | |
| 3b-2 | ai-eval（capture / run / summary / blind / unblind / metrics）迁 Rust | 依赖 3b-1 |
| 3c | 其余 AI 功能：选人建议、对局搜索、标签建议、标签申诉 | 依赖 3b-1 客户端 |
| 2 | 复盘评分切 Rust command、新标签上线、删除全部 TS 计算代码 | 最后 |

现状：模型调用层已在 Rust（`src-tauri/src/command/ai.rs`，reqwest、SSE、重试、首字超时、错误映射；TS `stream.ts` 只拼请求并经 Tauri Channel 收块）。AI 复盘的提示词拼装、证据接地与后处理（`src/services/ai/matchDetail/` 约 2600 行源码、约 3200 行测试）、缓存（localStorage）、IO 编排（`services/ai/index.ts`、`composables/useMatchAIAnalysis.ts`）都在 TS。快照、时间线卡片与评分已在 Rust（`match_analysis/`）。

## 用户决定（2026-12-04）

1. **后处理在 Rust、逐块清洗**：Rust 每收到一块就对累计全文做后处理，向前端推清洗后的完整 markdown；流式期间不暴露编造数字（与现状体验一致）
2. **缓存移到 Rust**：app 数据目录 JSON 文件，键格式与 100 条 LRU 不变；localStorage 旧缓存作废
3. **最终渲染留在前端**：markdown-it 渲染与 DOM 装饰（名字加粗、引用上标、数字高亮）属于展示，保留 TS；Rust 只输出清洗后的 markdown
4. **3b 拆成 3b-1 / 3b-2**

## 范围

做：

- Rust 模块 `src-tauri/src/ai_review/`（提示词、证据接地、后处理、缓存、编排）
- 模型客户端补强：抽出 Rust 内部可调用的流式接口；接入点 / 模型解析（`resolveModel` / `pickModel` 场景覆盖）迁 Rust；取消
- 新 command `analyze_match_ai` 与 `cancel_ai_stream`
- 提示词与后处理的 TS↔Rust 逐字对拍
- 切换前端 AI 复盘入口，删除 TS `matchDetail/`（展示部分除外）、`stage2Cache`

不做：

- ai-eval（3b-2）
- 选人建议、对局搜索、标签建议、标签申诉（3c）；它们继续走现有 `stream_ai_analysis`，该 command 保留
- TS 评分核心（`shared/`）删除（子项目 2；复盘页仍在用）
- 提示词内容、后处理规则的任何改动（纯迁移）

## 结构

`src-tauri/src/ai_review/`（按子领域拆，类型与函数同模块）：

| 模块 | 内容（对应 TS） |
|---|---|
| `prompt/` | stage2 整局 / 单人提示词（`critique.ts`、`prompts/stage2-critique.ts`、`prompts/stage2-player.ts`、`prompts/factCard.ts`、`plainScore.ts`、`critiqueTemplate.ts`）、近期画像（`player-insight.ts`、`recentProfile*`）、备注注入 |
| `grounding/` | 数字白名单（`extractNumbers`）、后处理（`postprocess.ts`）、张冠李戴（`misattribution.ts`）、兜底文案（`renderFallbackCritique`） |
| `cache.rs` | 缓存，键 `ai_match_detail_stage2_{gameId}_{modeKind}[_p{pid}][_tl]_{model}`，100 条 LRU，文件在 app 数据目录 |
| `mod.rs` | 编排：快照 → 评分归因 → 提示词 → 查缓存 → 流式 → 逐块清洗 → 写缓存 |

模型客户端（在 `command/ai.rs` 基础上）：

- 抽出 `stream_chat(target, messages, opts, on_chunk) -> Result<String, AiError>` 供 Rust 内部调用；现有 `stream_ai_analysis` 改为调用它，行为不变
- 接入点解析迁 Rust：按 `aiProvider`、`aiModels`、场景覆盖解析目标；TS `resolveModel` / `pickModel` 在 3c 完成前仍保留给其他功能
- 取消：按 `requestId` 登记进行中的请求，`cancel_ai_stream(requestId)` 中断 reqwest 流

## Command 与事件

`analyze_match_ai({ game, mode, participantId?, requestId }, onEvent: Channel)`：

- `game` 为前端已持有的 LCU `Game`；时间线、英雄名、同局玩家近期战绩、备注由 Rust 自取（现 `services/ai/index.ts` 与 composable 的 IO）
- Channel 事件（枚举，前端按 `kind` 分发）：
  - `cards`：时间线卡片
  - `attribution`：评分归因
  - `entities`：实体事实
  - `content { markdown }`：清洗后的完整文本，每块推一次
  - `done { cached }`、`fallback { markdown, reason }`、`error { message }`：每请求恰好一个终止事件（沿用现 `settle` 保证）

`cancel_ai_stream(requestId)`：中断请求，不推终止事件，不写缓存。

## 出错处理

| 情况 | 处理 |
|---|---|
| 对局不足 300 秒 | 直接推固定文案 + `done`，不调模型（同现状） |
| 拉时间线失败 | 按无时间线口径继续（同现状） |
| 近期战绩 / 备注拉取失败 | 对应段落缺省，不中断 |
| 流式失败（超时、HTTP 错误） | 推 `fallback`（模板兜底文案） |
| 取消或切走后发起新请求 | 中断，不推终止事件，不写缓存 |
| 缓存文件损坏 | 当作无缓存并重写 |

## 验收

1. **提示词对拍**：`noTimelineBaseline.spec.ts.snap` 的 7 份快照 + 回归局 A/B + 本人 50 局（`scratchpad/parity-golden-v3` 的输入）用 TS 生成提示词黄金，Rust 拼出的 system / user 提示词与数字白名单逐字一致
2. **后处理对拍**：TS 单测全部移植；另用一批合成模型输出（编造数字、越界 / 错位引用、张冠李戴、重复段落、评分术语、半截流式文本）在 TS 与 Rust 上清洗，结果逐字一致。逐块场景：同一输出按多种切块方式喂入，每块的清洗结果都与 TS 对同一前缀的结果一致
3. **真机**：dev 版经 MCP bridge 打开 1 局整局复盘与 1 局单人复盘，确认流式期间无编造数字、取消真中断、二次打开命中缓存
4. **门禁**：`npm run check`、`npm run test`、`cargo test`、`cargo test --examples`

对拍黄金生成脚本与其输入不入库个人数据（名字、puuid、gameId 只留在 scratchpad）；入库黄金只用匿名回归局与合成局。

## 收尾

- 删除 TS `matchDetail/` 中除展示（`renderReport` 的 markdown 渲染与 DOM 装饰）外的代码与测试、`stage2Cache.ts`；前端 composable 改为订阅 Channel 事件
- 3b-2 复用本期的提示词与后处理；对拍脚本随子项目 2 删除

## 落地备注（3b-1，2026-12）

- Rust 模块：`ai_review/{grounding,prompt,cache,io,parity}`、`ai_model.rs`；命令 `analyze_match_ai`、`cancel_ai_stream` 注册在 `main.rs`
- 评分口径 `ai_review::AI_REVIEW_FIXES = Fixes::NONE`（与 TS 复盘页一致）；子项目 2 切评分时改为 `ALL`
- 事件：`cards` 额外带时间线状态 `status`；数字白名单不再下发前端
- 正则：新增依赖 `fancy-regex`（JS 回溯与前后断言语义）
- TS `matchDetail/` 只删了编排（`analyzeMatchDetail`）与 `stage2Cache`；提示词 / 清洗 / 归因代码仍被复盘页、对局页 AI 分析、`scripts/ai-eval` 与对拍生成器使用，3b-2 迁完 ai-eval 后删除；清洗抽成 TS `cleanReportMarkdown`，`renderAnalysisReport` 只剩渲染
- 对拍：`scripts/parity/aiReviewGolden.eval.ts` 生成，`examples/ai_review_parity.rs` 比对；入库 7 份匿名 / 合成黄金，本人 50 局在 scratchpad；7 份无时间线快照由 Rust 测试直接读 .snap
- 已知 TS 既有缺陷（本期不修，原样迁移）：近期画像 / 备注在生产中从未进入提示词——`ParticipantIdentity` 不序列化 `participantId`、`Participant` 没有 `teamPosition`，画像请求恒为空。修复需另开任务（会改变提示词内容）
- **Queue 400**：AI 复盘使用 P1-F1 修复后的模式分类，queue 400 按有分路处理；子项目 2 之前，复盘页 TS 评分卡仍把 queue 400 当无分路。普通匹配对局的 AI 点评可能与评分卡不一致，用户已于 2026-12-06 接受
- **SSE 修复已进生产**：`stream_chat` 改为从字节缓冲按行解码；此前跨网络分片的多字节字符会变成 U+FFFD。所有使用 `stream_ai_analysis` 的 AI 功能都受益
- **`serde_json` 已开启 `float_roundtrip`**：JSON 小数解析逐位精确
- **真机验收（Task 12）推迟**：当时客户端处于 EndOfGame / InProgress，发版前必须补跑
- **后续：配置日志泄露 API key**：`config.rs:145`、`config.rs:502` 以 debug 级别打印配置值（含 API key）。早于 3b-1，另行修复
- **后续（3b-2）**：删除 `critique.ts` 须改 `src/services/ai/__tests__/modelConfig.spec.ts` 中 `STAGE2_MODEL` 的导入；`BOGUS_TAG` 尚未移植，ai-eval 指标需要它
