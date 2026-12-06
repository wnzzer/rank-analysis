//! ai_eval_capture 的采集流程（可测部分）：网络经 [`CaptureNet`]，测试用假实现，不碰真网络。
//! 落盘格式同 TS `capture.mjs`，另直接写裁剪时间线（生产 `slim_from_raw` + SUMMARY 真实分路，计划决定 12）。

use std::collections::BTreeMap;

use futures::future::BoxFuture;
use serde_json::{json, Value};

use rank_analysis_lib::ai_review::eval::corpus::{ChampionOption, Corpus, GameFile, IndexEntry};
use rank_analysis_lib::ai_review::REMAKE_MAX_SECONDS;
use rank_analysis_lib::lcu::api::timeline::{
    apply_positions, build_item_meta, slim_from_raw, RawDetails, RawItem, RawSummary,
};

/// 网络访问
pub trait CaptureNet: Send {
    /// GET 本机 LCU（路径不带前导 `/`）
    fn lcu<'a>(&'a mut self, path: &'a str) -> BoxFuture<'a, Result<Value, String>>;
    /// 按大区准备 SGP 主机与 entitlements token
    fn connect_sgp<'a>(&'a mut self, platform: &'a str) -> BoxFuture<'a, Result<(), String>>;
    /// GET SGP（路径不带前导 `/`）；须先 `connect_sgp`
    fn sgp<'a>(&'a mut self, path: &'a str) -> BoxFuture<'a, Result<Value, String>>;
}

/// 自动挑局配额（同 TS `QUOTA`）
pub const QUOTA: [(&str, i64); 5] = [
    ("rankedWin", 8),
    ("rankedLoss", 7),
    ("aram", 5),
    ("kiwi", 5),
    ("other", 5),
];
/// 只在这些 gameflow 阶段采集（3b-1 Task 12 安全规则）
pub const LOBBY_PHASES: [&str; 2] = ["None", "Lobby"];

#[derive(Debug, Clone, Default)]
pub struct CaptureOptions {
    /// `--ids`
    pub ids: Vec<i64>,
    /// `--auto`：按配额从最近 200 局里挑（追加在 `ids` 之后）
    pub auto: bool,
    /// `--max`：最多采几局
    pub max: Option<usize>,
}

/// 采集计数；`ids` 只给测试与计数用，调用方不得打印
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CaptureReport {
    pub ids: Vec<i64>,
    pub captured: usize,
    pub no_timeline: usize,
    pub no_positions: usize,
    pub not_found: usize,
    pub failed: usize,
    pub quota_left: BTreeMap<String, i64>,
    /// 物品表解析失败（装备相关的时间线字段会缺）
    pub item_table_failed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CaptureError {
    /// 客户端不在大厅（附当前阶段）
    Phase(String),
    Other(String),
}

fn bucket_of(queue_id: i64, win: bool) -> &'static str {
    match queue_id {
        420 if win => "rankedWin",
        420 => "rankedLoss",
        450 => "aram",
        2400 => "kiwi",
        _ => "other",
    }
}

/// 旧索引与新条目合并
fn merge_index(corpus: &Corpus, old: Vec<IndexEntry>, fresh: Vec<IndexEntry>) -> Vec<IndexEntry> {
    let mut out: Vec<IndexEntry> = old
        .into_iter()
        .filter(|e| !fresh.iter().any(|f| f.game_id == e.game_id) && corpus.game(e.game_id).is_ok())
        .collect();
    out.extend(fresh);
    out
}

