//! # 证据接地与后处理（TS `matchDetail/postprocess.ts`、`misattribution.ts`、`critiqueTemplate.ts`）
//!
//! 全部是纯函数，流式中途的不完整 markdown 也安全。JS 正则语义的模拟见计划决定 10：
//! `\s` 用 [`JS_WS`]，`\d` 用 `[0-9]`，`.` 用 [`JS_DOT`]；回溯与前后断言交给 fancy-regex。

pub mod fallback;
pub mod misattribution;
pub mod postprocess;

use std::sync::LazyLock;

use fancy_regex::{Captures, Regex};

use crate::match_analysis::js::js_is_space;
pub use crate::match_analysis::timeline::extract_numbers;

/// JS 正则 `\s` 的字符集（不含方括号）：Unicode White_Space 去掉 U+0085、加上 U+FEFF
pub const JS_WS: &str = "\t\n\u{b}\u{c}\r \u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}";

/// JS 正则 `.`（无 s 标志）：不匹配四种行终止符
pub const JS_DOT: &str = "[^\n\r\u{2028}\u{2029}]";

/// 把 JS 写法的模式翻成 fancy-regex 模式：类外 `\s` → `[JS_WS]`、`\d` → `[0-9]`，类内展开为成员
///
/// 为什么要翻：fancy-regex 的 `\s` / `\d` 是 Unicode 感知的，JS 的 `\d` 只认 ASCII，
/// `\s` 含 U+FEFF 而不含 U+0085。
pub(crate) fn js_pattern(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len() + 64);
    let mut in_class = false;
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('s') if in_class => out.push_str(JS_WS),
                Some('s') => {
                    out.push('[');
                    out.push_str(JS_WS);
                    out.push(']');
                }
                Some('d') => out.push_str(if in_class { "0-9" } else { "[0-9]" }),
                Some(n) => {
                    out.push('\\');
                    out.push(n);
                }
                None => out.push('\\'),
            },
            '[' if !in_class => {
                in_class = true;
                out.push(c);
            }
            ']' if in_class => {
                in_class = false;
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

/// 回溯步数上限。fancy-regex 默认 1M，`[ \t]*\[…` 这类模式遇到上千个连续空白就会二次回溯超限
/// （1415 个空格即超），而 JS 没有上限。2 亿步可覆盖约 1 万个连续空白（约 5 千万步）。
/// 超限不 panic（release 为 panic=abort，会让整个 app 崩溃），按「无匹配」降级并告警。
pub(crate) const BACKTRACK_LIMIT: usize = 200_000_000;

/// 编译一个 JS 写法的模式；模式写死在源码里，编译失败即代码错误
pub(crate) fn js_re(pattern: &str) -> Regex {
    fancy_regex::RegexBuilder::new(&js_pattern(pattern))
        .backtrack_limit(BACKTRACK_LIMIT)
        .build()
        .unwrap_or_else(|e| panic!("正则 {pattern} 无效: {e}"))
}

/// 匹配出错（回溯超限）时只告警一次，且只记录模式、不记录文本（文本含玩家数据）
fn warn_regex_error(re: &Regex, e: &fancy_regex::Error) {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        log::warn!(
            "ai_review 正则匹配出错，按无匹配降级: pattern={} err={e}",
            re.as_str()
        );
    }
}

/// `re.test(s)`；回溯超限按不匹配并告警（JS 无此限制，只在极端病态输入上出现）
pub(crate) fn re_is_match(re: &Regex, s: &str) -> bool {
    match re.is_match(s) {
        Ok(b) => b,
        Err(e) => {
            warn_regex_error(re, &e);
            false
        }
    }
}

/// 从字节位置 `pos` 起找第一处匹配（后顾断言能看到 `pos` 之前的文本，同 JS `lastIndex`）；
/// 出错与无匹配区分开：`Err` 表示该起点之后的搜索被放弃（回溯超限）
fn re_try_at<'t>(
    re: &Regex,
    s: &'t str,
    pos: usize,
) -> Result<Option<Captures<'t>>, Box<fancy_regex::Error>> {
    if pos > s.len() {
        return Ok(None);
    }
    re.captures_from_pos(s, pos).map_err(Box::new)
}

