/**
 * config 持久化键名（前端共享常量）
 *
 * 收口散落在多个组件里的裸字符串 key，避免改名时漏改一处。
 * 与 `getConfigByIpc` / `putConfigByIpc`（{@link ./ipc}）配套使用。
 *
 * @module services/configKeys
 */

/**
 * 错误上报（Sentry）相关配置键。
 *
 * `errorReportingEnabled` 与后端 `observability::REPORTING_KEY` 对应——改这里也要同步 Rust。
 */
export const CONFIG_KEYS = {
  /** 是否开启 Sentry 错误上报 / 日志转发（opt-in，release 默认关、debug 默认开） */
  errorReportingEnabled: 'errorReportingEnabled',
  /** 是否已就错误上报询问过用户（首次同意弹窗用，问过即不再弹） */
  errorReportingConsentShown: 'errorReportingConsentShown',
  /** 用户自定义 DashScope API Key（留空用内置打包 key） */
  dashscopeApiKey: 'dashscopeApiKey',
  /**
   * AI 服务提供方：'dashscope'（内置的阿里云，默认）| 'claude'（经 Oracle 中转，限 Anthropic 服务地区）
   * | 'custom'（用户自填的 OpenAI 兼容接入点）
   */
  aiProvider: 'aiProvider',
  /** 自定义接入点地址（到 `/v1` 为止，不含 `/chat/completions`） */
  aiCustomBaseUrl: 'aiCustomBaseUrl',
  /** 自定义接入点密钥（不上云，见 Rust `config::CLOUD_ONLY_BLACKLIST`） */
  aiCustomApiKey: 'aiCustomApiKey',
  /**
   * 用户改过的模型：`{ dashscope?: {...}, custom?: {...} }`，每边是 `{ default?, [场景]? }`。
   * 只存改过的值，没改的跟随远程推荐（见 services/ai/modelConfig.ts）
   */
  aiModels: 'aiModels',
  /** 用户自带 Anthropic API Key（留空用中转内置的官方 key；不上云） */
  anthropicApiKey: 'anthropicApiKey',
  /** 玩家备注是否随 AI 分析请求发送到云端模型（默认开） */
  aiUsePlayerNotes: 'aiUsePlayerNotes',
  /** 赛后复盘是否拉取 SGP 对局时间线（默认开；拉取失败自动降级） */
  aiUseTimeline: 'aiUseTimeline',
  /** 云同步开关（默认关，开启需经风险告知弹窗） */
  cloudSyncEnabled: 'cloudSyncEnabled',
  /** 本设备是否已完成过首次配置同步(首次确认弹窗只出现一次;设备级,不入备份) */
  configSyncedOnce: 'configSyncedOnce',
  /** 本设备上次推送/应用配置的时刻 ms(LWW 比较基准;设备级,不入备份) */
  configLastSyncAt: 'configLastSyncAt',
  /**
   * 本设备最近一次未推送配置变更的时刻 ms,推送成功清零(设备级,不入备份)。
   * 持久化是为了防「改完 30s 防抖内就退出」:下次启动恢复 dirty,补推而非被
   * 启动拉取静默覆盖。
   */
  configDirtyAt: 'configDirtyAt',
  /**
   * 游戏安装根目录（免 WeGame 一键启动用）。
   *
   * 由后端在客户端「已连接」时从运行进程反推并自动记忆（见 Rust `command::launcher`），
   * 前端一般无需读写；列在此处以收口该共享键名。
   */
  gameInstallPath: 'gameInstallPath',
  /** 一次性求 Star 提示的使用天数与已提示标记（设备级,不入备份;见 composables/useStarPrompt） */
  starPrompt: 'starPrompt',
  /** 页面缩放比例（Ctrl+滚轮调节，0.7~1.5；见 composables/useZoom） */
  zoomFactor: 'settings.ui.zoomFactor',
  /** 对局详情窗在「铺满」基础上的用户倍率（0.7~1.5；见 composables/useDetailZoom） */
  detailZoomFactor: 'settings.ui.detailZoomFactor',
  /**
   * 选人期锁定英雄后自动把推荐符文写入最后一张可编辑常规页（opt-in，默认关）。
   * 与 Rust `automation.rs` 的 `apply_runes` 任务开关对应——改这里也要同步 Rust。
   */
  applyRunesSwitch: 'settings.auto.applyRunesSwitch',
  /**
   * 我的符文方案（`RunePreset[]`，按英雄 + 分路唯一），自动应用时优先写它。
   * 与 Rust `command::rune_preset::parse_presets` 读的是同一个键。
   */
  runePresets: 'settings.auto.runePresets',
  /**
   * 没记住方案的英雄用什么兜底：`opgg` | `none`，未配置（空串）按 opgg。
   * 刻意不用 `*Switch` 布尔：Rust 侧 `*Switch` 键缺省读成 false，而本项默认要用 OP.GG。
   */
  runeFallback: 'settings.auto.runeFallback'
} as const