/// 采集（同 TS `capture.mjs#main`，外加 phase 检查、slim、`--max`；单局失败计数跳过）
pub async fn capture(
    net: &mut dyn CaptureNet,
    opts: &CaptureOptions,
    corpus: &Corpus,
    progress: &mut (dyn FnMut(String) + Send),
) -> Result<CaptureReport, CaptureError> {
    let other = CaptureError::Other;
    let phase = net
        .lcu("lol-gameflow/v1/gameflow-phase")
        .await
        .map_err(other)?;
    let phase = phase.as_str().unwrap_or_default().to_string();
    if !LOBBY_PHASES.contains(&phase.as_str()) {
        return Err(CaptureError::Phase(phase));
    }
    // 旧索引先校验（不存在视为空；存在但读不了就在写任何文件之前报错，不静默覆盖）
    let old_index = if corpus.dir().join("index.json").exists() {
        corpus.index().map_err(CaptureError::Other)?
    } else {
        Vec::new()
    };
    let me = net
        .lcu("lol-summoner/v1/current-summoner")
        .await
        .map_err(other)?;
    let puuid = me["puuid"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| other("current-summoner 没有 puuid".to_string()))?
        .to_string();
    // 冷 puuid 的首个请求区间会钉死 LCU 缓存大小，必须是 0-49（记忆「LCU 战绩端点冷缓存特性」）
    let mh = net
        .lcu(&format!(
            "lol-match-history/v1/products/lol/{puuid}/matches?begIndex=0&endIndex=49"
        ))
        .await
        .map_err(other)?;
    let platform = mh["platformId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| mh["games"]["games"][0]["platformId"].as_str())
        .unwrap_or_default()
        .to_string();
    net.connect_sgp(&platform).await.map_err(other)?;

    let mut report = CaptureReport::default();
    let mut ids = opts.ids.clone();
    let mut auto_bucket: BTreeMap<i64, &'static str> = BTreeMap::new();
    if opts.auto {
        let mut left: BTreeMap<String, i64> =
            QUOTA.iter().map(|(k, n)| (k.to_string(), *n)).collect();
        for start in [0, 100] {
            let page = net
                .sgp(&format!(
                    "match-history-query/v1/products/lol/player/{puuid}/SUMMARY?startIndex={start}&count=100"
                ))
                .await
                .map_err(other)?;
            for g in page["games"].as_array().into_iter().flatten() {
                let j = &g["json"];
                if j["gameDuration"].as_i64().unwrap_or(0) < REMAKE_MAX_SECONDS {
                    continue;
                }
                let win = j["participants"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|p| p["puuid"].as_str() == Some(puuid.as_str()))
                    .is_some_and(|p| p["win"].as_bool().unwrap_or(false));
                let b = bucket_of(j["queueId"].as_i64().unwrap_or(0), win);
                if let Some(n) = left.get_mut(b).filter(|n| **n > 0) {
                    *n -= 1;
                    if let Some(id) = j["gameId"].as_i64() {
                        ids.push(id);
                        auto_bucket.entry(id).or_insert(b);
                    }
                }
            }
        }
    }
    // 去重（保持原顺序），再按 --max 截断
    let mut seen = std::collections::HashSet::new();
    ids.retain(|id| seen.insert(*id));
    if let Some(m) = opts.max {
        ids.truncate(m);
    }
    // 配额剩余按截断后实际保留的自动挑局重算
    if opts.auto {
        let mut left: BTreeMap<String, i64> =
            QUOTA.iter().map(|(k, n)| (k.to_string(), *n)).collect();
        for id in &ids {
            if let Some(n) = auto_bucket.get(id).and_then(|b| left.get_mut(*b)) {
                *n -= 1;
            }
        }
        report.quota_left = left;
    }
    if ids.is_empty() {
        return Err(other("没有要采集的对局：传 --auto 或 --ids".to_string()));
    }
    report.ids = ids.clone();

    let items = net
        .lcu("lol-game-data/assets/v1/items.json")
        .await
        .map_err(other)?;
    corpus.write_json("items.json", &items).map_err(other)?;
    let item_meta = match serde_json::from_value::<Vec<RawItem>>(items) {
        Ok(v) => build_item_meta(&v),
        Err(_) => {
            report.item_table_failed = true;
            eprintln!("警告：物品表解析失败，时间线里的装备信息会缺失");
            build_item_meta(&[])
        }
    };
    let champs = net
        .lcu("lol-game-data/assets/v1/champion-summary.json")
        .await
        .map_err(other)?;
    let champions: Vec<ChampionOption> = champs
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let id = c["id"].as_i64()?;
            (id > 0).then(|| ChampionOption {
                value: id,
                label: c["name"].as_str().unwrap_or_default().to_string(),
            })
        })
        .collect();
    corpus.write_champions(&champions).map_err(other)?;

    let mut index = Vec::new();
    for (k, &id) in ids.iter().enumerate() {
        let no = k + 1;
        let detail = match net.lcu(&format!("lol-match-history/v1/games/{id}")).await {
            Ok(d) => d,
            Err(e) => {
                report.failed += 1;
                progress(format!("✗ #{no} 对局详情拉取失败：{e}"));
                continue;
            }
        };
        let identities = detail["participantIdentities"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let Some(idx) = identities
            .iter()
            .position(|x| x["player"]["puuid"].as_str() == Some(puuid.as_str()))
        else {
            report.not_found += 1;
            progress(format!("- #{no} 对局里找不到本人，跳过"));
            continue;
        };
        let mut game = detail.clone();
        game["participants"] = json!([detail["participants"][idx].clone()]);
        game["participantIdentities"] = json!([identities[idx].clone()]);
        game["gameDetail"] = detail.clone();
        let details = net
            .sgp(&format!(
                "match-history-query/v1/products/lol/{platform}_{id}/DETAILS"
            ))
            .await
            .ok();
        let summary = net
            .sgp(&format!(
                "match-history-query/v1/products/lol/{platform}_{id}/SUMMARY"
            ))
            .await
            .ok()
            .and_then(|s| serde_json::from_value::<RawSummary>(s).ok());
        let slim = match details
            .as_ref()
            .and_then(|d| serde_json::from_value::<RawDetails>(d.clone()).ok())
        {
            Some(raw) => {
                let mut slim = slim_from_raw(raw.json, &item_meta);
                match &summary {
                    Some(s) => apply_positions(&mut slim, &s.json),
                    None => report.no_positions += 1,
                }
                Some(slim)
            }
            None => None,
        };
        // 重采时 DETAILS 失败不得降级已有数据：沿用旧文件里的 details，旧 slim 原样保留
        let details = if slim.is_none() {
            corpus.game(id).ok().and_then(|old| old.details).or(details)
        } else {
            details
        };
        corpus
            .write_game(
                id,
                &GameFile {
                    platform_id: platform.clone(),
                    game,
                    details,
                },
            )
            .map_err(other)?;
        let has_slim = match &slim {
            Some(s) => {
                corpus.write_slim(id, s).map_err(other)?;
                true
            }
            None => matches!(corpus.slim(id), Ok(Some(_))),
        };
        if !has_slim {
            report.no_timeline += 1;
        }
        index.push(IndexEntry {
            game_id: id,
            queue_id: detail["queueId"].as_i64().unwrap_or(0),
            win: detail["participants"][idx]["stats"]["win"]
                .as_bool()
                .unwrap_or(false),
            duration_sec: detail["gameDuration"].as_i64().unwrap_or(0),
        });
        report.captured += 1;
        progress(format!(
            "✓ #{no} queue={}{}",
            detail["queueId"],
            if has_slim { "" } else { "（无时间线）" }
        ));
    }
    // 合并进已有索引：保留仍有对局文件的旧项、同 id 以新采集为准，保证 index.json 与磁盘文件一致
    // （TS 版整体覆盖会让旧局文件游离在索引之外）
    let merged = merge_index(corpus, old_index, index);
    corpus.write_index(&merged).map_err(CaptureError::Other)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    use futures::FutureExt;

    // examples/ai_eval_capture/ 往上两级是 src-tauri/、三级是 rank-analysis-app/
    const DETAILS: &str = include_str!("../../tests/fixtures/sgp_details_sample.json");
    const REG_A: &str = include_str!(
        "../../../src/services/ai/shared/scoring/__tests__/fixtures/regression-a.json"
    );

    /// 假网络：按路径回放；记录调用
    struct MockNet {
        lcu: HashMap<String, Result<Value, String>>,
        sgp: HashMap<String, Result<Value, String>>,
        log: Vec<String>,
        platform: Option<String>,
    }

    impl MockNet {
        fn new(phase: &str) -> Self {
            let mut lcu = HashMap::new();
            lcu.insert(
                "lol-gameflow/v1/gameflow-phase".to_string(),
                Ok(json!(phase)),
            );
            MockNet {
                lcu,
                sgp: HashMap::new(),
                log: vec![],
                platform: None,
            }
        }

        /// 大厅态 + 本人 / 战绩 / 物品 / 英雄表
        fn lobby() -> Self {
            MockNet::new("Lobby")
                .with_lcu("lol-summoner/v1/current-summoner", Ok(json!({ "puuid": "puuid-4" })))
                .with_lcu(
                    "lol-match-history/v1/products/lol/puuid-4/matches?begIndex=0&endIndex=49",
                    Ok(json!({ "platformId": "HN1", "games": { "games": [] } })),
                )
                .with_lcu(
                    "lol-game-data/assets/v1/items.json",
                    Ok(json!([{ "id": 3031, "name": "无尽之刃", "priceTotal": 3400, "to": [], "categories": [] }])),
                )
                .with_lcu(
                    "lol-game-data/assets/v1/champion-summary.json",
                    Ok(json!([{ "id": -1, "name": "无" }, { "id": 145, "name": "卡莎" }])),
                )
        }

        fn with_lcu(mut self, path: &str, r: Result<Value, String>) -> Self {
            self.lcu.insert(path.to_string(), r);
            self
        }

        fn with_sgp(mut self, path: &str, r: Result<Value, String>) -> Self {
            self.sgp.insert(path.to_string(), r);
            self
        }
    }

    impl CaptureNet for MockNet {
        fn lcu<'a>(&'a mut self, path: &'a str) -> BoxFuture<'a, Result<Value, String>> {
            self.log.push(format!("lcu {path}"));
            let r = self
                .lcu
                .get(path)
                .cloned()
                .unwrap_or_else(|| Err("LCU HTTP 404".into()));
            async move { r }.boxed()
        }
        fn connect_sgp<'a>(&'a mut self, platform: &'a str) -> BoxFuture<'a, Result<(), String>> {
            self.platform = Some(platform.to_string());
            async { Ok(()) }.boxed()
        }
        fn sgp<'a>(&'a mut self, path: &'a str) -> BoxFuture<'a, Result<Value, String>> {
            self.log.push(format!("sgp {path}"));
            let r = self
                .sgp
                .get(path)
                .cloned()
                .unwrap_or_else(|| Err("SGP HTTP 404".into()));
            async move { r }.boxed()
        }
    }

    /// 原始 LCU 对局（10 人）：由匿名回归局 A 还原
    fn lcu_detail(game_id: i64) -> Value {
        let v: Value = serde_json::from_str(REG_A).unwrap();
        let g = &v["game"];
        let mut d = g.clone();
        d["participants"] = g["gameDetail"]["participants"].clone();
        d["participantIdentities"] = g["gameDetail"]["participantIdentities"].clone();
        d.as_object_mut().unwrap().remove("gameDetail");
        d["gameId"] = json!(game_id);
        d
    }

    /// 测试临时目录；Drop 时清理
    struct TmpDir(std::path::PathBuf);

    impl std::ops::Deref for TmpDir {
        type Target = std::path::Path;
        fn deref(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TmpDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tmp(tag: &str) -> TmpDir {
        let d = std::env::temp_dir().join(format!("aie-capture-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        TmpDir(d)
    }

    fn quiet() -> impl FnMut(String) + Send {
        |_: String| {}
    }

    #[tokio::test]
    async fn refuses_when_not_in_lobby() {
        let mut net = MockNet::new("InProgress");
        let dir = tmp("phase");
        let corpus = Corpus::new(dir.to_path_buf());
        let r = capture(
            &mut net,
            &CaptureOptions {
                ids: vec![7],
                ..Default::default()
            },
            &corpus,
            &mut quiet(),
        )
        .await;
        assert_eq!(r, Err(CaptureError::Phase("InProgress".into())));
        assert_eq!(
            net.log,
            vec!["lcu lol-gameflow/v1/gameflow-phase".to_string()]
        );
    }

    #[tokio::test]
    async fn captures_game_slim_index_and_champions() {
        let dir = tmp("ok");
        let detail = lcu_detail(7);
        let mut net = MockNet::lobby()
            .with_lcu("lol-match-history/v1/games/7", Ok(detail.clone()))
            .with_sgp(
                "match-history-query/v1/products/lol/HN1_7/DETAILS",
                Ok(serde_json::from_str(DETAILS).unwrap()),
            )
            .with_sgp(
                "match-history-query/v1/products/lol/HN1_7/SUMMARY",
                Ok(json!({ "json": { "participants": [{ "participantId": 1, "puuid": "puuid-1", "teamPosition": "TOP" }] } })),
            );
        let corpus = Corpus::new(dir.to_path_buf());
        let r = capture(
            &mut net,
            &CaptureOptions {
                ids: vec![7],
                ..Default::default()
            },
            &corpus,
            &mut quiet(),
        )
        .await
        .unwrap();
        assert_eq!(
            (
                r.captured,
                r.no_timeline,
                r.no_positions,
                r.failed,
                r.not_found
            ),
            (1, 0, 0, 0, 0)
        );
        assert_eq!(net.platform.as_deref(), Some("HN1"));
        let gf = corpus.game(7).unwrap();
        assert_eq!(gf.platform_id, "HN1");
        assert_eq!(gf.game["participants"].as_array().unwrap().len(), 1);
        assert_eq!(
            gf.game["participantIdentities"][0]["player"]["puuid"],
            "puuid-4"
        );
        assert_eq!(
            gf.game["gameDetail"]["participants"]
                .as_array()
                .unwrap()
                .len(),
            10
        );
        assert!(gf.details.is_some());
        let slim = corpus.slim(7).unwrap().expect("应有时间线");
        assert_eq!(
            slim.participants
                .iter()
                .find(|p| p.participant_id == 1)
                .unwrap()
                .team_position,
            "TOP"
        );
        let idx = detail["participantIdentities"]
            .as_array()
            .unwrap()
            .iter()
            .position(|x| x["player"]["puuid"] == "puuid-4")
            .unwrap();
        assert_eq!(
            corpus.index().unwrap(),
            vec![IndexEntry {
                game_id: 7,
                queue_id: detail["queueId"].as_i64().unwrap(),
                win: detail["participants"][idx]["stats"]["win"]
                    .as_bool()
                    .unwrap(),
                duration_sec: detail["gameDuration"].as_i64().unwrap(),
            }]
        );
        assert_eq!(
            corpus.champions().unwrap(),
            vec![ChampionOption {
                value: 145,
                label: "卡莎".into()
            }]
        );
        assert!(dir.join("items.json").exists());
    }

    #[tokio::test]
    async fn merges_into_existing_index_and_drops_orphans() {
        let dir = tmp("merge");
        let corpus = Corpus::new(dir.to_path_buf());
        let old = |id: i64| IndexEntry {
            game_id: id,
            queue_id: 1,
            win: true,
            duration_sec: 999,
        };
        let gf = GameFile {
            platform_id: "HN1".into(),
            game: json!({}),
            details: None,
        };
        corpus.write_game(5, &gf).unwrap();
        corpus.write_game(7, &gf).unwrap();
        // 5 保留；7 被新采集替换；6 的对局文件不存在 → 丢弃
        corpus.write_index(&[old(5), old(6), old(7)]).unwrap();
        let mut net = MockNet::lobby().with_lcu("lol-match-history/v1/games/7", Ok(lcu_detail(7)));
        let opts = CaptureOptions {
            ids: vec![7],
            ..Default::default()
        };
        capture(&mut net, &opts, &corpus, &mut quiet())
            .await
            .unwrap();
        let idx = corpus.index().unwrap();
        let ids: Vec<i64> = idx.iter().map(|e| e.game_id).collect();
        assert_eq!(ids, vec![5, 7]);
        assert_ne!(idx[1].duration_sec, 999);
    }

    #[tokio::test]
    async fn failed_game_is_skipped_and_not_indexed() {
        let dir = tmp("skip");
        let mut net = MockNet::lobby()
            .with_lcu("lol-match-history/v1/games/8", Err("LCU HTTP 500".into()))
            .with_lcu("lol-match-history/v1/games/7", Ok(lcu_detail(7)));
        let corpus = Corpus::new(dir.to_path_buf());
        let opts = CaptureOptions {
            ids: vec![8, 7],
            ..Default::default()
        };
        let r = capture(&mut net, &opts, &corpus, &mut quiet())
            .await
            .unwrap();
        assert_eq!((r.captured, r.failed), (1, 1));
        let ids: Vec<i64> = corpus.index().unwrap().iter().map(|e| e.game_id).collect();
        assert_eq!(ids, vec![7]);
    }

    #[tokio::test]
    async fn corrupt_index_aborts_before_any_fetch_or_write() {
        let dir = tmp("corrupt");
        std::fs::create_dir_all(&*dir).unwrap();
        std::fs::write(dir.join("index.json"), "{not json").unwrap();
        let mut net = MockNet::lobby().with_lcu("lol-match-history/v1/games/7", Ok(lcu_detail(7)));
        let corpus = Corpus::new(dir.to_path_buf());
        let opts = CaptureOptions {
            ids: vec![7],
            ..Default::default()
        };
        let r = capture(&mut net, &opts, &corpus, &mut quiet()).await;
        assert!(matches!(r, Err(CaptureError::Other(_))), "{r:?}");
        assert_eq!(
            net.log,
            vec!["lcu lol-gameflow/v1/gameflow-phase".to_string()]
        );
        let names: Vec<_> = std::fs::read_dir(&*dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["index.json".to_string()]);
        assert_eq!(
            std::fs::read_to_string(dir.join("index.json")).unwrap(),
            "{not json"
        );
    }

    #[tokio::test]
    async fn duplicate_ids_are_captured_once_in_original_order() {
        let dir = tmp("dedupe");
        let mut net = MockNet::lobby()
            .with_lcu("lol-match-history/v1/games/7", Ok(lcu_detail(7)))
            .with_lcu("lol-match-history/v1/games/8", Ok(lcu_detail(8)));
        let corpus = Corpus::new(dir.to_path_buf());
        let opts = CaptureOptions {
            ids: vec![7, 8, 7],
            max: Some(2),
            ..Default::default()
        };
        let r = capture(&mut net, &opts, &corpus, &mut quiet())
            .await
            .unwrap();
        assert_eq!(r.ids, vec![7, 8]);
        assert_eq!(r.captured, 2);
        let ids: Vec<i64> = corpus.index().unwrap().iter().map(|e| e.game_id).collect();
        assert_eq!(ids, vec![7, 8]);
    }

    #[tokio::test]
    async fn recapture_with_failed_details_keeps_existing_data() {
        let dir = tmp("recapture");
        let corpus = Corpus::new(dir.to_path_buf());
        let ok_net = || {
            MockNet::lobby()
                .with_lcu("lol-match-history/v1/games/7", Ok(lcu_detail(7)))
                .with_sgp(
                    "match-history-query/v1/products/lol/HN1_7/DETAILS",
                    Ok(serde_json::from_str(DETAILS).unwrap()),
                )
        };
        let opts = CaptureOptions {
            ids: vec![7],
            ..Default::default()
        };
        capture(&mut ok_net(), &opts, &corpus, &mut quiet())
            .await
            .unwrap();
        let before_slim = std::fs::read(dir.join("slim/7.json")).unwrap();
        assert!(corpus.game(7).unwrap().details.is_some());
        // 第二次 DETAILS 拉取失败
        let mut bad = MockNet::lobby().with_lcu("lol-match-history/v1/games/7", Ok(lcu_detail(7)));
        let r = capture(&mut bad, &opts, &corpus, &mut quiet())
            .await
            .unwrap();
        assert_eq!((r.captured, r.no_timeline), (1, 0));
        assert_eq!(std::fs::read(dir.join("slim/7.json")).unwrap(), before_slim);
        assert!(corpus.game(7).unwrap().details.is_some());
    }

    #[tokio::test]
    async fn bad_item_table_is_reported() {
        let dir = tmp("items");
        let mut net = MockNet::lobby()
            .with_lcu(
                "lol-game-data/assets/v1/items.json",
                Ok(json!({ "oops": 1 })),
            )
            .with_lcu("lol-match-history/v1/games/7", Ok(lcu_detail(7)));
        let corpus = Corpus::new(dir.to_path_buf());
        let opts = CaptureOptions {
            ids: vec![7],
            ..Default::default()
        };
        let r = capture(&mut net, &opts, &corpus, &mut quiet())
            .await
            .unwrap();
        assert!(r.item_table_failed);
    }

    #[tokio::test]
    async fn missing_details_writes_game_without_slim() {
        let dir = tmp("nodetails");
        let mut net = MockNet::lobby().with_lcu("lol-match-history/v1/games/7", Ok(lcu_detail(7)));
        let corpus = Corpus::new(dir.to_path_buf());
        let r = capture(
            &mut net,
            &CaptureOptions {
                ids: vec![7],
                ..Default::default()
            },
            &corpus,
            &mut quiet(),
        )
        .await
        .unwrap();
        assert_eq!((r.captured, r.no_timeline), (1, 1));
        assert!(corpus.game(7).unwrap().details.is_none());
        assert!(corpus.slim(7).unwrap().is_none());
    }

    #[tokio::test]
    async fn auto_mode_applies_quota_and_max() {
        let dir = tmp("auto");
        let g = |id: i64, q: i64, d: i64, win: bool| json!({ "json": { "gameId": id, "queueId": q, "gameDuration": d, "participants": [{ "puuid": "puuid-4", "win": win }] } });
        let mut net = MockNet::lobby()
            .with_sgp(
                "match-history-query/v1/products/lol/player/puuid-4/SUMMARY?startIndex=0&count=100",
                Ok(json!({ "games": [g(11, 420, 1800, true), g(12, 450, 200, false), g(13, 450, 1200, false), g(14, 1700, 900, false)] })),
            )
            .with_sgp(
                "match-history-query/v1/products/lol/player/puuid-4/SUMMARY?startIndex=100&count=100",
                Ok(json!({ "games": [] })),
            );
        let corpus = Corpus::new(dir.to_path_buf());
        let opts = CaptureOptions {
            ids: vec![],
            auto: true,
            max: Some(2),
        };
        let r = capture(&mut net, &opts, &corpus, &mut quiet())
            .await
            .unwrap();
        // 12 是短局；14 选中但被 --max 截掉；详情都没回放 → 计失败
        assert_eq!(r.ids, vec![11, 13]);
        assert_eq!((r.captured, r.failed), (0, 2));
        assert_eq!(r.quota_left.get("rankedWin"), Some(&7));
        assert_eq!(r.quota_left.get("aram"), Some(&4));
        // 14 被 --max 截掉，配额按保留的局重算
        assert_eq!(r.quota_left.get("other"), Some(&5));
    }
}
