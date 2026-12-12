//! # 张冠李戴过滤（TS `matchDetail/misattribution.ts`）
//!
//! 只核对「数字 + 指标词」；主语取数字之前最近一次点名的人（或列表项「名字：」前缀 / 单人复盘目标）。
//! 数字与主语的同一指标对不上、也不是主语的任何合理数字，却恰好等于另一名玩家的同一指标，才整句剔除。
//! 刻意保守：宁可放过不可错杀。纯函数，流式中间态安全。

use std::sync::LazyLock;

use fancy_regex::Regex;
use serde::{Deserialize, Serialize};

use super::{js_re, re_captures_at, re_is_match, split_bullet, split_sentences};
use crate::match_analysis::js::{js_is_space, js_trim, u16_len};
use crate::match_analysis::{MatchSnapshot, SnapshotTimeline};

/// 可按「数字 + 指标词」识别的指标
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum StatField {
    Kills,
    Deaths,
    Assists,
    Kda,
    Gold,
    Cs,
    Csm,
    DamageShare,
    DamageTakenShare,
    GoldShare,
    KillParticipation,
    TeamKills,
}

impl StatField {
    /// TS 字段名（判定理由里用）
    pub fn as_str(self) -> &'static str {
        match self {
            StatField::Kills => "kills",
            StatField::Deaths => "deaths",
            StatField::Assists => "assists",
            StatField::Kda => "kda",
            StatField::Gold => "gold",
            StatField::Cs => "cs",
            StatField::Csm => "csm",
            StatField::DamageShare => "damageShare",
            StatField::DamageTakenShare => "damageTakenShare",
            StatField::GoldShare => "goldShare",
            StatField::KillParticipation => "killParticipation",
            StatField::TeamKills => "teamKills",
        }
    }
}

/// 某玩家各指标的值（TS `Partial<Record<StatField, number>>`，缺的不序列化；字段顺序即 TS 键序）
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EntityStats {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kills: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deaths: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assists: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kda: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gold: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cs: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub csm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_share: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_taken_share: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gold_share: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kill_participation: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_kills: Option<f64>,
}

impl EntityStats {
    /// 取某指标
    pub fn get(&self, f: StatField) -> Option<f64> {
        match f {
            StatField::Kills => self.kills,
            StatField::Deaths => self.deaths,
            StatField::Assists => self.assists,
            StatField::Kda => self.kda,
            StatField::Gold => self.gold,
            StatField::Cs => self.cs,
            StatField::Csm => self.csm,
            StatField::DamageShare => self.damage_share,
            StatField::DamageTakenShare => self.damage_taken_share,
            StatField::GoldShare => self.gold_share,
            StatField::KillParticipation => self.kill_participation,
            StatField::TeamKills => self.team_kills,
        }
    }

