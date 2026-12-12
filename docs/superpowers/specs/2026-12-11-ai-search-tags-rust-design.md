# 对局搜索 / 标签建议 / 设置页模型显示迁 Rust（子项目 3c-2）设计

日期：2026-12-11

## 背景

用户 2026-11-30 决定计算、离线管线与全部 AI 都迁 Rust、TS 只做展示，每期迁完即切换对应前端。已完成或在审：3a（#222）、3b-1（#224）、3b-2（#225）、3c-1（#227，局内 / 选人分析）。用户 2026-12-11 决定标签申诉并入子项目 2；3c-2 为剩余的对局搜索、标签建议与设置页模型显示，并沿用「激进风格」：迁移时顺手修 bug、删干净。

现状（2026-12-11 摸底）：

- **对局搜索**（`src/services/ai/matchSearch/`）：`prompt.ts`（106 行，纯）拼提示词 → `requestAIContent` 一次性 JSON 模式（场景 `matchSearch`，回退默认模型）→ `extractJson` → `validateParsedQuery`（`schema.ts` 109 行）→ 两条确定性修正（剔除未来日期；用户原文无位置词时清空位置条件）。结果缓存 sessionStorage，键 `matchSearch:<YYYY-MM-DD>:<原文>`，由 `requestAIContent` 写入，**解析失败的答案也会被缓存**。本地过滤 `filter.ts` / `chips.ts`（依赖 `positionInfer` / `positionAssign`）属展示。入口 `useAiMatchSearch.ts`，重试调 `clearParseCache`
- **标签建议**（`src/services/ai/tagSuggest/`，约 1350 行）：拉近期 20 局（`get_my_summoner`、`get_match_history_by_puuid`、`get_game_modes`）→ 特征提取（`featureExtract.ts`）→ `runTwoStage`（`shared/twoStage.ts` 158 行）：阶段 1 JSON 非流式（解析失败删 sessionStorage 键后重试一次）、阶段 2 流式 JSON（不重试）→ `validator.ts` 校验 → `conditionBuilder.ts` 拼条件。词库抽样（`vocab/sampler.ts`，mulberry32，可选 seed）、反重复用过名字 LRU（`vocab/deduplicator.ts`，sessionStorage）、结果缓存（sessionStorage `ai_tag_suggest_<puuid>`）。场景 `tagSuggest`，回退 `qwen-plus`。入口 `AISuggestModal.vue`
- **设置页模型显示**：`AiSceneModels.vue` 经 `explainModel` → TS `pickModel`，与 Rust `ai_model::pick_model` 两份重复逻辑；`loadModelSettings` / `saveModelOverride` 是 `put_config` 薄封装
- 均**无法取消**（`stream.ts` 不传请求 ID）
- 测试：对局搜索约 61 个（parse 11、schema 11、prompt 3、filter 15、chips 8、fetch 7、composable 6）；标签建议约 116 个 + `twoStage` 9 + `AISuggestModal.spec`；`modelConfig` 30

## 用户决定（2026-12-11）

1. 范围：对局搜索、标签建议、设置页模型显示；标签申诉归子项目 2
2. 激进风格：对局搜索**只缓存校验通过的结果**；缓存键用**标准化文本**（去首尾空白、全角转半角）

## 范围

做：

- Rust 模块 `src-tauri/src/ai_search/`（对局搜索）、`src-tauri/src/ai_tags/`（标签建议）与命令 `parse_match_query`、`suggest_tags`、`explain_ai_models`、`resolve_ai_model`
- 提示词与输出处理 TS↔Rust 逐字对拍
- 切换前端入口；删除对应 TS（对局搜索的 `prompt` / `parse` / `schema`、标签建议整目录、`shared/twoStage.ts`、`modelConfig` 中的 `pickModel` / `explainModel` 实现）

不做：

- 标签申诉（子项目 2）；`stream.ts` 与 TS `resolveModel` 入口因申诉仍用而保留（`resolveModel` 内部改调 Rust）
- 对局搜索本地过滤 `filter.ts` / `chips.ts`（展示，保留）；设置读写 `loadModelSettings` / `saveModelOverride`（UI 操作，保留）
- 提示词内容改动（纯迁移，除上述用户决定）

## 结构

