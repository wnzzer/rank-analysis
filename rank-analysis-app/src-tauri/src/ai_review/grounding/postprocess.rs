//! # AI 复盘 markdown 的确定性后处理（TS `matchDetail/postprocess.ts`）
//!
//! 章节去重 / 重排、数字接地、评分黑话、卡片引用规整 / 修复 / 剔除。纯函数，流式中间态安全。

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use fancy_regex::Regex;

use super::{
    js_re, number_tokens, re_captures_at, re_is_match, re_replace_all, split_bullet,
    split_sentences, JS_DOT,
};
use crate::match_analysis::js::{js_trim, u16_len};
use crate::match_analysis::timeline::TimelineCard;

/// 人物章节标题（出现顺序即保留优先级）
const PERSON_SECTIONS: [&str; 4] = ["谁打得好", "谁要背锅", "谁被打爆 / 甩锅", "谁被打爆"];

/// 三个人物桶（「谁被打爆」缩写归一到全名）
const BUCKETS: [&str; 3] = ["谁打得好", "谁要背锅", "谁被打爆 / 甩锅"];

/// label → 应归属的人物章节（正常 = 不上榜）
fn section_of_label(label: &str) -> Option<&'static str> {
    match label {
        "Carry" | "碾压" | "尽力" => Some("谁打得好"),
        "犯罪" | "缚地灵" => Some("谁要背锅"),
        "被爆" | "甩锅" | "被连累" => Some("谁被打爆 / 甩锅"),
        _ => None,
    }
}

/// 各人物章节被清空后的 canonical 空态文案（与 stage2 模板一致）
fn empty_filler(section: &str) -> &'static str {
    match section {
        "谁打得好" => "- 本局都是混子局，没人称得上扛把子",
        "谁要背锅" => "- 本局没人能甩锅，混战自有命数",
        _ => "- 无明显被针对者",
    }
}

/// 模板空态文案的识别片段
const FILLER_MARKERS: [&str; 4] = [
    "本局都是混子局",
    "没人能甩锅",
    "无明显被针对者",
    "混战自有命数",
];

/// `^##\s*(.+?)\s*$`
static HEADING: LazyLock<Regex> = LazyLock::new(|| js_re(&format!(r"^##\s*({JS_DOT}+?)\s*$")));

/// 玩家标识：名字#数字（TS `PLAYER_ID_PATTERN = /[^\s：:（(【\-#]+#\d{3,6}/`）
pub static PLAYER_ID_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| js_re(r"[^\s：:（(【\-#]+#\d{3,6}"));

/// 标题行的标题文字；非标题行为 `None`
fn heading(line: &str) -> Option<&str> {
    re_captures_at(&HEADING, line, 0).and_then(|c| c.get(1).map(|m| m.as_str()))
}

/// 供重排使用的最小 verdict 形状
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct SectionVerdict {
    pub name: String,
    pub label: String,
}

/// 按 label 把人物章节的条目确定性归位（TS `resectionByLabels`）。
///
/// label=正常 的条目移除；带 `名字#数字` 但不在名册的条目移除；认不出玩家的条目留在原章节；
/// 空章节补模板空态文案。
pub fn resection_by_labels(markdown: &str, verdicts: &[SectionVerdict]) -> String {
    if verdicts.is_empty() {
        return markdown.to_string();
    }
    // 名字长的优先匹配（长度按 UTF-16 码元，稳定排序，同 JS `sort`），防止短名是长名子串时张冠李戴
    let mut roster: Vec<&SectionVerdict> = verdicts.iter().collect();
    roster.sort_by_key(|v| std::cmp::Reverse(u16_len(&v.name)));

    let mut buckets: HashMap<&'static str, Vec<&str>> =
        BUCKETS.iter().map(|b| (*b, Vec::new())).collect();
    // (是否人物章节标记, 值)：标记的值是桶名，紧随其后的是标题行
    let mut structural: Vec<(bool, &str)> = Vec::new();
    let mut current: Option<&'static str> = None;

    for line in markdown.split('\n') {
        if let Some(title) = heading(line) {
            current = PERSON_SECTIONS
                .iter()
                .find(|s| title.starts_with(**s))
                .map(|s| {
                    if *s == "谁被打爆" {
                        "谁被打爆 / 甩锅"
                    } else {
                        *s
                    }
                });
            if let Some(c) = current {
                structural.push((true, c));
            }
            structural.push((false, line));
            continue;
        }
        let Some(cur) = current else {
            structural.push((false, line));
            continue;
        };
        if FILLER_MARKERS.iter().any(|m| line.contains(m)) {
            continue;
        }
        let hit = roster.iter().find(|v| {
            let short = v.name.split('#').next().unwrap_or("");
            line.contains(v.name.as_str()) || line.contains(short)
        });
        match hit {
            None => {
                // 带玩家标识却不在名册 = 给没出 verdict 的人定了性，丢弃；认不出是谁的留在原章节
                if re_is_match(&PLAYER_ID_PATTERN, line) {
                    continue;
                }
                if !js_trim(line).is_empty() {
                    buckets.get_mut(cur).expect("桶已建").push(line);
                }
            }
            Some(v) => {
                if let Some(target) = section_of_label(&v.label) {
                    buckets.get_mut(target).expect("桶已建").push(line);
                }
            }
        }
    }

    let mut rebuilt: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < structural.len() {
        let (is_section, value) = structural[i];
        if !is_section {
            rebuilt.push(value);
            i += 1;
            continue;
        }
        if let Some((false, heading_line)) = structural.get(i + 1) {
            rebuilt.push(heading_line);
            i += 1;
        }
        let bucket = &buckets[value];
        if bucket.is_empty() {
            rebuilt.push(empty_filler(value));
        } else {
            rebuilt.extend(bucket.iter().copied());
        }
        i += 1;
    }
    rebuilt.join("\n")
}