    /// 已有的值，按 TS 键序（`Object.values(stats).filter(number)`）
    pub fn values(&self) -> Vec<f64> {
        [
            self.kills,
            self.deaths,
            self.assists,
            self.kda,
            self.gold,
            self.cs,
            self.csm,
            self.damage_share,
            self.damage_taken_share,
            self.gold_share,
            self.kill_participation,
            self.team_kills,
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

/// 单个玩家的身份与指标（TS `EntityFacts`）
///
/// - `aliases`: 正文里可能出现的称呼：英雄名、召唤师名（非空）
/// - `numbers`: 属于他的全部数字（含对位差绝对值、击杀参与数、队伍总数据、时间线材料数字），命中任一即视为合理引用
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EntityFacts {
    pub participant_id: i64,
    pub aliases: Vec<String>,
    pub stats: EntityStats,
    pub numbers: Vec<f64>,
}

/// 清洗需要的全部玩家材料；`subject_id` 为单人复盘目标（未点名的「你」句子按他核对）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MisattributionMaterial {
    pub players: Vec<EntityFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject_id: Option<i64>,
}

/// 从快照提取每名玩家的身份与指标（TS `buildEntityFacts`；`timeline` 即 TS `snapshot.timeline`）
pub fn build_entity_facts(
    snapshot: &MatchSnapshot,
    timeline: Option<&SnapshotTimeline>,
) -> Vec<EntityFacts> {
    snapshot
        .players
        .iter()
        .map(|p| {
            let team = snapshot.teams.iter().find(|t| t.team_id == p.team_id);
            let stats = EntityStats {
                kills: Some(p.kills as f64),
                deaths: Some(p.deaths as f64),
                assists: Some(p.assists as f64),
                kda: Some(p.kda),
                gold: Some(p.gold as f64),
                cs: Some(p.cs as f64),
                csm: Some(p.csm),
                damage_share: Some(p.damage_share),
                damage_taken_share: Some(p.damage_taken_share),
                gold_share: Some(p.gold_share),
                kill_participation: Some(p.kill_participation),
                team_kills: team.map(|t| t.total_kills as f64),
            };
            // vsLaneOpponent 的数值字段，按 TS 键序取绝对值
            let diffs: Vec<f64> = p
                .vs_lane_opponent
                .as_ref()
                .map(|o| {
                    vec![
                        o.gold_diff as f64,
                        o.cs_diff as f64,
                        o.kda_diff,
                        o.kills_diff as f64,
                        o.deaths_diff as f64,
                        o.damage_share_diff,
                    ]
                })
                .unwrap_or_default()
                .into_iter()
                .map(f64::abs)
                .collect();
            let team_nums: Vec<f64> = team
                .map(|t| {
                    vec![
                        t.total_kills as f64,
                        t.total_deaths as f64,
                        t.total_assists as f64,
                        t.total_gold as f64,
                        t.total_damage as f64,
                    ]
                })
                .unwrap_or_default();
            // 时间线材料里属于他的数字：14 分钟对位经济差、时间线口径阵亡数、队友先崩后的阵亡数
            let timeline_nums: Vec<f64> = timeline
                .and_then(|t| t.team_context.get(&p.participant_id))
                .map(|c| {
                    [
                        c.lane_gold_diff14.map(|v| v as f64),
                        Some(c.deaths as f64),
                        Some(c.deaths_after_teammates_down as f64),
                    ]
                    .into_iter()
                    .flatten()
                    .map(f64::abs)
                    .collect()
                })
                .unwrap_or_default();
            let mut numbers = stats.values();
            numbers.push((p.kills + p.assists) as f64);
            numbers.extend(diffs);
            numbers.extend(team_nums);
            numbers.extend(timeline_nums);
            EntityFacts {
                participant_id: p.participant_id,
                aliases: [p.champion.clone(), p.name.clone()]
                    .into_iter()
                    .filter(|a| !a.is_empty())
                    .collect(),
                stats,
                numbers,
            }
        })
        .collect()
}

/// 数字部分（TS `NUM`）：前面不能紧挨数字 / 小数点 / 逗号，否则「29 次击杀」会读成「9 次击杀」
///
/// 与 TS 的差别（为线性回溯）：`\s*(k)?` 后面再接模式自己的 `\s*` 会让长空白二次方回溯，
/// 这里把空白并进可选的单位组 `(?:\s*(k))?`，匹配语言与优先级不变。同理各模式里相邻的两个 `\s*`
/// 都改成 `\s*(?:词\s*)?` 的形式
const NUM: &str = r"(?<![\d.,])(\d[\d,]*(?:\.\d+)?)(?:\s*(k|K|千|万))?";

/// 「数字 + 指标词」模式；第三项为「起点前有变长后顾」（只有击杀模式，见 [`kills_lookbehind_rejects`]）
static STAT_PATTERNS: LazyLock<Vec<(Regex, StatField, bool)>> = LazyLock::new(|| {
    let p = |s: String| js_re(&s);
    vec![
        (
            p(format!(
                r"(?:全队|队伍|本队|己方|我方)(?:总)?(?:击杀|人头)?\s*{NUM}\s*(?:杀|个人头|次击杀)"
            )),
            StatField::TeamKills,
            false,
        ),
        (
            p(format!(
                r"(?:全队|队伍|本队|己方|我方)(?:总)?(?:击杀|人头)\s*(?:数\s*)?{NUM}"
            )),
            StatField::TeamKills,
            false,
        ),
        (
            p(format!(r"{NUM}\s*(?:金币|经济|金(?!克))")),
            StatField::Gold,
            false,
        ),
        (
            p(format!(
                r"经济\s*(?:(?:仅|只有|高达|为|是)\s*)?{NUM}(?!\s*%)"
            )),
            StatField::Gold,
            false,
        ),
        (
            p(format!(r"{NUM}\s*(?:次)?(?:击杀|杀(?![人手]))")),
            StatField::Kills,
            true,
        ),
        (
            p(format!(r"{NUM}\s*(?:次)?(?:死亡|阵亡|死)")),
            StatField::Deaths,
            false,
        ),
        (
            p(format!(r"死亡\s*(?:数\s*)?{NUM}")),
            StatField::Deaths,
            false,
        ),
        (
            p(format!(r"{NUM}\s*(?:次)?助攻")),
            StatField::Assists,
            false,
        ),
        (
            p(format!(
                r"[Kk][Dd][Aa]\s*(?:(?:仅|只有|高达|为|是)\s*)?{NUM}"
            )),
            StatField::Kda,
            false,
        ),
        (
            p(format!(r"{NUM}\s*(?:的\s*)?[Kk][Dd][Aa]")),
            StatField::Kda,
            false,
        ),
        (
            p(format!(
                r"参团率?\s*(?:(?:仅|只有|高达|为|是)\s*)?{NUM}\s*%"
            )),
            StatField::KillParticipation,
            false,
        ),
        (
            p(format!(r"{NUM}\s*%\s*(?:的\s*)?参团")),
            StatField::KillParticipation,
            false,
        ),
        (
            p(format!(
                r"伤害占比\s*(?:(?:仅|只有|高达|为|是)\s*)?{NUM}\s*%"
            )),
            StatField::DamageShare,
            false,
        ),
        (
            p(format!(r"{NUM}\s*%\s*(?:的\s*)?伤害")),
            StatField::DamageShare,
            false,
        ),
        (
            p(format!(
                r"承伤(?:占比)?\s*(?:(?:仅|只有|高达|为|是)\s*)?{NUM}\s*%"
            )),
            StatField::DamageTakenShare,
            false,
        ),
        (
            p(format!(r"{NUM}\s*%\s*(?:的\s*)?承伤")),
            StatField::DamageTakenShare,
            false,
        ),
        (
            p(format!(
                r"经济占比\s*(?:(?:仅|只有|高达|为|是)\s*)?{NUM}\s*%"
            )),
            StatField::GoldShare,
            false,
        ),
        (
            p(format!(
                r"(?<!分均)(?<!每分钟)补刀\s*(?:数\s*)?{NUM}(?!\s*[/每])"
            )),
            StatField::Cs,
            false,
        ),
    ]
});

/// 击杀模式的 `(?<![差全队伍后先多少输赢]\s*)`：起点前（跳过 JS 空白）紧挨这些字时拒绝
fn kills_lookbehind_rejects(s: &str, start: usize) -> bool {
    s[..start]
        .trim_end_matches(js_is_space)
        .chars()
        .next_back()
        .is_some_and(|c| "差全队伍后先多少输赢".contains(c))
}

/// 主语切换到「别人」的指代词
static OTHER_REF: LazyLock<Regex> = LazyLock::new(|| {
    js_re(
        r"对面|对位|对方|对手|敌方|队友|另一位|有人|那位|其他人|别人|人家|胜方|败方|自家|上单|中单|打野|下路|上路|中路|辅助|ADC|玩家\s*\d",
    )
});
/// 对比句
static COMPARISON: LazyLock<Regex> = LazyLock::new(|| js_re(r"\d\s*%?\s*对\s*\d|对比|vs|VS|比"));
/// 主语与数字之间出现这些就说明换了人或在对比
static LOOSE_GAP: LazyLock<Regex> =
    LazyLock::new(|| js_re(r"[，,、；;—–：:（(]|给|被|把|让|对|比|和|与|跟|加|及|\d"));

/// 容差 0.05；「15.5k」类写法按千位对齐（允许 ±60）
fn near(x: f64, n: f64) -> bool {
    (n - x).abs() <= 0.05 || (n >= 1000.0 && x >= 1000.0 && (n - x).abs() <= 60.0)
}

/// 一次点名：字节区间与玩家下标
#[derive(Debug, Clone, Copy)]
struct Mention {
    at: usize,
    end: usize,
    p: usize,
}

/// 句中每次点名（TS `mentionsIn`：别名后不能紧跟数字，避免「玩家1」命中「玩家10」；被拒时从下一字符重搜）
fn mentions_in(text: &str, players: &[EntityFacts]) -> Vec<Mention> {
    let mut out = Vec::new();
    for (pi, p) in players.iter().enumerate() {
        for a in &p.aliases {
            let mut pos = 0;
            while let Some(off) = text[pos..].find(a.as_str()) {
                let at = pos + off;
                let end = at + a.len();
                if text[end..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit())
                {
                    pos = at + text[at..].chars().next().map_or(1, char::len_utf8);
                    continue;
                }
                out.push(Mention { at, end, p: pi });
                pos = end;
            }
        }
    }
    out.sort_by_key(|m| m.at);
    out
}

/// 数字是否能算作该玩家的（同指标，或他的任一合理数字；队伍总击杀只认本队总击杀）
fn matches_owner(p: &EntityFacts, field: StatField, x: f64) -> bool {
    if p.stats.get(field).is_some_and(|own| near(x, own)) {
        return true;
    }
    field != StatField::TeamKills && p.numbers.iter().any(|n| near(x, *n))
}

/// 该数字恰好是另一名玩家同一指标的值 → 那名玩家
fn other_owner<'a>(
    players: &'a [EntityFacts],
    subject: &EntityFacts,
    field: StatField,
    x: f64,
) -> Option<&'a EntityFacts> {
    players.iter().find(|p| {
        p.participant_id != subject.participant_id && p.stats.get(field).is_some_and(|v| near(x, v))
    })
}