/// 从字节位置 `pos` 起找第一处匹配；回溯超限按无匹配并告警
pub(crate) fn re_captures_at<'t>(re: &Regex, s: &'t str, pos: usize) -> Option<Captures<'t>> {
    match re_try_at(re, s, pos) {
        Ok(c) => c,
        Err(e) => {
            warn_regex_error(re, &e);
            None
        }
    }
}

/// JS `s.replace(/…/g, fn)`：自左向右、互不重叠；空匹配后前进一个字符。
///
/// 某起点回溯超限时不中止整个替换：该起点视为无匹配，从下一个字符继续找（后面的匹配仍会被替换，
/// 只有该起点上的那一处可能漏掉）。
pub(crate) fn re_replace_all(
    re: &Regex,
    s: &str,
    mut f: impl FnMut(&Captures) -> String,
) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last = 0;
    let mut pos = 0;
    loop {
        let caps = match re_try_at(re, s, pos) {
            Ok(Some(c)) => c,
            Ok(None) => break,
            Err(e) => {
                warn_regex_error(re, &e);
                match s.get(pos..).and_then(|t| t.chars().next()) {
                    Some(c) => {
                        pos += c.len_utf8();
                        continue;
                    }
                    None => break,
                }
            }
        };
        let m = caps.get(0).expect("整体匹配必在");
        out.push_str(&s[last..m.start()]);
        out.push_str(&f(&caps));
        last = m.end();
        pos = if m.end() > m.start() {
            m.end()
        } else {
            m.end() + s[m.end()..].chars().next().map_or(1, char::len_utf8)
        };
    }
    out.push_str(&s[last..]);
    out
}

/// 句末标点（TS `/(?<=[。!?;！？；])/`）
const SENTENCE_ENDS: [char; 7] = ['。', '!', '?', ';', '！', '？', '；'];

/// JS `s.split(/(?<=[。!?;！？；])/)`：每个句末标点之后切开，不产生空段；空串得 `[""]`
pub fn split_sentences(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, c) in s.char_indices() {
        let end = i + c.len_utf8();
        if SENTENCE_ENDS.contains(&c) && end < s.len() {
            out.push(&s[start..end]);
            start = end;
        }
    }
    out.push(&s[start..]);
    out
}

/// JS `/^(\s*[-*]\s+)([\s\S]*)$/`：列表项前缀与正文；不是列表项为 `None`
pub fn split_bullet(line: &str) -> Option<(&str, &str)> {
    let lead = line.len() - line.trim_start_matches(js_is_space).len();
    let rest = &line[lead..];
    let marker = rest.chars().next().filter(|c| *c == '-' || *c == '*')?;
    let after = &rest[marker.len_utf8()..];
    let spaces = after.len() - after.trim_start_matches(js_is_space).len();
    if spaces == 0 {
        return None;
    }
    let cut = lead + marker.len_utf8() + spaces;
    Some((&line[..cut], &line[cut..]))
}

/// 数字 token（TS `NUMBER_TOKEN = /\d[\d,]*(?:\.\d+)?/g`）
static NUMBER_TOKEN: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"[0-9][0-9,]*(?:\.[0-9]+)?").expect("NUMBER_TOKEN 是合法正则")
});

/// 文本中每个数字 token 的值（千分位去掉后 `parseFloat`），按出现顺序、不去重
pub fn number_tokens(s: &str) -> Vec<f64> {
    NUMBER_TOKEN
        .find_iter(s)
        .map(|m| {
            m.as_str()
                .replace(',', "")
                .parse::<f64>()
                .unwrap_or(f64::NAN)
        })
        .collect()
}

use crate::match_analysis::timeline::TimelineCard;
use misattribution::{strip_misattributed_sentences, MisattributionMaterial};
use postprocess::{
    dedupe_section_mentions, normalize_citations, repair_citations, resection_by_labels,
    strip_invalid_citations, strip_score_jargon, strip_ungrounded_sentences, SectionVerdict,
};

/// 一次复盘的清洗材料（TS `cleanReportMarkdown` 的选项）
///
/// - `verdicts`: 名册（仅整局复盘传，单人为空）
/// - `allowed`: 材料数字白名单（提示词里的全部数字）；空 = 不做数字接地
/// - `cards`: 模型可见的时间线卡片；空 = 无时间线，不处理引用
/// - `entities`: 玩家身份与指标；`None` = 不做张冠李戴过滤
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CleanContext {
    pub verdicts: Vec<SectionVerdict>,
    pub allowed: Vec<f64>,
    pub cards: Vec<TimelineCard>,
    pub entities: Option<MisattributionMaterial>,
}