/// 同一玩家（按 `名字#数字`）在人物章节里只保留首次出现的条目（TS `dedupeSectionMentions`）
pub fn dedupe_section_mentions(markdown: &str) -> String {
    let mut seen: HashSet<String> = HashSet::new();
    let mut in_person = false;
    let mut out: Vec<&str> = Vec::new();
    for line in markdown.split('\n') {
        if let Some(title) = heading(line) {
            in_person = PERSON_SECTIONS.iter().any(|s| title.starts_with(s));
            out.push(line);
            continue;
        }
        if in_person {
            if let Some(m) = re_captures_at(&PLAYER_ID_PATTERN, line, 0).and_then(|c| c.get(0)) {
                if !seen.insert(m.as_str().to_string()) {
                    continue;
                }
            }
        }
        out.push(line);
    }
    out.join("\n")
}

/// 剔除含材料外数字的句子（TS `stripUngroundedSentences`）。`allowed` 为空不过滤；容差 0.05
pub fn strip_ungrounded_sentences(markdown: &str, allowed: &[f64]) -> String {
    if markdown.is_empty() || allowed.is_empty() {
        return markdown.to_string();
    }
    let grounded = |t: f64| allowed.iter().any(|s| (s - t).abs() <= 0.05);
    let mut out: Vec<String> = Vec::new();
    for line in markdown.split('\n') {
        let trimmed = js_trim(line);
        if trimmed.is_empty() || trimmed.starts_with('#') {
            out.push(line.to_string());
            continue;
        }
        let (prefix, content) = split_bullet(line).unwrap_or(("", line));
        let kept: String = split_sentences(content)
            .into_iter()
            .filter(|s| number_tokens(s).into_iter().all(grounded))
            .collect();
        let joined = js_trim(&kept);
        if joined.is_empty() {
            continue;
        }
        out.push(format!("{prefix}{joined}"));
    }
    out.join("\n")
}

/// 评分黑话（TS `SCORE_JARGON`）。`/z\s*值/i` 的 `i` 在 JS 里只影响 ASCII 的 z，写成 `[zZ]`
static SCORE_JARGON: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"(?<![A-Za-z])P\d0(?!\d)",
        r"分位(?![置移])",
        r"标准差",
        r"[zZ]\s*值",
        r"总分\s*[-+−]?\d",
        r"(对线|团战|死亡质量|发育|资源|视野|职责)\s*[-+−]\d+(\.\d+)?",
    ]
    .iter()
    .map(|p| js_re(p))
    .collect()
});

/// 句子是否含评分黑话（渲染兜底与评测指标共用）
pub fn is_score_jargon(sentence: &str) -> bool {
    SCORE_JARGON.iter().any(|re| re_is_match(re, sentence))
}

/// 列表项开头的「名字：」（TS `ITEM_HEAD = /^[^：:。！？；!?;]{1,40}[：:]/`，长度按 UTF-16 码元）
fn item_head(content: &str) -> &str {
    for (i, c) in content.char_indices() {
        match c {
            '：' | ':' => {
                let n = u16_len(&content[..i]);
                return if (1..=40).contains(&n) {
                    &content[..i + c.len_utf8()]
                } else {
                    ""
                };
            }
            '。' | '！' | '？' | '；' | '!' | '?' | ';' => return "",
            _ => {}
        }
    }
    ""
}

/// 剔除含评分黑话的句子（TS `stripScoreJargon`）：保留列表项「名字：」，整条清空则删行，标题不动
pub fn strip_score_jargon(markdown: &str) -> String {
    if markdown.is_empty() {
        return String::new();
    }
    let mut out: Vec<String> = Vec::new();
    for line in markdown.split('\n') {
        let trimmed = js_trim(line);
        if trimmed.is_empty() || trimmed.starts_with('#') || !is_score_jargon(line) {
            out.push(line.to_string());
            continue;
        }
        let (prefix, content) = split_bullet(line).unwrap_or(("", line));
        let head = item_head(content);
        let body = &content[head.len()..];
        let kept: String = split_sentences(body)
            .into_iter()
            .filter(|s| !is_score_jargon(s))
            .collect();
        let kept = js_trim(&kept);
        if kept.is_empty() && !js_trim(body).is_empty() {
            continue;
        }
        out.push(format!("{prefix}{head}{kept}"));
    }
    out.join("\n")
}