fn reason_of(token: &str, subject: &EntityFacts, owner: &EntityFacts, field: StatField) -> String {
    let first = |p: &EntityFacts| {
        p.aliases
            .first()
            .cloned()
            .unwrap_or_else(|| "undefined".to_string())
    };
    format!(
        "「{}」写在 {} 名下，实为 {} 的 {}",
        js_trim(token),
        first(subject),
        first(owner),
        field.as_str()
    )
}

/// 句中的张冠李戴（TS `findInSentence`）；`fallback` 为句中完全没点名时的主语下标
fn find_in_sentence(
    sentence: &str,
    fallback: Option<usize>,
    players: &[EntityFacts],
) -> Option<String> {
    let mentions = mentions_in(sentence, players);
    for (re, field, guarded) in STAT_PATTERNS.iter() {
        let field = *field;
        let mut pos = 0;
        while let Some(caps) = re_captures_at(re, sentence, pos) {
            let m = caps.get(0).expect("整体匹配必在");
            if *guarded && kills_lookbehind_rejects(sentence, m.start()) {
                pos = m.start()
                    + sentence[m.start()..]
                        .chars()
                        .next()
                        .map_or(1, char::len_utf8);
                continue;
            }
            pos = m.end();
            let mut x: f64 = caps
                .get(1)
                .map_or("", |g| g.as_str())
                .replace(',', "")
                .parse()
                .unwrap_or(f64::NAN);
            match caps.get(2).map(|g| g.as_str()) {
                Some("万") => x *= 10000.0,
                Some(_) => x *= 1000.0,
                None => {}
            }
            if !x.is_finite() {
                continue;
            }
            // 「12 杀的凯特琳」：数字紧接着修饰后面的人，归属看后面
            let end = m.end();
            let after = mentions.iter().find(|t| {
                t.at >= end && {
                    let gap = js_trim(&sentence[end..t.at]);
                    gap.is_empty() || gap == "的"
                }
            });
            if let Some(a) = after {
                let subj = &players[a.p];
                if !matches_owner(subj, field, x) {
                    if let Some(o) = other_owner(players, subj, field, x) {
                        return Some(reason_of(m.as_str(), subj, o, field));
                    }
                }
                continue;
            }
            let before: Vec<&Mention> = mentions.iter().filter(|t| t.end <= m.start()).collect();
            let subject = if let Some(last) = before.last() {
                let gap = &sentence[last.end..m.start()];
                // 「杰斯和韦鲁斯则用 9 次死亡和 8 次阵亡」：并列点名时数字归属不确定
                let paired = before.len() >= 2 && {
                    let prev = before[before.len() - 2];
                    let between = if prev.end <= last.at {
                        &sentence[prev.end..last.at]
                    } else {
                        ""
                    };
                    ["和", "与", "及", "、", "跟"].contains(&js_trim(between))
                };
                (!paired
                    && u16_len(gap) <= 12
                    && !re_is_match(&LOOSE_GAP, gap)
                    && !re_is_match(&OTHER_REF, gap))
                .then_some(last.p)
            } else if mentions.iter().all(|t| Some(t.p) == fallback)
                && !re_is_match(&OTHER_REF, sentence)
                && !re_is_match(&COMPARISON, sentence)
                && !(sentence.contains('你')
                    && (sentence.contains('他') || sentence.contains('她')))
            {
                fallback
            } else {
                None
            };
            let Some(si) = subject else { continue };
            let subj = &players[si];
            if matches_owner(subj, field, x) {
                continue;
            }
            if let Some(o) = other_owner(players, subj, field, x) {
                return Some(reason_of(m.as_str(), subj, o, field));
            }
        }
    }
    None
}

