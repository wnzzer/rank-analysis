/**
 * AI 场景 → 模型名解析（远程可配）。
 *
 * 配置由 Rust `get_ai_config` 下发（仓库 `data/ai-config.json` 经 jsDelivr/GitCode 分发，
 * 内存 → 磁盘 → 网络三级缓存，永不失败）。换模型改 JSON 即可，不需要发版。
 * 场景未单独配置时用 `default`；IPC 本身失败（理论上不会）时回落调用方给的内置默认值。
 *
 * 选了 Claude 时的 `claudeModels` 取值与区域回落都在 Rust `ai_model::resolve_scene_model` 里
 * （返回的模型名以 `claude-` 开头，stream.ts 据此路由到 Claude 中转）；本文件不再做模型挑选。
 *
 * ## 用户自己指定的模型
 *
 * 设置页「AI 模型」里每个值都能改，改过的存在配置键 `aiModels` 里（只存改过的）。取值顺序只在 Rust
 * `ai_model`（3c-2 起：`resolveModel` 调命令 `resolve_ai_model`，设置页显示调 `explain_ai_models`）。
 */

import { invoke } from '@tauri-apps/api/core'
import { getConfigByIpc, putConfigByIpc } from '../ipc'
import { CONFIG_KEYS } from '../configKeys'

/**
 * 代码内置的默认模型：远程配置拉不到时的最后兜底，与 Rust `ai_config::DEFAULT_MODEL` 保持一致。
 * 放在这里而不是 stream.ts，是因为 stream.ts 要引用本文件（反过来会成环）。
 */
export const BUILTIN_DEFAULT_MODEL = 'deepseek-v4.1-flash-1017'

/** AI 服务提供方 */
export type AiProvider = 'dashscope' | 'claude' | 'custom'

/** 能由用户改模型的服务（Claude 走自建中转，模型由中转与远程配置决定，不在此列） */
export type ConfigurableProvider = 'dashscope' | 'custom'

/** Rust `check_claude_region` 的返回 */
export interface ClaudeRegion {
  /** ISO 国家码；检测失败为 null */
  country: string | null
  allowed: boolean
  /** 检测失败原因（中转不可达等） */
  error: string | null
}

/** 模型名是否属于 Claude（stream.ts 按此选 provider） */
export const isClaudeModel = (model: string) => model.startsWith('claude-')

/** AI 场景名（与 data/ai-config.json 的 models 键一一对应） */
export type AiScene =
  | 'matchAttribution'
  | 'matchCritique'
  | 'inGame'
  | 'champSelect'
  | 'matchSearch'
  | 'tagSuggest'
  | 'labelRebuttal'

/** 一种服务下用户改过的模型：`default` 是默认模型，其余键是按功能单独指定的 */
export type ModelOverrides = Partial<Record<AiScene | 'default', string>>

/** 配置键 `aiModels` 的形状：两种服务各存各的，切换服务不会清掉另一边的填写 */
export interface AiModels {
  dashscope?: ModelOverrides
  custom?: ModelOverrides
}

/**
 * 模型的来源：
 * - `scene`: 用户给这个功能单独指定的
 * - `default`: 跟随用户填的默认模型
 * - `recommended`: 内置推荐（远程配置 / 代码内置值），仅内置服务有
 */
export type ModelSource = 'scene' | 'default' | 'recommended'

interface AiConfig {
  schemaVersion: number
  models: Record<string, string>
}

/**
 * 每次都走 IPC，不在前端缓存：Rust 侧已有内存 + 磁盘 TTL 缓存（IPC 仅毫秒级），
 * 前端再缓存会让长时间挂着的客户端收不到远端切换。
 * 包一层 then：invoke 同步抛错（非 Tauri 环境 / mock）也走 catch 兜底，绝不阻断 AI 请求。
 */
function loadConfig(): Promise<AiConfig | null> {
  return Promise.resolve()
    .then(() => invoke<AiConfig>('get_ai_config'))
    .catch(err => {
      console.warn('get_ai_config failed, using built-in models:', err)
      return null
    })
}

/**
 * 检测当前网络能否用 Claude（判定在 Oracle 中转按出口 IP 做，Rust 侧缓存 10 分钟）
 * @param force - true 时跳过缓存重测（切了网络 / VPN 后）
 * @returns 区域判定；IPC 失败按不可用处理
 */
export function checkClaudeRegion(force = false): Promise<ClaudeRegion> {
  return Promise.resolve()
    .then(() => invoke<ClaudeRegion>('check_claude_region', { force }))
    .catch(err => ({ country: null, allowed: false, error: String(err) }))
}

/** 用户选的 provider；读不到 / 非法值按 DashScope（同 loadConfig 包一层 then，同步抛错也兜住） */
export function loadProvider(): Promise<AiProvider> {
  return Promise.resolve()
    .then(() => getConfigByIpc<string>(CONFIG_KEYS.aiProvider))
    .then(
      v => (v === 'claude' || v === 'custom' ? v : 'dashscope'),
      () => 'dashscope' as const
    )
}

