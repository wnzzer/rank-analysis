# 基准管线迁 Rust（子项目 3a）设计

日期：2026-12-02

## 背景

对局分析迁 Rust 已完成 P1–P3（#218–#221）：快照、时间线卡片、阵亡归责、指标、评分、标签都已在 `src-tauri/src/match_analysis/`，并与 TS 逐局对拍。但复盘评分依赖的国服大盘基准（`src/data/baseline/{baseline,thresholds}.json`）仍由 Node 脚本 `scripts/baseline/` 生成，脚本直接 import TS 评分代码，TS 核心因此删不掉。

用户 2026-11-30 决定：计算、离线管线和全部 AI（提示词、模型调用、评测）都迁 Rust，迁完再一次性删 TS。拆为四期，每期迁完即切换对应前端：

| 期 | 内容 |
|---|---|
| **3a（本文）** | 基准管线：采集、构建、检查、分布、诊断 |
| 3b | 通用 Rust 模型客户端 + AI 复盘（提示词、接地、后处理）+ ai-eval |
| 3c | 其余 AI 功能：选人建议、玩家洞察、标签建议、对局搜索 |
| 2 | 复盘评分切 Rust command、新标签上线、删除全部 TS 计算代码与 Node 脚本 |

## 范围

做：

- 离线程序 `baseline_collect` / `baseline_build` / `baseline_check` / `baseline_dist` / `baseline_diagnose`（`src-tauri/examples/`，不进安装包）
- 库内共用计算 `match_analysis/baseline_build/`：矩累加、十分位、胜负均分差与相关
- 两阶段验收：R₀ 与 TS 逐值对拍；R₁ 切到 app 口径并以标注复测验收
- 大语料前置性能项：`js_to_fixed` 快速路径、`lookup_stats` 去键分配
- `package.json` 的 `baseline:*` 改调 cargo

不做：

- 删除 TS 脚本与 TS 评分核心（子项目 2；3a 期间 TS 脚本是 R₀ 的对照组）
- ai-eval（3b）
- 评分规则、权重、标签规则的任何改动

## 结构

| 程序 | 替代 | 说明 |
|---|---|---|
| `baseline_collect` | `collect.mjs` | SGP SUMMARY BFS 雪球采样 + DETAILS 补拉 |
| `baseline_build` | `npm run baseline:build` | raw → `baseline.json`、`thresholds.json` |
| `baseline_check` | `baseline:check` | 胜方均分 − 败方均分 > 0.3（排位 420/440、n ≥ 200 的格子不达标即失败） |
| `baseline_dist` | `baseline:dist` + `examples/label_freq` | 标签分布；`label_freq` 并入 |
| `baseline_diagnose` | `baseline:diagnose` | 回归局 A/B 与 eval 夹具的校准报告 |

共用计算在 `src-tauri/src/match_analysis/baseline_build/`（与 `scoring/baseline.rs` 读取侧同一子领域），语料读取（`games.jsonl` 解析、DETAILS gz 读取与 `slim_from_raw`）抽成一处，供 build / check / dist / `train_wp` / `label_freq` 共用。

## 两阶段验收

### R₀：纯移植

`baseline_build --input ts-compat` 走 `scoring_inputs_from_summary`（TS `toScoringInputs` 的镜像：原始 `teamPosition`、地图写死、名字为空），在同一份 raw 上产出的两份 JSON 与 TS 版逐键一致：

- 数值容差 1e-9，`meta.builtAt` 不比
- 格子集合、`n`、`perQueue`、`versions`、`sampleGames`、`detailsGames` 完全一致
- `baseline_check` 与 `baseline_dist` 的报告数字与 TS 版一致

R₀ 不通过不进入 R₁。

### R₁：切到 app 口径

默认 `--input app`：走 `from_sgp` + `analyze`，即 app 复盘的同一条装配路径（分路解析、地图取 SUMMARY）。重建基准与阈值后验收：

1. `baseline_check` 通过
2. 106 条标注一致率（`label_agreement`，`sgp-inputs` 与 `app` 两种 mode）不低于 R₀ 基准下的值（96/188）；下降即停下报告，不提交
3. 只出报告、不设门槛：标签频率（`baseline_dist`）、R₀ → R₁ 每格均值变化最大的 20 格

通过后提交新的 `baseline.json` / `thresholds.json`，迁移设计文档待办 (b) 关闭；`toScoringInputs` 镜像（`scoring_inputs_from_summary`）随子项目 2 删除。

## 采集器 `baseline_collect`

- **落盘格式不变**：`raw/games.jsonl`、`raw/details/<gameId>.json.gz`、`raw/state.json` 与 `collect.mjs` 一致；现有 raw、`train_wp`、`label_freq` 直接可用，Node 版中途停下的采集 Rust 版可续采
- **凭据**：复用 app 的 lockfile / 进程参数解析；读不到时退回从 Ux 日志取 token（同 `lib.mjs#findCreds`）。SGP 用 entitlements token，每 10 分钟刷新，401 时刷新重试。**token 任何时候都不打印、不落盘**
- **礼貌约束**（跑在用户自己的账号上）：全局 2 req/s 严格串行；429 / 5xx / 超时 / 网络错误指数退避 30s → 60s → … → 10min；连续失败 5 次保存状态并退出
- **参数**：`--target-queues`、`--max-target-games`、`--max-details`；给了 `--target-queues` 时 BFS 只从目标队列的局扩散，且总量上限默认不封顶（修掉 `--max-games` 默认 2000 就停的坑）
- 保留队列 420 / 440 / 450 / 2400，时长 < 300 秒丢弃

## 报告

- `baseline_check`：判定同 `sanity.eval.ts`（含 `BASELINE_MIN_VERSION` 版本过滤、分项与胜负负相关只告警），写 `raw/sanity.md`；排位格子不达标退出码 1
- `baseline_dist`：标签分布，合并 `label_freq` 的频率核对与转移白名单检查
- `baseline_diagnose`：回归局 A/B 与 eval 夹具两局，输出每人位置、胜负、KDA、总分 / 分档、分项、标签、减责证据、死亡归责计数；走 Rust `analyze`。报告写 `.superpowers/sdd/calibration-report.md`（不入库）

## 出错处理

| 情况 | 处理 |
|---|---|
| `games.jsonl` 坏行、DETAILS 坏 gz / 写了一半 | 按 TS 口径跳过，计数并打印 |
| 基准格子数为 0，或阈值缺 `*|*|tl` / `*|*|notl` | build 非零退出，不写文件 |
| 任一检查未通过 | 不写 `src/data/baseline/`，防止半成品覆盖入库数据 |
| 采集连续失败 5 次 | 保存状态后退出，可续采 |

## 测试

- 单元测试：矩累加（null / 非有限值不计入、总体标准差、`n < MIN_CELL_SAMPLES` 不收录）、十分位（与 TS `deciles` 边界取法一致）、格子键与阈值键生成、Pearson 相关
- 采集器：BFS 去重与停止条件、退避序列、`state.json` 读写往返；网络层 mock。真机试采 50 局作冒烟（不进 CI）
- R₀ 对拍：一次性在开发机上跑（raw 不入库），结果记入执行记录
- 性能：5.48 万局 + 6000 份 DETAILS 上记录耗时与峰值内存，与 TS 版（需 8 GB 堆）对比，只记录不设门槛

## 收尾

- `package.json` 的 `baseline:*` 改为调用 cargo；TS `scripts/baseline/` 留到子项目 2 删除
- 更新记忆「评分基准与评测管线」的重采 / 重建命令