/// 逐行逐句走查的产物
enum Walk<'a> {
    /// 原样保留的行（空行、标题）
    Line(&'a str),
    /// 一句及其判定理由
    Sentence(&'a str, Option<String>),
    /// 一行的句子结束；附列表项前缀
    End(&'a str),
}

/// 列表项开头的「名字：」（TS `/^[^。！？；!?;：]{1,24}：/`）→ 全角冒号的字节下标
fn head_colon(content: &str) -> Option<usize> {
    for (i, c) in content.char_indices() {
        match c {
            '：' => return (1..=24).contains(&u16_len(&content[..i])).then_some(i),
            '。' | '！' | '？' | '；' | '!' | '?' | ';' => return None,
            _ => {}
        }
    }
    None
}

fn walk<'a>(markdown: &'a str, material: &MisattributionMaterial) -> Vec<Walk<'a>> {
    let players = &material.players;
    let default_subject = material
        .subject_id
        .and_then(|id| players.iter().position(|p| p.participant_id == id));
    let mut out = Vec::new();
    for line in markdown.split('\n') {
        let trimmed = js_trim(line);
        if trimmed.is_empty() || trimmed.starts_with('#') {
            out.push(Walk::Line(line));
            continue;
        }
        let bullet = split_bullet(line);
        let content = bullet.map_or(line, |b| b.1);
        let colon = if bullet.is_some() {
            head_colon(content)
        } else {
            None
        };
        let mut head: Vec<usize> = Vec::new();
        if let Some(c) = colon {
            for m in mentions_in(&content[..c], players) {
                if !head.contains(&m.p) {
                    head.push(m.p);
                }
            }
        }
        // 句中未点名时的主语：列表项前缀点名的那一个人，否则单人复盘的目标
        let fallback = if head.len() == 1 {
            Some(head[0])
        } else {
            default_subject
        };
        for (i, sentence) in split_sentences(content).into_iter().enumerate() {
            // 首句去掉「名字：」前缀再判定：前缀只用来定默认主语
            let body = match colon {
                Some(c) if i == 0 && sentence.len() > c => &sentence[c + '：'.len_utf8()..],
                _ => sentence,
            };
            out.push(Walk::Sentence(
                sentence,
                find_in_sentence(body, fallback, players),
            ));
        }
        out.push(Walk::End(bullet.map_or("", |b| b.0)));
    }
    out
}

