//! # 时间线中文标签（TS `timeline/labels.ts`）：地图区域、野怪、建筑、技能槽、阵营
//!
//! 召唤师峡谷坐标约 0~14870，蓝方基地在左下 (0,0)，红方在右上；中路沿 x=y，河道与中路垂直（x+y≈14800）。
//! 区域划分是近似值，卡片文本据此只写"在哪附近"。

use super::geometry::dist;

/// 召唤师峡谷
const SUMMONERS_RIFT: i64 = 11;
/// 嚎哭深渊（大乱斗、海斗同图）
const HOWLING_ABYSS: i64 = 12;
const DRAGON_PIT: (f64, f64) = (9866.0, 4414.0);
const BARON_PIT: (f64, f64) = (5007.0, 10471.0);
/// 河道所在的反对角线 x+y 值
const RIVER_SUM: f64 = 14800.0;

/// 阵营中文（TS `sideLabel`）：100 为蓝方，其余一律红方
pub fn side_label(team_id: i64) -> &'static str {
    if team_id == 100 {
        "蓝方"
    } else {
        "红方"
    }
}

/// 坐标 → 区域中文名（TS `zoneOf`）。`map_id` 11 召唤师峡谷 / 12 嚎哭深渊；其他地图为 `未知区域`。
pub fn zone_of(x: f64, y: f64, map_id: i64) -> String {
    if map_id == SUMMONERS_RIFT {
        if dist(x, y, DRAGON_PIT.0, DRAGON_PIT.1) <= 1000.0 {
            return "小龙坑".to_string();
        }
        if dist(x, y, BARON_PIT.0, BARON_PIT.1) <= 1000.0 {
            return "大龙坑".to_string();
        }
        if x <= 3000.0 && y <= 3000.0 {
            return "蓝方基地".to_string();
        }
        if x >= 11800.0 && y >= 11800.0 {
            return "红方基地".to_string();
        }
        let half = if x + y < RIVER_SUM {
            "（蓝方半场）"
        } else {
            "（红方半场）"
        };
        if x <= 2000.0 || y >= 12800.0 {
            return format!("上路{half}");
        }
        if y <= 2000.0 || x >= 12800.0 {
            return format!("下路{half}");
        }
        if (x - y).abs() <= 1300.0 {
            return format!("中路{half}");
        }
        if (x + y - RIVER_SUM).abs() <= 1300.0 {
            let river = if x < y {
                "上半河道"
            } else {
                "下半河道"
            };
            return river.to_string();
        }
        let side = if x + y < RIVER_SUM {
            "蓝方"
        } else {
            "红方"
        };
        let part = if y > x { "上半" } else { "下半" };
        return format!("{side}{part}野区");
    }
    if map_id == HOWLING_ABYSS {
        let t = (x + y) / 2.0 / 12800.0;
        let zone = if t < 0.12 {
            "蓝方基地"
        } else if t < 0.3 {
            "蓝方塔区"
        } else if t < 0.5 {
            "蓝方半桥"
        } else if t < 0.7 {
            "红方半桥"
        } else if t < 0.88 {
            "红方塔区"
        } else {
            "红方基地"
        };
        return zone.to_string();
    }
    "未知区域".to_string()
}

/// 野怪类型中文（TS `monsterLabel`；未知类型原样返回）
pub fn monster_label(monster_type: &str) -> String {
    let label = match monster_type {
        "DRAGON" => "小龙",
        "BARON_NASHOR" => "大龙",
        "RIFTHERALD" => "先锋",
        "HORDE" => "虚空巢虫",
        "ATAKHAN" => "阿塔坎",
        other => other,
    };
    label.to_string()
}

