# ai-eval 迁 Rust（子项目 3b-2）设计

日期：2026-12-06

## 背景

用户 2026-11-30 决定计算、离线管线与全部 AI 都迁 Rust、TS 只做展示，每期迁完即切换对应部分。3b-1（#224）已把 AI 复盘的提示词、证据接地、后处理、缓存与可取消流式迁到 Rust（`src-tauri/src/ai_review/`）。本期把 AI 复盘的离线评测工具 `rank-analysis-app/scripts/ai-eval/`（约 1400 行 TS / mjs，vitest 驱动）迁到 Rust，复用 3b-1 的提示词与清洗代码。

现状：

- `capture.mjs`：连 LCU 抓最近对局与 SGP 时间线 → `fixtures/games/<id>.json`（`{ game }`，LCU 对局）、`fixtures/slim/<id>.json`（精简时间线）、`fixtures/{index,champions}.json`
- `run.eval.ts`：每局 × {整局, 单人} × 变体（S = 带时间线，S0 = 不带）× 轮次，调 Stage 2 → `results/{变体}{EVAL_TAG}.jsonl`；提示词版本间的 A/B 靠在不同代码版本上用不同 `EVAL_TAG` 各跑一次
- `summary.eval.ts`：按 `metrics.ts` 的指标（编造数字率、引用错误、渲染后引用错误、无引用过程句、具体性、伪标签、评分术语、标签一致率、分位）出 `summary.md` 与通过线
- `blind.eval.ts` / `unblind.eval.ts`：A/B 盲评页（24 对随机配对）与胜率统计（≥ 65% 为通过）
- `worker.ts`：设了 `DASHSCOPE_API_KEY` 直连 DashScope，否则走 worker 中转；模型取 `EVAL_MODEL` 或 `data/ai-config.json`
- 语料 `fixtures/` 与结果 `results/` 不入库；本机目前没有

## 用户决定（2026-12-06）

1. **语料两条路都做**：Rust 重写 capture（与线上同口径的 LCU 对局）+ 新增导入工具，把 scratchpad 里本人 50 局（LCU 对局 + 时间线）直接转成语料，不开客户端也能跑

## 范围

做：

- 库模块 `src-tauri/src/ai_review/eval/`（语料读写、指标、汇总、盲评配对）与离线程序（`src-tauri/examples/`，不进安装包）
- 3b-1 未移植的 `BOGUS_TAG`（ai-eval 指标要用）
- 指标 TS↔Rust 对拍
- `package.json` 的 `eval:*` 改调 cargo；删除 `scripts/ai-eval/`

不做：

- 删除 `src/services/ai/matchDetail/` 剩余的提示词 / 清洗 / 归因代码：局内 AI 分析（3c）、复盘页（子项目 2）与对拍黄金生成器仍在用
- 新的评测指标或变体；提示词内容改动

## 结构

| 程序 | 替代 | 说明 |
|---|---|---|
| `ai_eval_capture` | `capture.mjs` | 连 LCU 抓最近对局与 SGP 时间线，落盘格式与现状完全一致；凭据沿用 3a `baseline_collect` 的获取方式，token 不打印不落盘 |
| `ai_eval_import` | 新增 | 把 scratchpad 本人 50 局（LCU 对局 + 时间线）转成同格式语料 |
| `ai_eval_run` | `run.eval.ts` | 局 × {整局, 单人} × 变体（S / S0）× 轮次；提示词与清洗直接调 3b-1 Rust（`ai_review::AI_REVIEW_FIXES` 与入库基准，同生产口径）；模型调用走 3b-1 `stream_chat`（设了 `DASHSCOPE_API_KEY` 直连，否则 worker 中转）；并发 3；`EVAL_VARIANTS/RUNS/LIMIT/TAG/MODEL` 改为命令行参数；结果 jsonl 字段与现状一致 |
| `ai_eval_summary` | `summary.eval.ts` | 指标 + 通过线 → `summary.md` |
| `ai_eval_blind` / `ai_eval_unblind` | 盲评两件套 | 盲评页用 `pulldown-cmark` 基础渲染（两边同渲染，比较公平）；配对与抽样确定可复现；胜率 ≥ 65% 为通过 |

库模块 `ai_review/eval/` 放语料读写、指标（`metrics.ts` 移植）、汇总与盲评配对，供各程序共用。