| 模块 / 命令 | 内容（对应 TS） |
|---|---|
| `ai_search/` + `parse_match_query(text) -> Result<ParsedQuery, String>` | 提示词（`prompt.ts`）、JSON 提取（`extractJson`）、校验（`schema.ts`）、两条确定性修正、缓存（进程内存，键 `<本地日期>:<标准化文本>`，只存校验通过的结果）；英雄名 / 游戏模式直接调 Rust 函数；`clear_match_query_cache(text)` 供重试 |
| `ai_tags/` + `suggest_tags({ requestId, force? }, onEvent)` | 拉战绩与模式、特征提取（`featureExtract.ts`）、阶段 1 / 阶段 2 提示词（`prompts/`）、词库与抽样（`vocab/`，复用 3b-2 已有 mulberry32）、反重复 LRU 与结果缓存（进程内存，生命周期同原 sessionStorage）、校验（`validator.ts`）、拼条件（`conditionBuilder.ts`）、两阶段编排（`twoStage.ts`） |
| `explain_ai_models` / `resolve_ai_model(scene, fallback, sceneOnly)` | 设置页场景模型解释与模型解析，基于 `ai_model`；TS `pickModel` 删除，`resolveModel` 改为调它的薄封装 |

复用：3b-1 的 `stream_chat` / 取消登记 / `cancel_ai_stream`、`ai_model`。

## 事件与取消

- 对局搜索：一次性返回，不流式、不取消（同现状）
- 标签建议：Channel 事件 `stage1Done`、`stage2 { text }`（流式片段）、终止事件 `done { suggestions }` / `error { message }`，每请求恰好一个终止事件；关弹窗经 `cancel_ai_stream` 真中断（现 TS 不能）；取消不推终止事件、不写缓存

## 出错处理

| 情况 | 处理 |
|---|---|
| 对局搜索：模型输出非 JSON / 校验失败 | 返回错误，不写缓存 |
| 对局搜索：用户点重试 | 清该条缓存后重新请求 |
| 标签建议：阶段 1 JSON 解析失败 | 重试一次（同现状），仍失败报错 |
| 标签建议：阶段 2 失败或校验失败 | 报错，不写结果缓存与反重复记录 |
| 两功能拉战绩 / 模式失败 | 报错，文案沿用现状 |
| 取消 | 不推终止事件，不写缓存 |

## 验收

1. **对拍**：TS 用合成数据生成黄金，Rust 逐字一致——对局搜索：提示词 + 「合成模型输出 → 校验修正后的查询条件」；标签建议：阶段 1 / 阶段 2 提示词（固定 seed）+ 「合成两阶段输出 → 最终标签条件」。比对器拒绝空壳 / 残缺黄金（缺字段、用例数不足、输入集合不符）。入库只放合成数据
2. **单元测试**：TS 原有约 180 个测试全部移植或改写；编排用假后端测取消、重试、坏结果不入缓存、反重复 LRU
3. **真机**：dev 版在大厅各跑一次对局搜索与标签建议（无需进游戏）
4. **门禁**：`npm run check`、`npm run test`、`cargo test`、`cargo test --examples`

## 隐私

入库黄金只用合成数据；日志不打印提示词、模型输出、玩家名、搜索原文。

## 收尾

- 删除上述 TS；对拍生成器随 TS 删除，黄金冻结为回归基线
- 落地备注写明：`stream.ts` / `resolveModel` 留给子项目 2 的标签申诉

## 落地备注（3c-2，2026-12）

**落地内容**

- **Rust 模块：**
  - `ai_search/{date,prompt,schema,io,parity}`
  - `ai_tags/{jsjson,features,vocab,vocab_words,validator,condition,prompt,io,parity}`
  - `ai_model` 新增 `AI_SCENES` / `explain_scene_models`
  - mulberry32 移到 `match_analysis::js`
- **命令：**
  - `parse_match_query` / `clear_match_query_cache`
  - `suggest_tags`（请求 `{ request: { requestId, force } }`，取消复用 `cancel_ai_stream`）
  - `mark_tag_suggestion_adopted`：结果缓存搬到 Rust 后，为「已采用」灰态新增
  - `explain_ai_models` / `resolve_ai_model`

**对局搜索**