/// 列出张冠李戴的句子与理由（评测 / 排查用，TS `findMisattributions`）
pub fn find_misattributions(
    markdown: &str,
    material: &MisattributionMaterial,
) -> Vec<(String, String)> {
    if markdown.is_empty() || material.players.is_empty() {
        return Vec::new();
    }
    walk(markdown, material)
        .into_iter()
        .filter_map(|w| match w {
            Walk::Sentence(s, Some(r)) => Some((js_trim(s).to_string(), r)),
            _ => None,
        })
        .collect()
}

/// 剔除张冠李戴的句子（TS `stripMisattributedSentences`）；无玩家时不过滤
pub fn strip_misattributed_sentences(markdown: &str, material: &MisattributionMaterial) -> String {
    if markdown.is_empty() || material.players.is_empty() {
        return markdown.to_string();
    }
    let mut out: Vec<String> = Vec::new();
    let mut kept = String::new();
    for w in walk(markdown, material) {
        match w {
            Walk::Line(l) => out.push(l.to_string()),
            Walk::Sentence(s, None) => kept.push_str(s),
            Walk::Sentence(_, Some(_)) => {}
            Walk::End(prefix) => {
                let joined = js_trim(&kept);
                if !joined.is_empty() {
                    out.push(format!("{prefix}{joined}"));
                }
                kept.clear();
            }
        }
    }
    out.join("\n")
}
#[cfg(test)]
mod tests {
    use super::*;

