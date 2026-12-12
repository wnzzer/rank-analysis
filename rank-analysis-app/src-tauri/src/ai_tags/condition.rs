//! # 候选 → 标签条件（TS `tagSuggest/conditionBuilder.ts`；模板拼接，AI 不参与）
//!
//! - 数值型 metric：history + （queue 可选）+ stat 过滤 + count 刷新
//! - streak：history + （queue 可选）+ streak 刷新
//!
//! 输出 `serde_json::Value`，原样镜像 TS 的 JSON（模型给的数字不经强类型改写，计划决定 13）。

use serde_json::{json, Value};

use super::validator::Candidate;

/// JS number → JSON：整数值输出为整数（与 TS 序列化一致），其余为浮点
pub fn json_number(x: f64) -> Value {
    if x.is_finite() && x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0 {
        Value::from(x as i64)
    } else {
        serde_json::Number::from_f64(x)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

fn numbers(xs: &[f64]) -> Value {
    Value::Array(xs.iter().map(|x| json_number(*x)).collect())
}

/// TS `buildCondition`
pub fn build_condition(c: &Candidate) -> Value {
    let queue_filter =
        (!c.queue_ids.is_empty()).then(|| json!({ "type": "queue", "ids": numbers(&c.queue_ids) }));
    if c.metric == "streak" {
        let kind = if c.direction == "win" { "win" } else { "loss" };
        return json!({
            "type": "history",
            "filters": queue_filter.into_iter().collect::<Vec<_>>(),
            "refresh": { "type": "streak", "min": json_number(c.count_min), "kind": kind }
        });
    }
    let stat = json!({ "type": "stat", "metric": c.metric, "op": c.direction, "value": json_number(c.threshold) });
    let filters = match queue_filter {
        Some(q) => vec![q, stat],
        None => vec![stat],
    };
    json!({
        "type": "history",
        "filters": filters,
        "refresh": { "type": "count", "op": ">=", "value": json_number(c.count_min) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(
        id: &str,
        metric: &str,
        queues: &[f64],
        direction: &str,
        threshold: f64,
        count_min: f64,
    ) -> Candidate {
        Candidate {
            id: id.into(),
            metric: metric.into(),
            queue_ids: queues.to_vec(),
            direction: direction.into(),
            threshold,
            count_min,
        }
    }

    #[test]
    fn history_with_queue_stat_and_count() {
        let c = build_condition(&cand("g1", "kda", &[420.0, 440.0], ">=", 4.5, 5.0));
        assert_eq!(c["type"], "history");
        assert_eq!(c["filters"].as_array().unwrap().len(), 2);
        assert_eq!(
            c["filters"][0],
            json!({ "type": "queue", "ids": [420, 440] })
        );
        assert_eq!(
            c["filters"][1],
            json!({ "type": "stat", "metric": "kda", "op": ">=", "value": 4.5 })
        );
        assert_eq!(
            c["refresh"],
            json!({ "type": "count", "op": ">=", "value": 5 })
        );
    }

    #[test]
    fn empty_queue_ids_drop_queue_filter() {
        let c = build_condition(&cand("g2", "damage", &[], ">=", 30000.0, 5.0));
        assert_eq!(c["filters"].as_array().unwrap().len(), 1);
        assert_eq!(c["filters"][0]["type"], "stat");
    }

    #[test]
    fn operator_passes_through() {
        let c = build_condition(&cand("b1", "deaths", &[420.0, 440.0], "<=", 3.0, 5.0));
        assert_eq!(c["filters"][1]["type"], "stat");
        assert_eq!(c["filters"][1]["op"], "<=");
    }

    #[test]
    fn streak_has_no_stat_filter() {
        let c = build_condition(&cand("b2", "streak", &[420.0, 440.0], "loss", 0.0, 3.0));
        assert_eq!(
            c["filters"],
            json!([{ "type": "queue", "ids": [420, 440] }])
        );
        assert_eq!(
            c["refresh"],
            json!({ "type": "streak", "min": 3, "kind": "loss" })
        );
    }

    #[test]
    fn streak_win() {
        let c = build_condition(&cand("g3", "streak", &[450.0], "win", 0.0, 5.0));
        assert_eq!(
            c["refresh"],
            json!({ "type": "streak", "min": 5, "kind": "win" })
        );
    }

    #[test]
    fn streak_without_queues() {
        let c = build_condition(&cand("g4", "streak", &[], "loss", 0.0, 3.0));
        assert_eq!(c["filters"], json!([]));
    }
}
