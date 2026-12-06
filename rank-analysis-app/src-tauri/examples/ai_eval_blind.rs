//! 盲评页（替代 TS `scripts/ai-eval/blind.eval.ts`）：抽 12 局 × {整局, 单人} = 至多 24 对，
//! BASE vs BEST 左右确定性随机；两边同一清洗（`clean_report`）+ `pulldown-cmark` 基础渲染。
//!
//! 用法（在 src-tauri/ 下）：
//!   cargo run --release --example ai_eval_blind -- [--base V0] [--best V1] [--results <dir>] [--fixtures <dir>]
//!
//! 输出 `results/blind.html` 与 `results/blind-key.json`。页面与 key 只用局序号（`g<序号>-<模式>`），
//! 不出现 gameId / 玩家名（计划决定 8）。退出码：0 成功；1 读写失败；2 用法错误

use std::collections::HashMap;

use pulldown_cmark::{html, Event, Options, Parser, Tag, TagEnd};
use rank_analysis_lib::ai_review::eval::blind::{blind_pairs, BlindKey, BlindPair, KeyPair};
use rank_analysis_lib::ai_review::eval::corpus::{
    Corpus, DEFAULT_FIXTURES_DIR, DEFAULT_RESULTS_DIR,
};
use rank_analysis_lib::ai_review::eval::metrics::timeline_cards;
use rank_analysis_lib::ai_review::eval::results::{load_rows, results_file, LoadedRows, ResultRow};
use rank_analysis_lib::ai_review::eval::CliArgs;
use rank_analysis_lib::ai_review::grounding::postprocess::SectionVerdict;
use rank_analysis_lib::ai_review::grounding::{clean_report, extract_numbers, CleanContext};

const USAGE: &str =
    "用法：ai_eval_blind [--base V0] [--best V1] [--results <dir>] [--fixtures <dir>]";
/// 与 app 复盘同一份样式（相对 crate 目录）
const CSS_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../src/styles/ai-report.css");

/// 页面附加样式（同 TS 模板）
const PAGE_STYLE: &str = "\nbody{font-family:system-ui;margin:24px;background:#16181d;color:#ddd}\n.cols{display:grid;grid-template-columns:1fr 1fr;gap:16px}.cols>div{border:1px solid #333;padding:12px;border-radius:8px}\n.game-label{margin:-6px 0 12px;color:#9ab;font-size:14px}\n.vote{margin:12px 0 40px;display:flex;gap:12px;flex-wrap:wrap}.vote input[type=text],.vote input:not([type]){flex:1;min-width:240px}\nbutton{position:fixed;right:24px;bottom:24px;padding:12px 20px}";

/// 导出按钮与脚本（同 TS 模板）
const PAGE_SCRIPT: &str = r#"<button onclick="exportResult()">导出结果</button>
<script>
function exportResult(){
  const out=[...document.querySelectorAll('section')].map(s=>({pairId:s.dataset.pair,
    choice:(s.querySelector('input[type=radio]:checked')||{}).value||null,
    useful:s.querySelector('.useful').value,wrong:s.querySelector('.wrong').value}));
  const a=document.createElement('a');a.href=URL.createObjectURL(new Blob([JSON.stringify(out,null,2)],{type:'application/json'}));
  a.download='blind-result.json';a.click();
}
</script></body></html>"#;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run(&args));
}

/// HTML 文本转义
fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// 链接目标是否安全：只放行 http / https / mailto 与相对地址（同 markdown-it `validateLink`）。
/// 先去掉所有空白与控制字符再判协议——浏览器解析 `java\tscript:` 时也会忽略它们
fn is_safe_href(url: &str) -> bool {
    let cleaned: String = url
        .chars()
        .filter(|c| !c.is_control() && !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    match cleaned.find([':', '/', '?', '#']) {
        Some(i) if cleaned.as_bytes()[i] == b':' => {
            matches!(&cleaned[..i], "http" | "https" | "mailto")
        }
        _ => true,
    }
}

/// markdown → HTML；模型输出里的原始 HTML 一律按文本转义（同 markdown-it `html: false`），
/// 危险协议的链接目标换成 `#`，图片退化成 alt 文本（打开页面不发任何外部请求）
fn markdown_to_html(md: &str) -> String {
    let parser = Parser::new_ext(md, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH)
        .filter_map(move |e| match e {
            Event::Html(t) | Event::InlineHtml(t) => Some(Event::Text(t)),
            Event::Start(Tag::Image { .. }) | Event::End(TagEnd::Image) => None,
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) if !is_safe_href(&dest_url) => Some(Event::Start(Tag::Link {
                link_type,
                dest_url: "#".into(),
                title,
                id,
            })),
            other => Some(other),
        });
    let mut out = String::new();
    html::push_html(&mut out, parser);
    out
}