    /// TS spec 的 `snap()`：败方打野赵信 9500 金币，胜方打野男枪 15000。
    /// 直接按 `buildEntityFacts` 的规则写出两人的事实（TS 手搓残缺快照在 Rust 里写不出来，见计划决定 20）
    fn facts_with(timeline_nums_zhao: &[f64]) -> MisattributionMaterial {
        let zhao_stats = EntityStats {
            kills: Some(1.0),
            deaths: Some(11.0),
            assists: Some(5.0),
            kda: Some(0.55),
            gold: Some(9500.0),
            cs: Some(0.0),
            csm: Some(0.0),
            damage_share: Some(0.0),
            damage_taken_share: Some(0.0),
            gold_share: Some(0.0),
            kill_participation: Some(31.6),
            team_kills: Some(19.0),
        };
        let nan_stats = EntityStats {
            kills: Some(10.0),
            deaths: Some(3.0),
            assists: Some(9.0),
            kda: Some(6.33),
            gold: Some(15000.0),
            cs: Some(0.0),
            csm: Some(0.0),
            damage_share: Some(0.0),
            damage_taken_share: Some(0.0),
            gold_share: Some(0.0),
            kill_participation: Some(55.9),
            team_kills: Some(34.0),
        };
        let mut zhao_nums = zhao_stats.values();
        zhao_nums.extend([6.0, 19.0, 34.0, 40.0, 60500.0, 1.0]);
        zhao_nums.extend_from_slice(timeline_nums_zhao);
        let mut nan_nums = nan_stats.values();
        nan_nums.extend([19.0, 34.0, 19.0, 60.0, 69000.0, 2.0]);
        MisattributionMaterial {
            players: vec![
                EntityFacts {
                    participant_id: 2,
                    aliases: vec!["赵信".into(), "玩家2".into()],
                    stats: zhao_stats,
                    numbers: zhao_nums,
                },
                EntityFacts {
                    participant_id: 7,
                    aliases: vec!["男枪".into(), "玩家7".into()],
                    stats: nan_stats,
                    numbers: nan_nums,
                },
            ],
            subject_id: None,
        }
    }

    fn facts() -> MisattributionMaterial {
        facts_with(&[])
    }

    fn subject2() -> MisattributionMaterial {
        MisattributionMaterial {
            subject_id: Some(2),
            ..facts()
        }
    }

    #[test]
    fn should_drop_sentence_pinning_another_players_number() {
        assert_eq!(
            strip_misattributed_sentences(
                "- 赵信：被打穿了。对位男枪自己只有 9500 金币。",
                &facts()
            ),
            "- 赵信：被打穿了。"
        );
    }

