//! 首页 LP 走势。保留结算原值，缺失的对局由调用方按 gameId 与战绩对齐。
use super::{axis, store};
use crate::constant::game::get_tier_en_to_cn;
use serde::Serialize;
use std::path::Path;

/// score 只用于绘图，无法识别的段位保留原记录并断线。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LpPoint {
    #[serde(flatten)]
    record: store::LpRecord,
    score: Option<i32>,
    tier_cn: String,
}

/// 按旧到新返回最近 50 条。仅文件不存在时视为空，读盘和解析错误交给首页重试。
pub fn read(dir: &Path, puuid: &str, queue_type: &str) -> Result<Vec<LpPoint>, String> {
    let bytes = match std::fs::read(store::file_path(dir, puuid)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let file: store::RecordFile = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let records = file.records(queue_type);
    let start = records.len().saturating_sub(store::MAX_RECORDS_PER_QUEUE);
    Ok(records[start..]
        .iter()
        .map(|record| LpPoint {
            score: axis::to_score(&record.tier_after, &record.division_after, record.lp_after),
            tier_cn: get_tier_en_to_cn(&record.tier_after)
                .unwrap_or(&record.tier_after)
                .to_owned(),
            record: record.clone(),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_latest_settlements_without_changing_file() {
        let dir = std::env::temp_dir().join(format!("lp-history-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = store::file_path(&dir, "sample");
        let queue = "RANKED_SOLO_5x5";
        assert!(read(&dir, "missing", queue).unwrap().is_empty());
        std::fs::write(&path, b"{").unwrap();
        assert!(read(&dir, "sample", queue).is_err());
        let records = (1..=51)
            .map(|id| store::LpRecord {
                game_id: id * 2,
                queue_type: queue.into(),
                delta: 12,
                tier_after: if id == 51 { "MASTER" } else { "DIAMOND" }.into(),
                division_after: "I".into(),
                lp_after: if id == 51 { 7 } else { 95 },
                timestamp: id,
                source: store::Source::Notification,
            })
            .collect();
        let mut file = store::RecordFile::default();
        file.queues.insert(queue.into(), records);
        let bytes = serde_json::to_vec(&file).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        assert!(read(&dir, "sample", "RANKED_FLEX_SR").unwrap().is_empty());
        let points = read(&dir, "sample", queue).unwrap();
        assert_eq!(points.len(), 50);
        assert_eq!(points[0].record.game_id, 4);
        assert_eq!(points[48].score, Some(2795));
        assert_eq!(points[49].score, Some(2807));
        let json = serde_json::to_value(&points[49]).unwrap();
        assert_eq!(json["tierAfter"], "MASTER");
        assert_eq!(json["gameId"], 102);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