/// 卡片引用（TS `CITATION_TOKEN = /\[([LDISVFT]\d+)\]/g`）
static CITATION_TOKEN: LazyLock<Regex> = LazyLock::new(|| js_re(r"\[([LDISVFT]\d+)\]"));
/// 带空格 / 小写的卡片引用（TS `LOOSE_CITATION`）
static LOOSE_CITATION: LazyLock<Regex> = LazyLock::new(|| js_re(r"\[\s*([A-Za-z])(\d+)\s*\]"));
/// 行首的纯字母标记（TS `BOGUS_TAG_LINE_START`，`m` 标志：行首还包括 `\r` / U+2028 / U+2029 之后）
static BOGUS_TAG_LINE_START: LazyLock<Regex> = LazyLock::new(|| {
    js_re("(?m)(?:^|(?<=[\r\u{2028}\u{2029}]))([ \t]*)\\[\\s*[A-Za-z]{1,4}\\s*\\](?!\\()[ \t]*")
});
/// 纯字母标记本体（TS `BOGUS_TAG_INLINE` 去掉前导 `[ \t]*`）
static BOGUS_TAG_ONLY: LazyLock<Regex> = LazyLock::new(|| js_re(r"\[\s*[A-Za-z]{1,4}\s*\](?!\()"));

/// TS `s.replace(/[ \t]*\[\s*[A-Za-z]{1,4}\s*\](?!\()/g, '')` 的线性实现。
///
/// 为什么手写：带前导 `[ \t]*` 的原式在每个起点都先吃满空白再失败，连续 N 个空白是 O(N²) 回溯；
/// 而本函数每收到一个 chunk 都要对累积全文重跑。等价性：JS 取最左起点，该起点必在「最左的标记本体」
/// 之前紧邻的那段 `[ \t]` 的开头，但不会越过上一次匹配的结尾（`lastIndex`）；标记本体后面的
/// `(?!\()` 已含在本体模式里，之后从标记结尾继续。
fn remove_inline_bogus_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last = 0; // 上一次匹配的结尾，也是下一次搜索的起点
    while let Some(caps) = re_captures_at(&BOGUS_TAG_ONLY, s, last) {
        let m = caps.get(0).expect("整体匹配必在");
        // 向前吃掉紧邻的空格 / 制表符，下界是 last
        let ws = s[last..m.start()]
            .bytes()
            .rev()
            .take_while(|b| *b == b' ' || *b == b'\t')
            .count();
        out.push_str(&s[last..m.start() - ws]);
        last = m.end();
    }
    out.push_str(&s[last..]);
    out
}

/// 纯字母标记的个数（TS `output.match(BOGUS_TAG)?.length`，`BOGUS_TAG = /\[\s*[A-Za-z]{1,4}\s*\](?!\()/g`）。
/// 评测指标「伪标签」按模型原文统计。每次匹配至少 3 个字符，不会原地打转；模式只在 `[` 处起匹配，长空白线性。
///
/// # 示例
/// ```
/// use rank_analysis_lib::ai_review::grounding::postprocess::bogus_tag_count;
/// assert_eq!(bogus_tag_count("a [TS] b [ ts ] c [D2] [链接](x) [ab](y)"), 2);
/// ```
pub fn bogus_tag_count(s: &str) -> usize {
    let mut n = 0;
    let mut pos = 0;
    while let Some(c) = re_captures_at(&BOGUS_TAG_ONLY, s, pos) {
        n += 1;
        pos = c.get(0).expect("整体匹配必在").end();
    }
    n
}

/// 规整卡片引用：`[ I4 ]` / `[i4]` → `[I4]`；删除发明的纯字母标记并收拢空格（TS `normalizeCitations`）
pub fn normalize_citations(markdown: &str) -> String {
    if markdown.is_empty() {
        return String::new();
    }
    let loose = re_replace_all(&LOOSE_CITATION, markdown, |c| {
        let letter = c.get(1).map_or("", |m| m.as_str()).to_uppercase();
        let digits = c.get(2).map_or("", |m| m.as_str());
        if "LDISVFT".contains(letter.as_str()) {
            format!("[{letter}{digits}]")
        } else {
            c.get(0).map_or(String::new(), |m| m.as_str().to_string())
        }
    });
    let start = re_replace_all(&BOGUS_TAG_LINE_START, &loose, |c| {
        c.get(1).map_or(String::new(), |m| m.as_str().to_string())
    });
    remove_inline_bogus_tags(&start)
}

/// 句内 `mm:ss`（TS `TIME_TOKEN = /\b\d{1,2}:\d{2}\b/g`，ASCII 词边界）
pub fn time_tokens(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let word = |i: usize| {
        b.get(i)
            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
    };
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    let mut out = Vec::new();
    let mut p = 0;
    while p < b.len() {
        if digit(p) && (p == 0 || !word(p - 1)) {
            // \d{1,2} 贪婪：先试两位再试一位
            let found = [2usize, 1].into_iter().find_map(|w| {
                let colon = p + w;
                let ok = (0..w).all(|k| digit(p + k))
                    && b.get(colon) == Some(&b':')
                    && digit(colon + 1)
                    && digit(colon + 2)
                    && !word(colon + 3);
                ok.then_some(colon + 3)
            });
            if let Some(end) = found {
                out.push(&s[p..end]);
                p = end;
                continue;
            }
        }
        p += s[p..].chars().next().map_or(1, char::len_utf8);
    }
    out
}