    #[test]
    fn should_not_reassign_unnamed_clauses_referring_to_someone_else() {
        let md = "- 男枪：对面打野只有 9500 金币。";
        assert_eq!(strip_misattributed_sentences(md, &facts()), md);
    }

    #[test]
    fn should_keep_correct_attributions_team_totals_and_k_notation() {
        let md = "- 男枪：10 杀 3 死，经济 15k，队伍 34 杀碾压。";
        assert_eq!(strip_misattributed_sentences(md, &facts()), md);
    }

    #[test]
    fn should_skip_comparison_clauses() {
        let md = "- 赵信：KDA 0.55 对比男枪 6.33，被对位压制。";
        assert_eq!(strip_misattributed_sentences(md, &facts()), md);
    }

    #[test]
    fn should_use_bullet_head_as_subject_for_unnamed_clauses() {
        assert_eq!(
            strip_misattributed_sentences("- 赵信：经济 15000 全场最高。", &facts()),
            ""
        );
    }

    #[test]
    fn should_check_you_clauses_against_review_subject() {
        assert_eq!(
            strip_misattributed_sentences("你这局拿了 10 杀。你死了 11 次。", &subject2()),
            "你死了 11 次。"
        );
    }

    #[test]
    fn should_not_touch_numbers_belonging_to_nobody() {
        assert_eq!(
            strip_misattributed_sentences("- 男枪：伤害 99999。", &facts()),
            "- 男枪：伤害 99999。"
        );
    }

    #[test]
    fn should_not_treat_mid_paragraph_colon_as_bullet_head() {
        let md = "这局锅不在你。全队 19 杀还是输了，结论是男枪太强：10 杀 3 死。";
        assert_eq!(strip_misattributed_sentences(md, &subject2()), md);
    }

    #[test]
    fn should_attribute_stat_to_the_name_it_modifies() {
        assert_eq!(
            strip_misattributed_sentences("- 赵信：撞上 10 杀的男枪。", &facts()),
            "- 赵信：撞上 10 杀的男枪。"
        );
        assert_eq!(
            strip_misattributed_sentences("- 赵信：撞上 1 杀的男枪。", &facts()),
            ""
        );
    }

    #[test]
    fn should_skip_comparisons_and_positional_references() {
        let m = subject2();
        for md in [
            "KDA 0.55 对 6.33，10 杀对 1 杀。",
            "胜方打野 10 杀 3 死。",
            "你有 1 次击杀，他有 3 次死亡。",
        ] {
            assert_eq!(strip_misattributed_sentences(md, &m), md);
        }
        let md = "- 男枪：赵信和男枪分别 11 次死亡和 3 次死亡。";
        assert_eq!(strip_misattributed_sentences(md, &facts()), md);
    }

    #[test]
    fn should_not_read_number_from_its_middle() {
        let md = "全队 19 次击杀里他只沾了零头。";
        assert_eq!(strip_misattributed_sentences(md, &subject2()), md);
    }

    #[test]
    fn should_pass_through_without_players() {
        let empty = MisattributionMaterial {
            players: vec![],
            subject_id: None,
        };
        assert_eq!(
            strip_misattributed_sentences("- 男枪：9500。", &empty),
            "- 男枪：9500。"
        );
    }

    #[test]
    fn timeline_numbers_count_as_own_numbers() {
        let md = "- 赵信：3 次阵亡都在团灭后。";
        assert_eq!(strip_misattributed_sentences(md, &facts()), "");
        // 时间线【团队处境】：laneGoldDiff14 −1200、阵亡 11、队友先崩后阵亡 3（取绝对值）
        assert_eq!(
            strip_misattributed_sentences(md, &facts_with(&[1200.0, 11.0, 3.0])),
            md
        );
    }

    #[test]
    fn find_misattributions_reports_sentence_and_reason() {
        let hits = find_misattributions("- 赵信：被打穿了。对位男枪自己只有 9500 金币。", &facts());
        assert_eq!(
            hits,
            vec![(
                "对位男枪自己只有 9500 金币。".to_string(),
                "「9500 金币」写在 男枪 名下，实为 赵信 的 gold".to_string()
            )]
        );
    }