const pick = (v: unknown) => (typeof v === 'string' && v.trim() ? v.trim() : undefined)

/** 把存储里读出来的东西规整成 `ModelOverrides`：只留非空字符串 */
function cleanOverrides(raw: unknown): ModelOverrides {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return {}
  const out: ModelOverrides = {}
  for (const [k, v] of Object.entries(raw)) {
    const model = pick(v)
    if (model) out[k as keyof ModelOverrides] = model
  }
  return out
}

/**
 * 读用户改过的模型。读不到 / 形状不对一律当作没改过，绝不阻断 AI 请求。
 * @returns 两种服务各自的覆盖（都已规整，缺的给空对象）
 */
export function loadAiModels(): Promise<Required<AiModels>> {
  return Promise.resolve()
    .then(() => getConfigByIpc<AiModels>(CONFIG_KEYS.aiModels))
    .catch(() => undefined)
    .then(raw => {
      const obj = raw && typeof raw === 'object' ? raw : {}
      return { dashscope: cleanOverrides(obj.dashscope), custom: cleanOverrides(obj.custom) }
    })
}

/**
 * 保存 / 清除一个模型覆盖
 * @param provider - 哪种服务
 * @param key - `default`（默认模型）或某个功能
 * @param model - 模型名；空串 / 空白表示清除（恢复跟随）
 * @returns 保存后的全部覆盖
 */
export async function saveModelOverride(
  provider: ConfigurableProvider,
  key: AiScene | 'default',
  model: string
): Promise<Required<AiModels>> {
  const models = await loadAiModels()
  const next = { ...models[provider] }
  const value = pick(model)
  if (value) next[key] = value
  else delete next[key]
  const all = { ...models, [provider]: next }
  await putConfigByIpc(CONFIG_KEYS.aiModels, all)
  return all
}

/** 设置页一次性要用的东西：用户改过的值 + 内置服务的推荐默认模型 */
export interface ModelSettings {
  /** 用户改过的模型 */
  models: Required<AiModels>
  /** 内置服务的推荐默认模型（远程 default > 代码内置） */
  recommendedDefault: string
}

/** 读设置页所需的数据 */
export async function loadModelSettings(): Promise<ModelSettings> {
  const [config, models] = await Promise.all([loadConfig(), loadAiModels()])
  return { models, recommendedDefault: pick(config?.models?.default) ?? BUILTIN_DEFAULT_MODEL }
}

/** Rust `ai_model::SceneExplain`：某功能**没单独指定时**实际会用的模型与来源 */
export interface SceneModelExplain {
  key: AiScene
  label: string
  /** 空串 = 自定义接入点还没填默认模型 */
  model: string
  source: ModelSource
}

/**
 * 设置页「按功能指定模型」每行的跟随值（与实际发请求同一套取值，见 Rust `explain_scene_models`）。
 * Rust 读的是**已保存**的配置：设置页每次保存覆盖 / 切换服务后要重新调用。
 * @param provider - 哪种服务
 * @returns IPC 失败时为空表（设置页不显示该区）
 */
export function explainSceneModels(provider: ConfigurableProvider): Promise<SceneModelExplain[]> {
  return Promise.resolve()
    .then(() => invoke<SceneModelExplain[]>('explain_ai_models', { provider }))
    .catch(() => [])
}

/**
 * 预热到 Claude 中转的连接（仅用户选了 Claude 时）：打开含 AI 入口的页面就先把连接建好，
 * 留在 Rust 共享连接池里，用户点「AI 分析」时省掉到美东的握手。
 * fire-and-forget，任何失败都静默——只是优化。
 */
export function prewarmAi(): void {
  loadProvider()
    .then(p => (p === 'claude' ? invoke('prewarm_claude_relay') : undefined))
    .catch(() => {})
}

/**
 * 解析某场景应使用的模型名（Rust 命令 `resolve_ai_model` 的薄封装；取值顺序见 Rust `ai_model`）
 * @param scene - AI 场景
 * @param fallback - 代码内置值；IPC 失败时直接用它
 * @param opts.sceneOnly - true 时跳过远程的 default：场景配置 > fallback（给「专门挑过模型」的场景用）
 * @returns 选自定义接入点但没填默认模型时为空串（stream.ts 会报「请先填写」）
 * @example
 * ```ts
 * const model = await resolveModel('labelRebuttal', REBUTTAL_MODEL, { sceneOnly: true })
 * ```
 */
export async function resolveModel(
  scene: AiScene,
  fallback: string,
  opts: { sceneOnly?: boolean } = {}
): Promise<string> {
  try {
    const model = await invoke<unknown>('resolve_ai_model', {
      scene,
      fallback,
      sceneOnly: opts.sceneOnly ?? false
    })
    return typeof model === 'string' ? model : fallback
  } catch {
    // 非 Tauri 环境 / IPC 失败：绝不阻断 AI 请求
    return fallback
  }
}