/// 一条引用及其所辖文本段（TS `CitationSegment`）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitationSegment<'a> {
    pub id: &'a str,
    /// `[ID]` 在句中的起始**字节**下标。TS 是 UTF-16 码元下标；二者只在本模块内部切片时一致使用，
    /// 对拍或跨语言传递下标前必须换算（Minor 3，Task 8 对拍不比较该字段）
    pub index: usize,
    /// `[ID]` 起到下一个引用前；首个引用之前的文字并入第一段
    pub segment: &'a str,
}

/// 把一句话按引用切段（TS `citationSegments`）
pub fn citation_segments(sentence: &str) -> Vec<CitationSegment<'_>> {
    let mut hits: Vec<(&str, usize)> = Vec::new();
    let mut pos = 0;
    while let Some(c) = re_captures_at(&CITATION_TOKEN, sentence, pos) {
        let m = c.get(0).expect("整体匹配必在");
        hits.push((c.get(1).expect("编号").as_str(), m.start()));
        pos = m.end();
    }
    hits.iter()
        .enumerate()
        .map(|(i, (id, index))| {
            let start = if i == 0 { 0 } else { *index };
            let end = hits.get(i + 1).map_or(sentence.len(), |h| h.1);
            CitationSegment {
                id,
                index: *index,
                segment: &sentence[start..end],
            }
        })
        .collect()
}