/// 建筑中文（TS `buildingLabel`，如"下路一塔""中路水晶"）；未知分路为空串、未知塔型为"塔"
pub fn building_label(building_type: &str, tower_type: &str, lane_type: &str) -> String {
    let lane = match lane_type {
        "TOP_LANE" => "上路",
        "MID_LANE" => "中路",
        "BOT_LANE" => "下路",
        _ => "",
    };
    if building_type == "INHIBITOR_BUILDING" {
        return format!("{lane}水晶");
    }
    let tower = match tower_type {
        "OUTER_TURRET" => "一塔",
        "INNER_TURRET" => "二塔",
        "BASE_TURRET" => "高地塔",
        "NEXUS_TURRET" => "门牙塔",
        _ => "塔",
    };
    format!("{lane}{tower}")
}

/// 伤害来源技能槽中文（TS `slotLabel`）：0-3=QWER，4/5=召唤师技能，63=被动，64=普攻，其余"其他"
pub fn slot_label(slot: i64) -> &'static str {
    match slot {
        0 => "Q",
        1 => "W",
        2 => "E",
        3 => "R",
        4 | 5 => "召唤师技能",
        63 => "被动",
        64 => "普攻",
        _ => "其他",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_classify_summoners_rift_zones() {
        assert_eq!(zone_of(9866.0, 4414.0, 11), "小龙坑");
        assert_eq!(zone_of(5007.0, 10471.0, 11), "大龙坑");
        assert_eq!(zone_of(500.0, 500.0, 11), "蓝方基地");
        assert_eq!(zone_of(14000.0, 14000.0, 11), "红方基地");
        assert_eq!(zone_of(1000.0, 8000.0, 11), "上路（蓝方半场）");
        assert_eq!(zone_of(6000.0, 6000.0, 11), "中路（蓝方半场）");
        assert_eq!(zone_of(13500.0, 9000.0, 11), "下路（红方半场）");
        assert_eq!(zone_of(4000.0, 10000.0, 11), "上半河道");
        assert_eq!(zone_of(3500.0, 7000.0, 11), "蓝方上半野区");
        assert_eq!(zone_of(10000.0, 7000.0, 11), "红方下半野区");
    }

    #[test]
    fn should_classify_howling_abyss_segments() {
        assert_eq!(zone_of(500.0, 500.0, 12), "蓝方基地");
        assert_eq!(zone_of(3000.0, 3000.0, 12), "蓝方塔区");
        assert_eq!(zone_of(5000.0, 5000.0, 12), "蓝方半桥");
        assert_eq!(zone_of(7500.0, 7500.0, 12), "红方半桥");
        assert_eq!(zone_of(12500.0, 12500.0, 12), "红方基地");
    }

    #[test]
    fn should_label_buildings_monsters_slots_sides() {
        assert_eq!(
            building_label("TOWER_BUILDING", "OUTER_TURRET", "BOT_LANE"),
            "下路一塔"
        );
        assert_eq!(
            building_label("INHIBITOR_BUILDING", "", "MID_LANE"),
            "中路水晶"
        );
        assert_eq!(monster_label("BARON_NASHOR"), "大龙");
        assert_eq!(monster_label("HORDE"), "虚空巢虫");
        assert_eq!(slot_label(3), "R");
        assert_eq!(slot_label(64), "普攻");
        assert_eq!(side_label(200), "红方");
    }

    /// Rust 新增：其余分支的逐字节输出（未知地图、未知野怪原样返回、未知槽位、缺省塔名）
    #[test]
    fn should_fall_back_for_unknown_labels() {
        assert_eq!(zone_of(500.0, 500.0, 30), "未知区域");
        assert_eq!(monster_label("SCUTTLE"), "SCUTTLE");
        assert_eq!(building_label("TOWER_BUILDING", "WEIRD", ""), "塔");
        assert_eq!(slot_label(-1), "其他");
        assert_eq!(slot_label(4), "召唤师技能");
        assert_eq!(slot_label(63), "被动");
        assert_eq!(side_label(100), "蓝方");
        assert_eq!(side_label(0), "红方");
    }
}