- **「今天」：** 用**本地日期**（`chrono::Local`），与规格一致，修掉了 TS 用 UTC 导致国服 0–8 点「今天」算成前一天的问题。提示词、时间窗钳制与缓存键共用这一个「今天」。本地过滤 `filter.ts` / `fetch.ts` 的日期边界同步改为本地时间。
- **缓存：**
  - 缓存键 `<today>:<标准化文本>`。
  - 标准化 = U+3000 与 U+FF01–U+FF5E 转半角后 JS trim（非 NFKC），标准化文本同时进提示词与位置词判断。
  - 只存校验通过的结果，上限 200 条；英雄清单未加载时的降级结果不缓存。
- **顺手修：**
  - 日期校验改用真实日历（`2026-02-30` 等不存在的日期判为 null）。
  - 提示词示例「上个月」按上月 1 日取月份（月末日不再写错月份）。
  - TS 侧在生成黄金前同口径修过。

**标签建议**

- **事件：** `stage1Done` / `stage2 { text }` / 终止事件三选一：`done { suggestions, cached }` | `insufficient { gameCount }` | `error { message, parseError }`。
- **取消：** 关弹窗 / 卸载即取消（500 ms 补发、1.5 s 防卡）。取消不推终止事件，不写结果缓存与反重复。取消与通道断开的 9 道防线经逐条变异验证。
- **其他行为：**
  - puuid 每次现取（TS 缓存后从不失效）。
  - 字段类型不符的单局被跳过、不影响其余对局（TS 弱类型会勉强使用）。
- **阶段 2 提示词：** 候选对象由保序 JSON（`ai_tags::jsjson`）原样回写，重复键、下标形键、数字写法与 `JSON.stringify` 一致。

**对拍与删除**

- **对拍：**
  - 对局搜索 18 份、标签建议 8 份，另有词库黄金（6 组抽样）。
  - 合成输入由 Rust 构造，TS 生成器走生产入口出黄金，逐字节 / 严格 JSON 一致。
  - 比较器拒收空壳、截断、篡改，以及文件名与 `name` 不一致的黄金。
  - TS 删除后生成器一并删除，`tests/fixtures/ai-search/`、`ai-tags/` 冻结为回归基线。以后改提示词须同时改黄金。
- **删除：**
  - `matchSearch/{parse,prompt,schema}.ts`
  - `tagSuggest/` 整目录
  - `shared/twoStage.ts`（含 spec）
  - `stream.ts` 的 `requestAIContent`
  - `modelConfig.ts` 的 `pickModel` / `explainModel` / `AI_SCENES` / `DEFAULT_CLAUDE_MODEL` / `ModelSettings.remote`
- **保留：** `fetch.ts` / `filter.ts` / `chips.ts` 作为展示层保留，`emptyQuery` 移到 `matchSearch/types.ts`。
- **设置页：** 「按功能指定模型」的占位文案改由 `explain_ai_models` 计算。保存覆盖或切换服务商后重取，以最后一次请求为准。

**遗留**

- `stream.ts`（`requestAIContentStream`）与 TS `resolveModel`（改为 `resolve_ai_model` 薄封装）留给子项目 2 的标签申诉（`review/rebuttal.ts`）；3c-1 范围的 `services/ai/index.ts` 合入前也仍用它们。
- **已知既有缺陷（未修）：** 标签建议特征里 `lane` 恒空、`wardScore` 恒 0、各「占比」按只有本人计算。原因是 Rust 战绩结构不含 `teamPosition` / `timeline` / `visionScore`，LCU 列表只带本人；修要扩战绩结构，超出本期。
- **与 `JSON.parse` 的已知差异：** serde_json 拒收孤立代理项、溢出成 Infinity 的数字与嵌套 > 128 层，按解析失败处理，合成黄金不覆盖。
- **真机验收推迟：** 执行时客户端正在对局中，不满足大厅门控。
- 已知小限制：标签建议阶段 1 不推事件，若 webview 重载 / 窗口未经卸载直接关闭（取消没发出），请求要到 `stage1Done` 推送失败时才发现通道已断（最多跑完两次阶段 1）；正常关弹窗 / 卸载都会即时取消。设置页「按功能指定模型」的行来自 `explain_ai_models`，首个响应到达前为空（Rust 侧不会失败，实际为毫秒级）