## 出错处理

| 情况 | 处理 |
|---|---|
| capture 时客户端没开 / 拿不到 SGP token | 报错退出，提示先登录客户端 |
| 某局时间线拉不到 | 只写对局文件；`run` 的 S 变体跳过该局并计数 |
| 模型调用失败（超时、HTTP 错误） | 该条结果记 `error` 写进 jsonl，不中断整批；`summary` 单独统计失败数 |
| 中途 Ctrl-C | 已写结果保留；`run` 按「局 × 模式 × 变体 × 轮次」跳过已完成项，可续跑 |
| 结果文件坏行 | `summary` 跳过并计数 |

## 验收

1. **指标对拍**：TS `metrics.ts` / `summary` 对一批合成模型输出与（有则）真实 `results/*.jsonl` 生成标准答案，Rust 同一输入下各指标逐值一致（容差 1e-9），`summary.md` 数字一致
2. **单元测试**：`metrics.spec` 全部移植；capture / import 不碰网络（mock）；`run` 的续跑与失败计数用假后端测
3. **真实小跑**：3 局 × S × 1 轮跑通 capture（或 import）→ run → summary → blind，约 6 次模型调用；capture 需客户端在大厅（gameflow phase 为 None / Lobby），不满足就用 import 语料
4. **门禁**：`npm run check`、`npm run test`、`cargo test`、`cargo test --examples`

## 隐私

评测语料与结果只放 `scripts/ai-eval/fixtures`、`results/`（不入库）；盲评页按局编号，不出现玩家名；程序不打印玩家名、puuid、gameId 与 token。入库测试只用合成数据。

## 收尾

- `package.json` 的 `eval:run|summary|blind|unblind` 改调 cargo；删除 `scripts/ai-eval/`
- `src/services/ai/__tests__/modelConfig.spec.ts` 的 `STAGE2_MODEL` 导入保留（`critique.ts` 本期不删）
- 更新记忆「评分基准与评测管线」的评测命令

## 落地备注（3b-2，2026-12）

- 库：`ai_review/eval/{metrics,results,summary,blind,corpus}`；`grounding::postprocess::bogus_tag_count`（补 3b-1 未移植的 BOGUS_TAG）
- 程序：`examples/ai_eval_{capture,import,run,summary,blind,unblind}`；`npm run eval:*` 已切到 cargo；采集 / 运行的编排与 worker 客户端放在 example 目录（同 baseline_collect 先例）
- 运行器按生产口径：重开局跳过、时间线只用于地图 11 / 12、本人按 puuid；续跑默认只保留成功行、失败行重跑，`--fresh` 清空；续跑拒绝混用不同模型
- worker 中转不走 `stream_chat`（根路径 + `enable_thinking`），DashScope 直连走 `stream_chat` 并把总超时放宽到 120s
- 盲评页 `pairId` 改为 `g<局序号>-<模式>`，局标签去掉 gameId 与时间；链接协议做白名单清洗、图片丢弃；`pulldown-cmark` 为 dev-dependency
- 语料：capture 合并写 `index.json`，import 整体替换语料；默认路径相对 crate 目录
- 对拍：`src-tauri/tests/fixtures/ai-eval/{metrics,summary,blind}.golden.json`（合成数据，TS 生成器已随目录删除，黄金冻结为回归基线）
- capture 直接写裁剪时间线（替代 `dump_slim_fixtures` + `backfill-positions.mjs`）；`export-regression.mjs` 不移植
- LCU 凭据代码抽到 `examples/baseline_collect/lcu.rs`，两程序共用
- 真实小跑（Task 9，2026-12-06，import 48 局）：6/6 次模型调用成功（DashScope 直连，deepseek-v4.1-flash-1017，p50 6562 ms），续跑跳过全部 6 项；summary：fabricatedRate 0.002、renderedCitationErrorRate 0.012、uncitedProcessPerDoc 0.167、scoreJargon 0；blind / unblind 冒烟通过；隐私核对：blind / key / summary 中 gameId 命中 0 次
- 真实 capture 推迟：客户端处于 ChampSelect 时阶段闸门正确拒绝（退出码 3）
- 遗留：`matchDetail/` TS 留给 3c 与子项目 2；`modelConfig.spec.ts` 的 `STAGE2_MODEL` 导入保留