    #[test]
    fn mid_number_lookbehind_and_ten_thousand_suffix() {
        // 「1.5万金币」= 15000 是男枪的经济：写在赵信头上要剔除
        assert_eq!(
            strip_misattributed_sentences("- 赵信：经济 1.5万。", &facts()),
            ""
        );
        // 「经济 12.5%」回溯后命中 12（JS 行为），不是谁的经济，放过
        assert_eq!(
            strip_misattributed_sentences("- 赵信：经济 12.5%。", &facts()),
            "- 赵信：经济 12.5%。"
        );
    }

    #[test]
    fn build_entity_facts_reads_snapshot_and_timeline() {
        let a = crate::ai_review::prompt::fixtures::scoring_analysis(true, &Default::default());
        let facts = build_entity_facts(&a.snapshot, a.timeline.as_ref());
        assert_eq!(facts.len(), 10);
        let p1 = &a.snapshot.players[0];
        let f1 = &facts[0];
        assert_eq!(f1.participant_id, p1.participant_id);
        assert_eq!(f1.aliases, vec![p1.champion.clone(), p1.name.clone()]);
        assert_eq!(f1.stats.gold, Some(p1.gold as f64));
        assert_eq!(f1.stats.team_kills, Some(15.0)); // 蓝方 1..5 号击杀 1+2+3+4+5
        assert!(f1.numbers.contains(&((p1.kills + p1.assists) as f64)));
        let json = serde_json::to_value(&facts[0]).unwrap();
        assert!(json["stats"]["killParticipation"].is_number());
        assert!(json.get("participantId").is_some());
    }
}

#[cfg(test)]
mod perf_tests {
    use super::*;
    use std::time::Instant;

    fn material() -> MisattributionMaterial {
        let p = |pid: i64, alias: &str, gold: f64| EntityFacts {
            participant_id: pid,
            aliases: vec![alias.into()],
            stats: EntityStats {
                gold: Some(gold),
                ..Default::default()
            },
            numbers: vec![gold],
        };
        MisattributionMaterial {
            players: vec![p(2, "赵信", 9500.0), p(7, "男枪", 15000.0)],
            subject_id: None,
        }
    }

    #[test]
    fn long_whitespace_runs_stay_linear() {
        // 判线性看「输入放大 8 倍、耗时放大多少倍」：线性约 8 倍、二次方约 64 倍，门槛 24 两头都留足余量
        // 不用绝对耗时阈值——并行跑全量测试时机器负载会让单例偶发超时。
        let shapes: [fn(&str) -> String; 10] = [
            |w| format!("- 赵信：5{w}"),
            |w| format!("- 赵信：5{w}k{w}"),
            |w| format!("- 赵信：5{w}%{w}的{w}"),
            |w| format!("- 赵信：KDA{w}"),
            |w| format!("- 赵信：参团{w}仅{w}"),
            |w| format!("- 赵信：经济{w}5{w}"),
            |w| format!("- 赵信：全队{w}5{w}"),
            |w| format!("- 赵信：5{w}次{w}"),
            |w| format!("- 赵信：1 2 3 4 5 {}", w.replace(' ', "	")),
            |w| format!("- 赵信：{w}10 杀 {w}男枪"),
        ];
        let m = material();
        let best_of = |text: &str| {
            (0..5)
                .map(|_| {
                    let t = Instant::now();
                    let _ = strip_misattributed_sentences(text, &m);
                    t.elapsed().as_secs_f64()
                })
                .fold(f64::INFINITY, f64::min)
        };
        for shape in shapes {
            let small = best_of(&shape(&" ".repeat(1250)));
            let big = best_of(&shape(&" ".repeat(10000)));
            // 小输入太快（< 1ms）时比值不可靠，以 1ms 为下限
            let ratio = big / small.max(0.001);
            assert!(
                ratio < 24.0,
                "非线性：放大 8 倍耗时 {ratio:.1} 倍（{small:.4}s → {big:.4}s）"
            );
        }
    }
}
