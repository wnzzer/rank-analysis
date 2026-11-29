//! # 出装卡 I（TS `timeline/cards/item.ts`）
//!
//! 每位玩家的成型装（传说装 + 成型鞋）时间线（剔除被撤销的购买），第一件传说装与对位（有分路）
//! 或全场中位数（无分路）的时间差，以及卖出的传说装。

use std::collections::HashSet;

use super::geometry::fmt_time;
use super::lane::lane_opponent;
use super::{CardDraft, CardInput, CardKind};
use crate::lcu::api::timeline::{ItemKind, SlimEvent};
use crate::match_analysis::js::{js_sort_order, js_to_fixed};

/// 一条保留下来的购买 / 卖出记录（TS `ItemBuy`）；`ts` 为时刻（毫秒）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ItemBuy {
    pub item_id: i64,
    pub ts: i64,
}

/// TS `Map<participantId, ItemBuy[]>` 的替身：按首次出现的玩家保留插入序
pub type BuildsByPlayer = Vec<(i64, Vec<ItemBuy>)>;

/// 取某玩家的列表，不存在时追加（TS `out.get(pid) ?? []` + `out.set`）
fn list_mut(map: &mut BuildsByPlayer, pid: i64) -> &mut Vec<ItemBuy> {
    let found = map.iter().position(|(p, _)| *p == pid);
    let idx = match found {
        Some(i) => i,
        None => {
            map.push((pid, Vec::new()));
            map.len() - 1
        }
    };
    &mut map[idx].1
}

/// 取已存在的列表（TS `out.get(pid)`，不创建）
fn existing_mut(map: &mut BuildsByPlayer, pid: i64) -> Option<&mut Vec<ItemBuy>> {
    map.iter_mut().find(|(p, _)| *p == pid).map(|(_, l)| l)
}

/// 删除列表中最近一条同物品记录（撤销只回滚最后一次操作）
fn remove_latest(list: &mut Vec<ItemBuy>, item_id: i64) {
    if let Some(i) = list.iter().rposition(|b| b.item_id == item_id) {
        list.remove(i);
    }
}

/// 按玩家回放购买与撤销（撤销购买：beforeId=物品、afterId=0），返回保留的购买（时间升序）
fn resolve_purchases(input: &CardInput) -> BuildsByPlayer {
    let mut out: BuildsByPlayer = Vec::new();
    for e in &input.tl.events {
        match e {
            SlimEvent::ItemPurchased {
                timestamp,
                participant_id,
                item_id,
            } => list_mut(&mut out, *participant_id).push(ItemBuy {
                item_id: *item_id,
                ts: *timestamp,
            }),
            SlimEvent::ItemUndo {
                participant_id,
                before_id,
                after_id,
                ..
            } if *before_id > 0 && *after_id == 0 => {
                if let Some(list) = existing_mut(&mut out, *participant_id) {
                    remove_latest(list, *before_id);
                }
            }
            _ => {}
        }
    }
    out
}

/// 按玩家回放卖出与撤销卖出（撤销卖出：beforeId=0、afterId=物品），返回仍有效的卖出（时间升序）
fn resolve_sales(input: &CardInput) -> BuildsByPlayer {
    let mut out: BuildsByPlayer = Vec::new();
    for e in &input.tl.events {
        match e {
            SlimEvent::ItemSold {
                timestamp,
                participant_id,
                item_id,
            } => list_mut(&mut out, *participant_id).push(ItemBuy {
                item_id: *item_id,
                ts: *timestamp,
            }),
            SlimEvent::ItemUndo {
                participant_id,
                before_id,
                after_id,
                ..
            } if *before_id == 0 && *after_id > 0 => {
                if let Some(list) = existing_mut(&mut out, *participant_id) {
                    remove_latest(list, *after_id);
                }
            }
            _ => {}
        }
    }
    out
}

/// 每位玩家的成型装（TS `completedBuilds`：传说装 + 成型鞋；同一物品只记首次；已剔除被撤销的购买），时间升序。
/// 无成型装的玩家不在结果中；`has_item_build=false` 或无物品元数据时为空
pub fn completed_builds(input: &CardInput) -> BuildsByPlayer {
    let tl = &input.tl;
    let mut out: BuildsByPlayer = Vec::new();
    if !input.has_item_build || tl.items.is_empty() {
        return out;
    }
    for (pid, list) in resolve_purchases(input) {
        let mut seen: HashSet<i64> = HashSet::new();
        let done: Vec<ItemBuy> = list
            .into_iter()
            .filter(|b| {
                let keep = tl
                    .items
                    .get(&b.item_id)
                    .is_some_and(|m| m.kind != ItemKind::Other)
                    && !seen.contains(&b.item_id);
                if keep {
                    seen.insert(b.item_id);
                }
                keep
            })
            .collect();
        if !done.is_empty() {
            out.push((pid, done));
        }
    }
    out
}