/// 与 app 同一清洗（TS `render`：两模式都做数字接地，整局按名册重排，有卡片做引用修复 / 剔除；
/// 结果行没有快照，不做张冠李戴），再渲染
fn render_report(r: &ResultRow) -> String {
    let verdicts = if r.mode == "overview" {
        r.attribution
            .as_ref()
            .map(|a| {
                a.verdicts
                    .iter()
                    .map(|v| SectionVerdict {
                        name: v.name.clone(),
                        label: v.label.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    } else {
        vec![]
    };
    let ctx = CleanContext {
        verdicts,
        allowed: extract_numbers(r.prompt_str()),
        cards: timeline_cards(r.cards_slice()),
        entities: None,
    };
    markdown_to_html(&clean_report(r.output_str(), &ctx))
}

/// 局标签：队列 · 本人英雄 KDA · 胜负 · 时长（不含 gameId 与开局时间，计划决定 8）
fn game_label(corpus: &Corpus, champs: &HashMap<i64, String>, game_id: i64) -> String {
    let Ok(gf) = corpus.game(game_id) else {
        return "（对局文件缺失）".to_string();
    };
    let g = &gf.game;
    let me = &g["participants"][0];
    let s = &me["stats"];
    let q = g["queueId"].as_i64().unwrap_or(0);
    let queue = match q {
        420 => "单双排".to_string(),
        440 => "灵活排位".to_string(),
        450 => "大乱斗".to_string(),
        2400 => "海克斯大乱斗".to_string(),
        _ => format!("队列 {q}"),
    };
    let champ = me["championId"]
        .as_i64()
        .and_then(|id| champs.get(&id).cloned())
        .unwrap_or_else(|| "未知英雄".to_string());
    let n = |k: &str| s[k].as_i64().unwrap_or(0);
    let dur = g["gameDuration"].as_i64().unwrap_or(0);
    [
        queue,
        format!("{champ} {}/{}/{}", n("kills"), n("deaths"), n("assists")),
        if s["win"].as_bool().unwrap_or(false) {
            "胜"
        } else {
            "负"
        }
        .to_string(),
        format!("{}分{:02}秒", dur / 60, dur % 60),
    ]
    .join(" · ")
}

/// 拼页面与 key（模板同 TS；左右栏是清洗 + 渲染后的 HTML）
fn build_page(
    pairs: &[BlindPair<'_>],
    labels: &HashMap<i64, String>,
    base: &str,
    best: &str,
    css: &str,
) -> (String, BlindKey) {
    let total = pairs.len();
    let sections: Vec<String> = pairs
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mode_cn = if p.mode == "overview" { "整局锐评" } else { "单人复盘" };
            let id = html_escape(&p.pair_id);
            let label = html_escape(labels.get(&p.game_id).map_or("", String::as_str));
            format!(
                "\n<section data-pair=\"{id}\">\n  <h2>第 {} / {total} 对 · {mode_cn}</h2>\n  <p class=\"game-label\">{label}</p>\n  <div class=\"cols\"><div class=\"ai-report\">{}</div><div class=\"ai-report\">{}</div></div>\n  <div class=\"vote\">\n    <label><input type=\"radio\" name=\"c-{id}\" value=\"L\">左边更好用</label>\n    <label><input type=\"radio\" name=\"c-{id}\" value=\"R\">右边更好用</label>\n    <label><input type=\"radio\" name=\"c-{id}\" value=\"T\">差不多</label>\n    <input class=\"useful\" placeholder=\"最有用的一句（可选）\"><input class=\"wrong\" placeholder=\"写错的一句（可选）\">\n  </div>\n</section>",
                i + 1,
                render_report(p.left),
                render_report(p.right)
            )
        })
        .collect();
    let html = format!(
        "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>复盘盲评</title>\n<style>{css}{PAGE_STYLE}</style>\n<body><h1>复盘盲评（{total} 对）</h1>{}\n{PAGE_SCRIPT}",
        sections.join("\n")
    );
    let key = BlindKey {
        base: Some(base.to_string()),
        best: best.to_string(),
        pairs: pairs
            .iter()
            .map(|p| KeyPair {
                pair_id: p.pair_id.clone(),
                left_is: p.left_is.clone(),
            })
            .collect(),
    };
    (html, key)
}

fn run(args: &[String]) -> i32 {
    let cli = match CliArgs::parse(args, &["base", "best", "results", "fixtures"], &[]) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return 2;
        }
    };
    let base = cli.get("base").unwrap_or("V0");
    let best = cli.get("best").unwrap_or("V1");
    let results = cli.path_or("results", DEFAULT_RESULTS_DIR);
    let corpus = Corpus::new(cli.path_or("fixtures", DEFAULT_FIXTURES_DIR));
    let load = |v: &str| -> Result<LoadedRows, String> {
        let p = results_file(&results, v);
        if !p.exists() {
            return Err(format!("找不到结果文件 {v}.jsonl（先跑 eval:run）"));
        }
        load_rows(&p)
    };
    let (a, b) = match (load(base), load(best)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let bad_lines = a.bad_lines + b.bad_lines;
    let pairs = blind_pairs(&a.rows, &b.rows, base, best);
    if pairs.is_empty() {
        // TS 对 0 对也照常写出空页并退出 0；这里保持一致，只多一条警告
        eprintln!("⚠ 没有可配对的局（两个变体的结果没有同局同模式的成功行），盲评页是空的");
    }
    let champs = corpus.champion_map().unwrap_or_default();
    let labels: HashMap<i64, String> = pairs
        .iter()
        .map(|p| (p.game_id, game_label(&corpus, &champs, p.game_id)))
        .collect();
    let css = match std::fs::read_to_string(CSS_PATH) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("读样式 {CSS_PATH} 失败：{e}");
            return 1;
        }
    };
    let (html, key) = build_page(&pairs, &labels, base, best, &css);
    let key_text = serde_json::to_string_pretty(&key).expect("key 总能序列化");
    if let Err(e) = std::fs::write(results.join("blind-key.json"), key_text)
        .and_then(|_| std::fs::write(results.join("blind.html"), html))
    {
        eprintln!("写盲评页失败：{e}");
        return 1;
    }
    println!(
        "blind.html：{} 对（{base} vs {best}）；坏行 {bad_lines}（已跳过）",
        pairs.len()
    );
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use rank_analysis_lib::ai_review::eval::metrics::CardRef;
    use rank_analysis_lib::ai_review::eval::results::{RowAttribution, RowVerdict};

    const GAME_ID: i64 = 301_000_000_001;

    fn row(mode: &str, output: &str) -> ResultRow {
        ResultRow {
            game_id: GAME_ID,
            queue_id: 420,
            mode: mode.into(),
            run: 1,
            ok: true,
            // 同生产：提示词里带卡片原文（含 [D2]），引用编号的数字在白名单内
            prompt: Some("死亡 3 [D2] 14:32 甲 死于小龙坑".into()),
            output: Some(output.into()),
            attribution: Some(RowAttribution {
                win_reason: String::new(),
                verdicts: vec![RowVerdict {
                    participant_id: 1.0,
                    name: "甲".into(),
                    label: "犯罪".into(),
                }],
            }),
            cards: Some(vec![CardRef {
                id: "D2".into(),
                text: "14:32 甲 死于小龙坑".into(),
            }]),
            ..Default::default()
        }
    }

    #[test]
    fn markdown_to_html_escapes_raw_html() {
        let html = markdown_to_html("<script>alert(1)</script>\n\n**加粗** <b>x</b>");
        assert!(!html.contains("<script>"), "{html}");
        assert!(html.contains("&lt;script&gt;"));
        assert!(html.contains("<strong>加粗</strong>"));
        assert!(!html.contains("<b>"));
    }

    #[test]
    fn render_report_cleans_before_rendering() {
        // [D9] 不在可引用卡片里 → 该句整句剔除；99 不在提示词数字里 → 该句剔除
        let r = row(
            "player",
            "- 14:32 甲死于小龙坑 [D2]。\n- 乱引 [D9]。\n- 补刀差 99。",
        );
        let html = render_report(&r);
        assert!(html.contains("[D2]"), "{html}");
        assert!(!html.contains("D9") && !html.contains("99"), "{html}");
    }

    #[test]
    fn build_page_has_no_game_ids_and_key_matches_pairs() {
        let base = vec![
            row("overview", "## 一句话定论\n基础"),
            row("player", "单人基础"),
        ];
        let best = vec![
            row("overview", "## 一句话定论\n新版"),
            row("player", "单人新版"),
        ];
        let pairs = blind_pairs(&base, &best, "V0", "S");
        assert_eq!(pairs.len(), 2);
        let labels = HashMap::from([(GAME_ID, "单双排 · 卡莎 3/1/7 · 胜 · 31分05秒".to_string())]);
        let (html, key) = build_page(&pairs, &labels, "V0", "S", ".ai-report{}");
        let key_json = serde_json::to_string(&key).unwrap();
        assert!(!html.contains("301000000001") && !key_json.contains("301000000001"));
        assert!(html.contains("<section data-pair=\"g1-overview\">"));
        assert!(html.contains("第 2 / 2 对 · 单人复盘"));
        assert!(html.contains("单双排 · 卡莎 3/1/7 · 胜 · 31分05秒"));
        assert!(html.contains("复盘盲评（2 对）"));
        assert_eq!(key.base.as_deref(), Some("V0"));
        assert_eq!(
            key.pairs
                .iter()
                .map(|p| p.pair_id.as_str())
                .collect::<Vec<_>>(),
            ["g1-overview", "g1-player"]
        );
    }

    #[test]
    fn game_label_has_no_game_id() {
        let dir = std::env::temp_dir().join(format!("aie-label-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let corpus = Corpus::new(&dir);
        assert_eq!(
            game_label(&corpus, &HashMap::new(), GAME_ID),
            "（对局文件缺失）"
        );
        corpus
            .write_game(
                GAME_ID,
                &rank_analysis_lib::ai_review::eval::corpus::GameFile {
                    platform_id: "HN1".into(),
                    game: serde_json::json!({
                        "gameId": GAME_ID, "queueId": 420, "gameDuration": 1865,
                        "participants": [{ "championId": 145, "stats": { "kills": 3, "deaths": 1, "assists": 7, "win": true } }]
                    }),
                    details: None,
                },
            )
            .unwrap();
        let champs = HashMap::from([(145, "卡莎".to_string())]);
        assert_eq!(
            game_label(&corpus, &champs, GAME_ID),
            "单双排 · 卡莎 3/1/7 · 胜 · 31分05秒"
        );
    }

    #[test]
    fn dangerous_link_schemes_are_neutralized() {
        for md in [
            "[x](javascript:alert(1))",
            "[x](JaVaScRiPt:alert(1))",
            "[x](<  java&#9;script:alert(1)>)",
            "[x](data:text/html;base64,PHNjcmlwdD4=)",
            "[a]\n\n[a]: javascript:alert(1)",
            "<javascript:alert(1)>",
        ] {
            let html = markdown_to_html(md);
            // 链接文字可以原样显示协议名（纯文本），关键是 href 不能带它
            let lower = html.to_lowercase();
            assert!(!lower.contains("href=\"javascript") && !lower.contains("href=\"data:"),);
            assert!(html.contains("href=\"#\""), "{md} -> {html}");
            assert!(html.contains("href=\"#\""), "{md} -> {html}");
        }
    }

    #[test]
    fn safe_links_are_kept() {
        assert!(markdown_to_html("[x](https://example.com/a?b=1)")
            .contains("href=\"https://example.com/a?b=1\""));
        assert!(markdown_to_html("[x](mailto:a@b.c)").contains("href=\"mailto:a@b.c\""));
        assert!(markdown_to_html("[x](/rel/path)").contains("href=\"/rel/path\""));
    }

    #[test]
    fn images_become_alt_text() {
        let html = markdown_to_html("前 ![头像](https://evil.example/a.png) 后");
        assert!(
            !html.contains("<img") && !html.contains("evil.example"),
            "{html}"
        );
        assert!(html.contains("头像"));
    }

    #[test]
    fn hostile_label_and_pair_id_are_escaped() {
        let base = vec![row("overview", "基础")];
        let best = vec![row("overview", "新版")];
        let mut pairs = blind_pairs(&base, &best, "V0", "S");
        pairs[0].pair_id = "g1\"><img src=x onerror=1>&".to_string();
        let labels = HashMap::from([(GAME_ID, "<b>\"x\"&</b>".to_string())]);
        let (html, _) = build_page(&pairs, &labels, "V0", "S", "");
        assert!(!html.contains("<b>\"x\""), "label 未转义");
        assert!(html.contains("&lt;b&gt;&quot;x&quot;&amp;&lt;/b&gt;"));
        assert!(!html.contains("<img src=x"), "pairId 未转义");
        assert!(html.contains("g1&quot;&gt;&lt;img src=x onerror=1&gt;&amp;"));
    }

    #[test]
    fn empty_pairs_build_empty_page() {
        let (html, key) = build_page(&[], &HashMap::new(), "V0", "V1", "");
        assert!(html.contains("复盘盲评（0 对）"));
        assert!(!html.contains("<section"));
        assert!(key.pairs.is_empty());
    }
}