/// 清洗模型输出（TS `renderAnalysisReport` 的清洗段，顺序不可改）：
/// 评分黑话 → 引用规整 / 修复 / 剔除无效引用 → 张冠李戴 → 材料外数字 → 章节重排 → 去重
///
/// # 示例
/// ```
/// use rank_analysis_lib::ai_review::grounding::{clean_report, CleanContext};
/// assert_eq!(clean_report("- 张三：总分 -0.2。补刀差 39。", &CleanContext::default()), "- 张三：补刀差 39。");
/// ```
pub fn clean_report(markdown: &str, ctx: &CleanContext) -> String {
    if markdown.is_empty() {
        return String::new();
    }
    let plain = strip_score_jargon(markdown);
    let cited = if ctx.cards.is_empty() {
        plain
    } else {
        let ids = ctx.cards.iter().map(|c| c.id.clone()).collect();
        strip_invalid_citations(
            &repair_citations(&normalize_citations(&plain), &ctx.cards),
            &ids,
        )
    };
    let attributed = match &ctx.entities {
        Some(m) => strip_misattributed_sentences(&cited, m),
        None => cited,
    };
    let grounded = if ctx.allowed.is_empty() {
        attributed
    } else {
        strip_ungrounded_sentences(&attributed, &ctx.allowed)
    };
    let sectioned = if ctx.verdicts.is_empty() {
        grounded
    } else {
        resection_by_labels(&grounded, &ctx.verdicts)
    };
    dedupe_section_mentions(&sectioned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_pattern_translates_s_and_d_inside_and_outside_classes() {
        // JS `\d` 只认 ASCII；Rust Unicode `\d` 会吃全角数字
        let re = js_re(r"\d+");
        assert!(!re_is_match(&re, "１２"));
        assert!(re_is_match(&re, "12"));
        // JS `\s` 含 U+FEFF、不含 U+0085
        assert!(re_is_match(&js_re(r"^\s$"), "\u{feff}"));
        assert!(!re_is_match(&js_re(r"^\s$"), "\u{85}"));
        assert!(re_is_match(&js_re(r"^[\s]$"), "\u{feff}"));
        assert!(!re_is_match(&js_re(r"^[^\s]$"), "\u{feff}"));
        assert!(re_is_match(&js_re(r"^[\d]+$"), "09"));
    }

    #[test]
    fn replace_all_advances_past_empty_matches_like_js() {
        let re = js_re(r"x*");
        // JS: "abc".replace(/x*/g, "-") === "-a-b-c-"
        assert_eq!(re_replace_all(&re, "abc", |_| "-".to_string()), "-a-b-c-");
        assert_eq!(re_replace_all(&re, "中", |_| "-".to_string()), "-中-");
    }

    #[test]
    fn split_bullet_follows_js_regex() {
        assert_eq!(split_bullet("- 甲"), Some(("- ", "甲")));
        assert_eq!(split_bullet("  *\u{3000}乙"), Some(("  *\u{3000}", "乙")));
        assert_eq!(split_bullet("-甲"), None);
        assert_eq!(split_bullet("甲"), None);
        assert_eq!(split_bullet("- "), Some(("- ", "")));
        // U+0085 不是 JS 空白
        assert_eq!(split_bullet("-\u{85}x"), None);
    }

    #[test]
    fn number_tokens_keep_duplicates_and_strip_thousands() {
        assert_eq!(
            number_tokens("3,045 与 3,045 和 1.78%"),
            vec![3045.0, 3045.0, 1.78]
        );
        assert!(number_tokens("无数字").is_empty());
    }

    use crate::match_analysis::timeline::{CardKind, TimelineCard};
    use misattribution::{EntityFacts, EntityStats, MisattributionMaterial};
    use postprocess::SectionVerdict;

    fn card(id: &str, text: &str) -> TimelineCard {
        TimelineCard {
            id: id.into(),
            kind: CardKind::Death,
            subjects: vec![],
            minute: 0.0,
            text: text.into(),
            numbers: vec![],
            weight: 0.0,
        }
    }

    fn gold_facts() -> MisattributionMaterial {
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
    fn clean_normalizes_and_repairs_citations_only_with_cards() {
        let ctx = CleanContext {
            cards: vec![card("D1", "1:34 死"), card("D2", "1:59 死")],
            ..Default::default()
        };
        // [ d1 ] → [D1] → 按时间修成 [D2]；[TS] 删掉，其后空格留下（同 TS BOGUS_TAG_INLINE 只吃前导空白）
        assert_eq!(
            clean_report("## 关键证据\n1:59 死了 [ d1 ]。[TS] 标记。", &ctx),
            "## 关键证据\n1:59 死了 [D2]。 标记。"
        );
        assert_eq!(
            clean_report("## 一句话定论\n保留 [TS] 原样。", &CleanContext::default()),
            "## 一句话定论\n保留 [TS] 原样。"
        );
    }

    #[test]
    fn clean_strips_unknown_citations_against_visible_set() {
        let ctx = CleanContext {
            cards: vec![card("T1", "18:00-20:00 经济转折"), card("D1", "D1 原文")],
            ..Default::default()
        };
        assert_eq!(
            clean_report("## 一句话定论\n蓝方赢在 [T1]。卡莎 [D2] 又送了。", &ctx),
            "## 一句话定论\n蓝方赢在 [T1]。"
        );
    }

    #[test]
    fn clean_grounds_numbers_only_when_material_given() {
        let md = "## 责任归因\n你 8 杀。14 次死亡。";
        let ctx = CleanContext {
            allowed: vec![8.0, 3.0, 18.0, 75.0],
            ..Default::default()
        };
        assert_eq!(clean_report(md, &ctx), "## 责任归因\n你 8 杀。");
        assert_eq!(clean_report(md, &CleanContext::default()), md);
    }

    #[test]
    fn clean_always_strips_score_jargon() {
        assert_eq!(
            clean_report(
                "- 张三：总分 -0.2（P30~P40）。补刀差 39。",
                &CleanContext::default()
            ),
            "- 张三：补刀差 39。"
        );
    }

    #[test]
    fn clean_strips_misattribution_and_keeps_citations() {
        let ctx = CleanContext {
            cards: vec![card("D1", "1:34 赵信 死于河道")],
            entities: Some(gold_facts()),
            ..Default::default()
        };
        let md = "## 关键证据\n\n- 赵信：1:34 被抓 [D1]。男枪只有 9500 金币。";
        assert_eq!(
            clean_report(md, &ctx),
            "## 关键证据\n\n- 赵信：1:34 被抓 [D1]。"
        );
    }

    #[test]
    fn clean_resections_then_dedupes() {
        let ctx = CleanContext {
            verdicts: vec![SectionVerdict {
                name: "甲#111".into(),
                label: "犯罪".into(),
            }],
            ..Default::default()
        };
        let md = "## 谁打得好\n- 甲#111：开团机器\n## 谁要背锅\n- 无";
        // 犯罪玩家先被遇到、搬进「谁要背锅」桶；原章节里认不出是谁的「- 无」后进桶；清空的「谁打得好」补空态文案
        assert_eq!(clean_report(md, &ctx), "## 谁打得好\n- 本局都是混子局，没人称得上扛把子\n## 谁要背锅\n- 甲#111：开团机器\n- 无");
        assert_eq!(clean_report("", &ctx), "");
    }

    #[test]
    fn js_pattern_expands_classes_inside_and_outside_brackets() {
        assert_eq!(js_pattern(r"a\d"), "a[0-9]");
        assert_eq!(js_pattern(r"[\d,]"), "[0-9,]");
        assert!(js_pattern(r"[^\s#]").starts_with("[^\t\n"));
        assert!(js_pattern(r"x\s*").starts_with("x[\t\n"));
        assert_eq!(js_pattern(r"\[\(\\"), r"\[\(\\");
    }

    #[test]
    fn split_bullet_matches_js_regex() {
        assert_eq!(split_bullet("- a"), Some(("- ", "a")));
        assert_eq!(split_bullet("  *  b c"), Some(("  *  ", "b c")));
        assert_eq!(split_bullet("-a"), None);
        assert_eq!(split_bullet("x - a"), None);
        assert_eq!(split_bullet("- - x"), Some(("- ", "- x")));
    }
}