/// 确定性引用修复（TS `repairCitations`）：所辖段的时间不在被引卡片里时，按时间改指向（唯一候选，
/// 优先同前缀字母）或摘掉角标
pub fn repair_citations(markdown: &str, cards: &[TimelineCard]) -> String {
    if markdown.is_empty() || cards.is_empty() {
        return markdown.to_string();
    }
    let by_id: HashMap<&str, &str> = cards
        .iter()
        .map(|c| (c.id.as_str(), c.text.as_str()))
        .collect();
    markdown
        .split('\n')
        .map(|line| {
            let t = js_trim(line);
            if t.is_empty() || t.starts_with('#') {
                return line.to_string();
            }
            split_sentences(line)
                .into_iter()
                .map(|s| repair_sentence(s, cards, &by_id))
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn repair_sentence(sentence: &str, cards: &[TimelineCard], by_id: &HashMap<&str, &str>) -> String {
    let mut edits: Vec<(usize, usize, Option<String>)> = Vec::new();
    for seg in citation_segments(sentence) {
        let Some(text) = by_id.get(seg.id) else {
            continue;
        };
        let times = time_tokens(seg.segment);
        if times.is_empty() || times.iter().all(|t| text.contains(t)) {
            continue;
        }
        let all: Vec<&TimelineCard> = cards
            .iter()
            .filter(|c| times.iter().all(|t| c.text.contains(t)))
            .collect();
        let first = seg.id.chars().next();
        let same: Vec<&TimelineCard> = all
            .iter()
            .copied()
            .filter(|c| c.id.chars().next() == first)
            .collect();
        let pool = if same.is_empty() { all } else { same };
        let replacement = (pool.len() == 1).then(|| format!("[{}]", pool[0].id));
        edits.push((seg.index, seg.id.len() + 2, replacement));
    }
    let mut result = sentence.to_string();
    // 从后往前改，前面的下标不受影响
    for (index, length, replacement) in edits.into_iter().rev() {
        let mut start = index;
        let mut end = index + length;
        if replacement.is_none() && start > 0 && result.as_bytes()[start - 1] == b' ' {
            // 摘掉角标后收拢空格：前后都是空格删后一个；后面是标点或句尾则删前一个
            match result[end..].chars().next() {
                Some(' ') => end += 1,
                None => start -= 1,
                Some(c) if "，。,.!?;！？；、：:)）".contains(c) => start -= 1,
                Some(_) => {}
            }
        }
        result.replace_range(start..end, replacement.as_deref().unwrap_or(""));
    }
    result
}

/// 剔除引用了不存在卡片的句子（TS `stripInvalidCitations`）；`valid_ids` 为空不过滤
pub fn strip_invalid_citations(markdown: &str, valid_ids: &HashSet<String>) -> String {
    if markdown.is_empty() || valid_ids.is_empty() {
        return markdown.to_string();
    }
    let mut out: Vec<String> = Vec::new();
    for line in markdown.split('\n') {
        let t = js_trim(line);
        if t.is_empty() || t.starts_with('#') {
            out.push(line.to_string());
            continue;
        }
        let (prefix, content) = split_bullet(line).unwrap_or(("", line));
        let kept: String = split_sentences(content)
            .into_iter()
            .filter(|s| {
                citation_segments(s)
                    .iter()
                    .all(|seg| valid_ids.contains(seg.id))
            })
            .collect();
        let joined = js_trim(&kept);
        if !joined.is_empty() {
            out.push(format!("{prefix}{joined}"));
        }
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_review::grounding::extract_numbers;
    use crate::match_analysis::timeline::{CardKind, TimelineCard};

    fn sv(name: &str, label: &str) -> SectionVerdict {
        SectionVerdict {
            name: name.to_string(),
            label: label.to_string(),
        }
    }

    fn card(id: &str, text: &str) -> TimelineCard {
        TimelineCard {
            id: id.to_string(),
            kind: CardKind::Death,
            subjects: vec![],
            minute: 0.0,
            text: text.to_string(),
            numbers: vec![],
            weight: 0.0,
        }
    }

    /// TS `out.split(marker)[1].split('## ')[0]`
    fn section<'a>(md: &'a str, marker: &str) -> &'a str {
        md.split(marker)
            .nth(1)
            .unwrap_or("")
            .split("## ")
            .next()
            .unwrap_or("")
    }

    // ── normalizeCitations ──

    #[test]
    fn normalize_trims_inner_spaces_and_uppercases_prefix() {
        assert_eq!(
            normalize_citations("他送了 [ I4 ]，又死 [d12]。"),
            "他送了 [I4]，又死 [D12]。"
        );
    }

    #[test]
    fn normalize_removes_letter_only_tags_and_collapses_space() {
        assert_eq!(
            normalize_citations("你 [TS] 补刀 [ ts ] 落后。"),
            "你 补刀 落后。"
        );
        assert_eq!(normalize_citations("- [TS] 开头条目"), "- 开头条目");
        assert_eq!(normalize_citations("[TS] 行首"), "行首");
    }

    #[test]
    fn normalize_leaves_valid_ids_links_and_long_words() {
        let s = "[D4] 见 [X9] 与 [链接](http://a.b) 和 [abcde] 以及 [ab](http://c.d)";
        assert_eq!(normalize_citations(s), s);
    }

    #[test]
    fn normalize_is_noop_without_brackets() {
        assert_eq!(normalize_citations("普通文本 14:32"), "普通文本 14:32");
    }

    #[test]
    fn normalize_treats_cr_and_line_separator_as_line_start() {
        assert_eq!(normalize_citations("a\r  [TS] b"), "a\r  b");
        assert_eq!(normalize_citations("a\u{2028}[TS] b"), "a\u{2028}b");
    }

    // ── 回溯上限（fancy-regex 默认 1M，长空白会让 `[ \t]*\[…` 超限；JS 无上限）──

    #[test]
    fn normalize_survives_long_whitespace_runs_like_js() {
        for ws in [" ", "\t"] {
            for n in [1415, 10_000] {
                let lead = ws.repeat(n);
                let start = std::time::Instant::now();
                let out = normalize_citations(&format!("{lead}x [TS] y"));
                eprintln!("{n} x {ws:?}: {:?}", start.elapsed());
                // JS: BOGUS_TAG_INLINE 吃掉标签及其前导空白，得到 `lead + "x" + " y"`
                assert_eq!(out, format!("{lead}x y"));
            }
        }
    }

    #[test]
    fn normalize_inline_tag_removal_matches_js_leftmost_semantics() {
        // 期望值按原 JS 正则 /[ \t]*\[\s*[A-Za-z]{1,4}\s*\](?!\()/g 推导
        // 相邻标记：[D1] 含数字不是纯字母标记，保留；[TS] 连同前导空格被吃
        assert_eq!(normalize_citations("x [TS][D1] y"), "x[D1] y");
        // 两个纯字母标记紧挨：第二个前面没有空白可吃（不越过上一次匹配结尾）
        assert_eq!(normalize_citations("x [TS][ab] y"), "x y");
        // 行首标记（行首规则连同标记后的空白一起吃）
        assert_eq!(normalize_citations("a\n[TS] b"), "a\nb");
        assert_eq!(normalize_citations("a\n  [TS]  b"), "a\n  b");
        // 制表符 + 空格混合的前导空白整段被吃
        assert_eq!(normalize_citations("x\t \t [TS] y"), "x y");
        // 两个标记只隔空格：各自吃掉自己前面的空白
        assert_eq!(normalize_citations("x [TS]  [ab] y"), "x y");
        // 紧跟在上一次替换（loose 规整）之后
        assert_eq!(normalize_citations("a [ I4 ] [TS] b"), "a [I4] b");
        // Markdown 链接与前导空白不动
        assert_eq!(normalize_citations("x  [ab](u) y"), "x  [ab](u) y");
        // 非空白字符（换行）不被前导吃掉
        assert_eq!(normalize_citations("x \n[TS] y"), "x \ny");
    }

    #[test]
    fn normalize_later_tags_still_removed_after_long_whitespace_run() {
        let lead = " ".repeat(10_000);
        let out = normalize_citations(&format!("{lead}x [TS] y\n第二行 [ ab ] z [d3]"));
        assert_eq!(out, format!("{lead}x y\n第二行 z [D3]"));
    }

    #[test]
    fn replace_all_continues_past_an_erroring_start_position() {
        // 上限压到极低时某些起点会出错；出错的起点被跳过，后面的匹配仍替换（不整体中止）
        let re = fancy_regex::RegexBuilder::new(&crate::ai_review::grounding::js_pattern(
            r"[ \t]*\[\s*[A-Za-z]{1,4}\s*\](?!\()",
        ))
        .backtrack_limit(50)
        .build()
        .unwrap();
        let s = format!("{}x [TS] y [ab] z", " ".repeat(200));
        let out = crate::ai_review::grounding::re_replace_all(&re, &s, |_| String::new());
        assert!(!out.contains("[ab]"), "{out}");
    }

    // ── resectionByLabels ──

    fn roster() -> Vec<SectionVerdict> {
        vec![
            sv("甲甲#111", "尽力"),
            sv("乙乙#222", "缚地灵"),
            sv("丙丙#333", "被爆"),
            sv("丁丁#444", "正常"),
        ]
    }

    #[test]
    fn resection_moves_entries_back_to_label_section() {
        let md = [
            "## 一句话定论",
            "定论。",
            "## 谁打得好",
            "- 甲甲#111：真核 — 10杀",
            "- 乙乙#222：开团机器 — 74%参团",
            "## 谁要背锅",
            "- 丙丙#333：被打成筛子 — 13死",
            "## 谁被打爆 / 甩锅",
            "- 无明显被针对者",
            "## 关键证据",
            "- 数字",
        ]
        .join("\n");
        let out = resection_by_labels(&md, &roster());
        let effort = section(&out, "## 谁打得好");
        let blame = section(&out, "## 谁要背锅");
        let crushed = section(&out, "## 谁被打爆");
        assert!(effort.contains("甲甲#111") && !effort.contains("乙乙#222"));
        assert!(blame.contains("乙乙#222") && !blame.contains("丙丙#333"));
        assert!(crushed.contains("丙丙#333"));
    }

    #[test]
    fn resection_drops_normal_label_entries() {
        let md = [
            "## 谁要背锅",
            "- 丁丁#444：队伍仍输,属于被连累 — 8.2%伤害",
            "## 关键证据",
            "- x",
        ]
        .join("\n");
        assert!(!resection_by_labels(&md, &roster()).contains("丁丁#444"));
    }

    #[test]
    fn resection_fills_emptied_section_with_canonical_filler() {
        let md = ["## 谁打得好", "- 乙乙#222：开团机器", "## 关键证据", "- x"].join("\n");
        let out = resection_by_labels(&md, &roster());
        let effort = section(&out, "## 谁打得好");
        assert!(!effort.trim().is_empty());
        assert!(!effort.contains("乙乙#222"));
    }

    #[test]
    fn resection_drops_rosterless_tagged_player_but_keeps_evidence() {
        let md = [
            "## 谁要背锅",
            "- 路人#999：送人头打卡",
            "## 关键证据",
            "- 路人#999 死亡 14",
        ]
        .join("\n");
        let out = resection_by_labels(&md, &roster());
        assert!(out.contains("## 谁要背锅\n- 本局没人能甩锅"));
        assert!(out.contains("- 路人#999 死亡 14"));
    }

    #[test]
    fn resection_keeps_untagged_unknown_entries_and_passes_through_without_verdicts() {
        let md = [
            "## 谁打得好",
            "- 某位路人：不在名册",
            "## 关键证据",
            "- 数字1",
        ]
        .join("\n");
        assert!(resection_by_labels(&md, &roster()).contains("某位路人"));
        assert_eq!(resection_by_labels(&md, &[]), md);
    }

    #[test]
    fn resection_is_safe_on_partial_markdown() {
        let _ = resection_by_labels("## 谁尽", &roster());
    }

    // ── dedupeSectionMentions ──

    #[test]
    fn dedupe_keeps_first_entry_of_same_player() {
        let md = [
            "## 谁要背锅",
            "- 木阿头#46714：工具人 — 13次死亡",
            "",
            "## 谁被打爆 / 甩锅",
            "- 木阿头#46714（被爆）：13次倒地 — 15.7%经济",
            "- 花前月下#21553（被连累）：8杀 — 13.7%伤害",
        ]
        .join("\n");
        let out = dedupe_section_mentions(&md);
        assert!(out.contains("工具人"));
        assert!(!out.contains("13次倒地"));
        assert!(out.contains("花前月下#21553"));
    }

    #[test]
    fn dedupe_ignores_evidence_section() {
        let md = [
            "## 谁打得好",
            "- 阿狸玩家#12345：carry — 30%伤害",
            "",
            "## 关键证据",
            "- 阿狸玩家#12345 伤害占比30%全场最高",
        ]
        .join("\n");
        assert!(dedupe_section_mentions(&md).contains("伤害占比30%全场最高"));
    }

    #[test]
    fn dedupe_passes_through_without_duplicates_and_on_partial_input() {
        let md = [
            "## 谁打得好",
            "- 甲#1111：好 — 1",
            "## 谁要背锅",
            "- 乙#2222：差 — 2",
        ]
        .join("\n");
        assert_eq!(dedupe_section_mentions(&md), md);
        let _ = dedupe_section_mentions("## 谁尽");
        assert_eq!(dedupe_section_mentions(""), "");
    }

    // ── stripUngroundedSentences / extractNumbers ──

    fn allowed() -> Vec<f64> {
        vec![8.0, 3.0, 18.0, 75.0, 930.5, 21.0, 15.1, 23.9, 20.9, 1.78]
    }

    #[test]
    fn ungrounded_keeps_fully_grounded_sentences() {
        let md = ["## 对位对比", "- KDA:8 vs 1.78,你把对面当提款机。"].join("\n");
        assert_eq!(strip_ungrounded_sentences(&md, &allowed()), md);
    }

    #[test]
    fn ungrounded_drops_only_fabricated_sentences() {
        let md = [
            "## 责任归因",
            "你没拖后腿。数字上是负资产——14次死亡、参团率25%。但也没扛起大旗。",
        ]
        .join("\n");
        let out = strip_ungrounded_sentences(&md, &allowed());
        assert!(!out.contains("14次死亡") && !out.contains("25%"));
        assert!(out.contains("你没拖后腿。") && out.contains("但也没扛起大旗。"));
    }

    #[test]
    fn ungrounded_drops_bullet_left_empty() {
        let md = [
            "## 数据面板解读",
            "- 18次助攻,场均2.4次助攻,天花板。",
            "- 参团率75%没得黑。",
        ]
        .join("\n");
        let out = strip_ungrounded_sentences(&md, &allowed());
        assert!(!out.contains("2.4"));
        assert!(out.contains("参团率75%没得黑。"));
    }

    #[test]
    fn ungrounded_leaves_headings_blank_and_numberless_lines() {
        let md = ["## 一句话定档", "", "打野位的人形复活甲。"].join("\n");
        assert_eq!(strip_ungrounded_sentences(&md, &allowed()), md);
    }

    #[test]
    fn ungrounded_normalizes_thousands_separators() {
        assert_eq!(
            strip_ungrounded_sentences("被压3,045经济。", &[3045.0]),
            "被压3,045经济。"
        );
    }

    #[test]
    fn ungrounded_is_noop_without_material_and_safe_on_partial() {
        assert_eq!(
            strip_ungrounded_sentences("- 14次死亡。", &[]),
            "- 14次死亡。"
        );
        let _ = strip_ungrounded_sentences("## 责任", &allowed());
        assert_eq!(strip_ungrounded_sentences("", &allowed()), "");
    }

    #[test]
    fn extract_numbers_handles_decimals_thousands_and_dedup() {
        let s = extract_numbers("kda 1.78, dpm 930.5, gold 3,045, kp 75% 75%");
        for n in [1.78, 930.5, 3045.0, 75.0] {
            assert!(s.contains(&n), "{n}");
        }
        assert_eq!(s.iter().filter(|x| **x == 75.0).count(), 1);
    }

    // ── repairCitations ──

    fn cards() -> Vec<TimelineCard> {
        vec![
            card("D1", "1:34 卡莎(玩家4) 死于下半河道"),
            card("D2", "1:59 卡莎(玩家4) 死于上半河道"),
            card("F1", "20:10 大龙坑团战"),
            card("F2", "20:10 另一场大龙坑团战"),
            card("T1", "18:00-20:00 经济转折"),
        ]
    }

    #[test]
    fn repair_swaps_id_when_one_card_matches_time() {
        assert_eq!(
            repair_citations("1:59 卡莎死于河道 [D1]。", &cards()),
            "1:59 卡莎死于河道 [D2]。"
        );
    }

    #[test]
    fn repair_removes_ambiguous_citation_and_space() {
        assert_eq!(
            repair_citations("20:10 大龙团战 [D1] 输了。", &cards()),
            "20:10 大龙团战 输了。"
        );
    }

    #[test]
    fn repair_removes_citation_when_no_card_has_time() {
        assert_eq!(
            repair_citations("9:99 的事 [D1]。", &cards()),
            "9:99 的事。"
        );
    }

    #[test]
    fn repair_leaves_timeless_correct_and_unknown() {
        let s = "他送得很凶 [D1]。1:34 死了 [D1]。1:59 死了 [D9]。";
        assert_eq!(repair_citations(s, &cards()), s);
    }

    #[test]
    fn repair_handles_each_citation_segment() {
        assert_eq!(
            repair_citations("1:34 死 [D2]，随后 [F1] 20:10 团战。", &cards()),
            "1:34 死 [D1]，随后 [F1] 20:10 团战。"
        );
    }

    #[test]
    fn repair_prefers_same_prefix_letter() {
        let cs = vec![
            card("D1", "1:34 死亡"),
            card("D2", "5:00 死亡"),
            card("I3", "5:00 出装"),
        ];
        assert_eq!(
            repair_citations("5:00 死了 [D1]。", &cs),
            "5:00 死了 [D2]。"
        );
    }

    #[test]
    fn repair_is_safe_on_partial_and_empty() {
        assert_eq!(repair_citations("1:59 死了 [D", &cards()), "1:59 死了 [D");
        assert_eq!(repair_citations("", &cards()), "");
        assert_eq!(repair_citations("1:59 [D1]", &[]), "1:59 [D1]");
    }

    // ── stripScoreJargon ──

    #[test]
    fn jargon_detects_percentiles_sd_z_totals_and_signed_parts() {
        for s in [
            "总分-0.2（P30~P40），对线-1.9。",
            "处于 P30 水平。",
            "他排在大盘第 30 分位。",
            "高出 1.2 个标准差。",
            "z 值只有 0.3。",
            "z值偏低。",
            "总分 +0.4 撑场。",
            "对线 -1.9 被压穿。",
            "团战+1.1 打得好。",
            "死亡质量 -1.5 送得多。",
            "视野 −0.8 一片黑。",
            "Z 值偏低。",
        ] {
            assert!(is_score_jargon(s), "{s}");
        }
    }

    #[test]
    fn jargon_spares_normal_sentences() {
        for s in [
            "14 分钟补刀差 39。",
            "对线落后 1209 经济。",
            "参团率 48.5%，团战 0 换 4。",
            "[D3] 14:32 被单杀，不分位置都该少送。",
            "对线大幅落后同位置同英雄的平均水平。",
            "P3 和 P5 的位置都缺席。",
            "大约处于同位置玩家的后 35%。",
            "XP30 不算",
        ] {
            assert!(!is_score_jargon(s), "{s}");
        }
    }

    #[test]
    fn jargon_strip_keeps_head_and_other_sentences() {
        let md = [
            "## 一句话定论",
            "- 张三：总分-0.2（P30~P40）。对线落后 1209 经济，被压穿。",
            "- 李四：对线 -1.9。",
            "- 王五：参团率 48.5%。",
        ]
        .join("\n");
        assert_eq!(
            strip_score_jargon(&md),
            [
                "## 一句话定论",
                "- 张三：对线落后 1209 经济，被压穿。",
                "- 王五：参团率 48.5%。"
            ]
            .join("\n")
        );
        assert_eq!(strip_score_jargon(""), "");
    }

    // ── stripInvalidCitations（timelineStage2.spec）──

    #[test]
    fn invalid_citations_drop_whole_sentence() {
        let md = "## 关键时刻\n- [D2] 14:32 送了一波。[D9] 编的一句。\n- 正常句子。";
        let ids = ["D2".to_string()].into_iter().collect();
        assert_eq!(
            strip_invalid_citations(md, &ids),
            "## 关键时刻\n- [D2] 14:32 送了一波。\n- 正常句子。"
        );
    }

    // ── JS 语义细节 ──

    #[test]
    fn time_tokens_use_ascii_word_boundaries() {
        assert_eq!(
            time_tokens("在12:30被抓，a1:23 不算，123:45 不算，9:05。"),
            vec!["12:30", "9:05"]
        );
        assert_eq!(time_tokens("1:59"), vec!["1:59"]);
        assert!(time_tokens("12:305").is_empty());
    }

    #[test]
    fn sentences_split_after_each_terminator_like_js() {
        assert_eq!(
            crate::ai_review::grounding::split_sentences("a。。b"),
            vec!["a。", "。", "b"]
        );
        assert_eq!(
            crate::ai_review::grounding::split_sentences("a。"),
            vec!["a。"]
        );
        assert_eq!(crate::ai_review::grounding::split_sentences(""), vec![""]);
    }

    #[test]
    fn item_head_counts_utf16_units() {
        let forty = "😀".repeat(20); // 40 个 UTF-16 码元
        let md = format!("- {forty}：总分 -0.2。好。");
        assert_eq!(strip_score_jargon(&md), format!("- {forty}：好。"));
        let too_long = "😀".repeat(21);
        let md = format!("- {too_long}：总分 -0.2。好。");
        assert_eq!(strip_score_jargon(&md), "- 好。");
    }

    #[test]
    fn bogus_tag_count_matches_ts_global_match() {
        // TS：output.match(/\[\s*[A-Za-z]{1,4}\s*\](?!\()/g)?.length ?? 0
        assert_eq!(bogus_tag_count(""), 0);
        assert_eq!(
            bogus_tag_count("a [TS] b [ ts ] c [D2] [链接](x) [ab](y)"),
            2
        );
        assert_eq!(bogus_tag_count("[TS][ab]"), 2);
        assert_eq!(bogus_tag_count("[abcde] [TS](x)"), 0);
        // JS \s 含全角空格
        assert_eq!(bogus_tag_count("[\u{3000}A\u{3000}]"), 1);
        // 长空白不卡（只在 `[` 处起匹配）
        let long = format!("[{}]{}", " ".repeat(20_000), "[x]".repeat(100));
        let t0 = std::time::Instant::now();
        assert_eq!(bogus_tag_count(&long), 100);
        assert!(t0.elapsed() < std::time::Duration::from_secs(3));
    }
}