/// 中位数（TS `medianOrNull`）：少于 2 个值时为 `None`（中位数就是玩家自己，不作比较）
pub fn median_or_null(values: &[f64]) -> Option<f64> {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| js_sort_order(a - b));
    if sorted.len() < 2 {
        return None;
    }
    let mid = sorted.len() / 2;
    Some(if sorted.len() % 2 == 1 {
        sorted[(sorted.len() - 1) / 2]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    })
}

/// 生成出装卡（TS `buildItemCards`）；weight = 第一件传说装时间差（分钟）的绝对值，无比较为 0
pub fn build_item_cards(input: &CardInput) -> Vec<CardDraft> {
    let (tl, roster, has_lanes) = (&input.tl, &input.roster, input.has_lanes);
    if !input.has_item_build || tl.items.is_empty() {
        return Vec::new();
    }
    let sales = resolve_sales(input);
    let is_legendary = |id: i64| {
        tl.items
            .get(&id)
            .is_some_and(|m| m.kind == ItemKind::Legendary)
    };
    let item_name = |id: i64| tl.items.get(&id).map_or("", |m| m.name.as_str());

    let completed = completed_builds(input);
    // TS `Map<pid, ts>`，插入序同 completed
    let mut first_legendary: Vec<(i64, i64)> = Vec::new();
    for (pid, done) in &completed {
        if let Some(fl) = done.iter().find(|b| is_legendary(b.item_id)) {
            first_legendary.push((*pid, fl.ts));
        }
    }
    let first_of = |pid: i64| {
        first_legendary
            .iter()
            .find(|(p, _)| *p == pid)
            .map(|(_, ts)| *ts)
    };
    let all_first: Vec<f64> = first_legendary.iter().map(|(_, ts)| *ts as f64).collect();
    let median = median_or_null(&all_first);

    let mut out = Vec::new();
    for me in roster {
        let Some((_, done)) = completed.iter().find(|(p, _)| *p == me.participant_id) else {
            continue;
        };
        let list = done
            .iter()
            .map(|b| format!("{} {}", item_name(b.item_id), fmt_time(b.ts as f64)))
            .collect::<Vec<_>>()
            .join("、");
        let mine = first_of(me.participant_id);
        let mut compare = String::new();
        let mut weight = 0.0;
        if let Some(mine) = mine {
            let opp = if has_lanes {
                lane_opponent(roster, me.participant_id)
            } else {
                None
            };
            let opp_ts = opp
                .and_then(|o| first_of(o.participant_id))
                .map(|ts| ts as f64);
            let reference = if has_lanes { opp_ts } else { median };
            let ref_label = if has_lanes {
                format!("对位 {}", opp.map_or("", |o| o.champion.as_str()))
            } else {
                "全场中位".to_string()
            };
            if let Some(r) = reference {
                let diff = (mine as f64 - r) / 60000.0;
                let gap = diff.abs();
                weight = gap;
                compare = if gap < 0.05 {
                    format!("，与{ref_label}（{}）同时", fmt_time(r))
                } else {
                    format!(
                        "，比{ref_label}（{}）{} {} 分钟",
                        fmt_time(r),
                        if diff > 0.0 { "晚" } else { "早" },
                        js_to_fixed(gap, 1)
                    )
                };
            }
            compare = format!("｜第一件传说装 {}{compare}", fmt_time(mine as f64));
        }
        let sold: String = sales
            .iter()
            .find(|(p, _)| *p == me.participant_id)
            .map_or(&[][..], |(_, l)| l.as_slice())
            .iter()
            .filter(|s| is_legendary(s.item_id))
            .map(|s| format!("｜卖出 {}", item_name(s.item_id)))
            .collect();
        out.push(CardDraft {
            kind: CardKind::Item,
            subjects: vec![me.participant_id],
            minute: mine.unwrap_or(done[0].ts) as f64 / 60000.0,
            weight,
            text: format!("{} 出装｜{list}{compare}{sold}", me.champion),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::lcu::api::timeline::{ItemMeta, SlimTimeline};
    use crate::match_analysis::timeline::test_helpers::{input, timeline};

    fn items() -> BTreeMap<i64, ItemMeta> {
        let meta = |name: &str, price_total: i64, kind: ItemKind| ItemMeta {
            name: name.to_string(),
            price_total,
            kind,
        };
        BTreeMap::from([
            (3031, meta("无尽之刃", 3450, ItemKind::Legendary)),
            (3006, meta("狂战士胫甲", 1100, ItemKind::Boots)),
            (1038, meta("暴风之剑", 1300, ItemKind::Other)),
            (6672, meta("海妖杀手", 3000, ItemKind::Legendary)),
        ])
    }

    fn buy(timestamp: i64, participant_id: i64, item_id: i64) -> SlimEvent {
        SlimEvent::ItemPurchased {
            timestamp,
            participant_id,
            item_id,
        }
    }

    fn undo(timestamp: i64, participant_id: i64, before_id: i64, after_id: i64) -> SlimEvent {
        SlimEvent::ItemUndo {
            timestamp,
            participant_id,
            before_id,
            after_id,
        }
    }

    fn events() -> Vec<SlimEvent> {
        vec![
            buy(400000, 4, 3006),
            buy(500000, 4, 1038),
            buy(840000, 9, 6672),
            buy(900000, 4, 3031),
            undo(905000, 4, 3031, 0),
            buy(960000, 4, 3031),
            buy(1300000, 4, 6672),
            SlimEvent::ItemSold {
                timestamp: 1500000,
                participant_id: 9,
                item_id: 6672,
            },
        ]
    }

    fn with_items(events: Vec<SlimEvent>) -> SlimTimeline {
        SlimTimeline {
            items: items(),
            ..timeline(vec![], events)
        }
    }

    fn text_of(cards: &[CardDraft], pid: i64) -> Option<&str> {
        cards
            .iter()
            .find(|c| c.subjects[0] == pid)
            .map(|c| c.text.as_str())
    }

    #[test]
    fn should_list_completed_items_drop_undone_purchases_compare_with_lane_opponent() {
        let cards = build_item_cards(&input(with_items(events())));
        assert_eq!(
            text_of(&cards, 4),
            Some("卡莎 出装｜狂战士胫甲 6:40、无尽之刃 16:00、海妖杀手 21:40｜第一件传说装 16:00，比对位 EZ（14:00）晚 2.0 分钟")
        );
        assert_eq!(
            text_of(&cards, 9),
            Some("EZ 出装｜海妖杀手 14:00｜第一件传说装 14:00，比对位 卡莎（16:00）早 2.0 分钟｜卖出 海妖杀手")
        );
        assert_eq!(
            cards.iter().find(|c| c.subjects[0] == 4).map(|c| c.weight),
            Some(2.0)
        );
        assert_eq!(cards.len(), 2);
    }

    #[test]
    fn should_compare_with_game_median_when_no_lanes() {
        let mut i = input(with_items(events()));
        i.has_lanes = false;
        let cards = build_item_cards(&i);
        let text = text_of(&cards, 4).expect("卡莎有出装卡");
        assert!(
            text.contains("第一件传说装 16:00，比全场中位（15:00）晚 1.0 分钟"),
            "{text}"
        );
    }

    #[test]
    fn should_skip_when_mode_has_no_item_build() {
        let mut i = input(with_items(events()));
        i.has_item_build = false;
        assert!(build_item_cards(&i).is_empty());
    }

    #[test]
    fn should_drop_sales_that_were_undone() {
        let mut undone = events();
        undone.push(undo(1510000, 9, 0, 6672));
        let cards = build_item_cards(&input(with_items(undone)));
        let text = text_of(&cards, 9).expect("EZ 有出装卡");
        assert!(!text.contains("卖出"), "{text}");
    }

    #[test]
    fn should_not_compare_with_median_when_only_one_player_has_a_legendary() {
        let solo = vec![
            buy(400000, 4, 3006),
            buy(900000, 4, 3031),
            undo(905000, 4, 3031, 0),
            buy(960000, 4, 3031),
        ];
        let mut i = input(with_items(solo));
        i.has_lanes = false;
        let cards = build_item_cards(&i);
        assert_eq!(
            text_of(&cards, 4),
            Some("卡莎 出装｜狂战士胫甲 6:40、无尽之刃 16:00｜第一件传说装 16:00")
        );
    }

    /// Rust 新增：中位数口径（少于 2 个值为 None；偶数个取中间两数均值）
    #[test]
    fn should_compute_median_or_null() {
        assert_eq!(median_or_null(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median_or_null(&[4.0, 1.0]), Some(2.5));
        assert_eq!(median_or_null(&[960000.0, 840000.0]), Some(900000.0));
        assert_eq!(median_or_null(&[5.0]), None);
        assert_eq!(median_or_null(&[]), None);
    }
}
