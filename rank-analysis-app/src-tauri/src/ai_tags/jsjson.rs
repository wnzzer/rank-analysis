//! # 保序 JSON（JS `JSON.parse` / `JSON.stringify` 语义，计划决定 12）
//!
//! TS 阶段 1 校验后把模型给的候选对象原样塞进阶段 2 提示词，键序、多余字段、重复键都会进提示词；
//! `serde_json` 未开 `preserve_order`，故手写：解析复用 `serde_json` 的流式解析器，
//! - 重复键：值取最后一次、位置取第一次（JS 属性赋值）
//! - 数组下标形键（`"0"`…`"4294967294"`）在 `stringify` 时按数值升序排在最前（JS 属性序）
//! - 数字写法 `js_num_string`；字符串转义 `serde_json::to_string`（与 `JSON.stringify` 一致）
//!
//! 已知差异（合成黄金不覆盖）：孤立代理项、溢出成 Infinity 的数字、嵌套深于 128 层——按解析失败处理。

use std::fmt;

use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};

use crate::match_analysis::js::js_num_string;

/// 保序的 JSON 值
#[derive(Debug, Clone, PartialEq)]
pub enum JsJson {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<JsJson>),
    Obj(Vec<(String, JsJson)>),
}

/// 同名键覆盖值、保留位置
fn insert(entries: &mut Vec<(String, JsJson)>, key: String, value: JsJson) {
    match entries.iter_mut().find(|(k, _)| *k == key) {
        Some(slot) => slot.1 = value,
        None => entries.push((key, value)),
    }
}

/// JS 数组下标形键：规范十进制、无前导零、值 ≤ 2^32 − 2
pub fn is_array_index(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 10
        && key.bytes().all(|b| b.is_ascii_digit())
        && (key == "0" || !key.starts_with('0'))
        && key.parse::<u64>().is_ok_and(|n| n < 4_294_967_295)
}

fn write_str(out: &mut String, s: &str) {
    out.push_str(&serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string()));
}

impl JsJson {
    /// JS `JSON.parse`；错误只带类别（不回显原文）
    pub fn parse(text: &str) -> Result<JsJson, String> {
        serde_json::from_str(text).map_err(|e| format!("{:?}", e.classify()))
    }

    /// 按给定顺序建对象（同名键按 JS 语义合并）
    pub fn obj(entries: Vec<(&str, JsJson)>) -> JsJson {
        let mut out = Vec::new();
        for (k, v) in entries {
            insert(&mut out, k.to_string(), v);
        }
        JsJson::Obj(out)
    }

    pub fn get(&self, key: &str) -> Option<&JsJson> {
        match self {
            JsJson::Obj(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsJson::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            JsJson::Num(x) => Some(*x),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[JsJson]> {
        match self {
            JsJson::Arr(a) => Some(a),
            _ => None,
        }
    }

    /// JS `JSON.stringify`（无缩进）
    pub fn stringify(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }

    fn write(&self, out: &mut String) {
        match self {
            JsJson::Null => out.push_str("null"),
            JsJson::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            JsJson::Num(x) => {
                if x.is_finite() {
                    out.push_str(&js_num_string(*x));
                } else {
                    out.push_str("null");
                }
            }
            JsJson::Str(s) => write_str(out, s),
            JsJson::Arr(items) => {
                out.push('[');
                for (i, v) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    v.write(out);
                }
                out.push(']');
            }
            JsJson::Obj(entries) => {
                let mut index_keys: Vec<&(String, JsJson)> =
                    entries.iter().filter(|(k, _)| is_array_index(k)).collect();
                index_keys.sort_by_key(|(k, _)| k.parse::<u64>().unwrap_or(0));
                let rest = entries.iter().filter(|(k, _)| !is_array_index(k));
                out.push('{');
                for (i, (k, v)) in index_keys.into_iter().chain(rest).enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_str(out, k);
                    out.push(':');
                    v.write(out);
                }
                out.push('}');
            }
        }
    }
}

struct JsJsonVisitor;

impl<'de> Visitor<'de> for JsJsonVisitor {
    type Value = JsJson;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("任意 JSON 值")
    }
    fn visit_bool<E>(self, v: bool) -> Result<JsJson, E> {
        Ok(JsJson::Bool(v))
    }
    fn visit_i64<E>(self, v: i64) -> Result<JsJson, E> {
        Ok(JsJson::Num(v as f64))
    }
    fn visit_u64<E>(self, v: u64) -> Result<JsJson, E> {
        // u64 → f64 就近取偶，与 JS 把十进制整数串解析为 double 的结果相同
        Ok(JsJson::Num(v as f64))
    }
    fn visit_f64<E>(self, v: f64) -> Result<JsJson, E> {
        Ok(JsJson::Num(v))
    }
    fn visit_str<E>(self, v: &str) -> Result<JsJson, E> {
        Ok(JsJson::Str(v.to_string()))
    }
    fn visit_string<E>(self, v: String) -> Result<JsJson, E> {
        Ok(JsJson::Str(v))
    }
    fn visit_unit<E>(self) -> Result<JsJson, E> {
        Ok(JsJson::Null)
    }
    fn visit_none<E>(self) -> Result<JsJson, E> {
        Ok(JsJson::Null)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<JsJson, A::Error> {
        let mut items = Vec::new();
        while let Some(v) = seq.next_element::<JsJson>()? {
            items.push(v);
        }
        Ok(JsJson::Arr(items))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<JsJson, A::Error> {
        let mut entries = Vec::new();
        while let Some((k, v)) = map.next_entry::<String, JsJson>()? {
            insert(&mut entries, k, v);
        }
        Ok(JsJson::Obj(entries))
    }
}

impl<'de> Deserialize<'de> for JsJson {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<JsJson, D::Error> {
        d.deserialize_any(JsJsonVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rt(s: &str) -> String {
        JsJson::parse(s).unwrap().stringify()
    }

    #[test]
    fn keeps_insertion_order_and_js_index_keys() {
        assert_eq!(rt(r#"{"b":1,"a":2}"#), r#"{"b":1,"a":2}"#);
        assert_eq!(rt(r#"{"b":1,"10":2,"2":3}"#), r#"{"2":3,"10":2,"b":1}"#);
        // node：4294967295 与 "01" 不是下标键
        assert_eq!(
            rt(r#"{"b":1,"4294967295":2,"4294967294":3,"01":4}"#),
            r#"{"4294967294":3,"b":1,"4294967295":2,"01":4}"#
        );
    }

    #[test]
    fn duplicate_keys_keep_first_position_last_value() {
        assert_eq!(rt(r#"{"a":1,"b":2,"a":3}"#), r#"{"a":3,"b":2}"#);
    }

    #[test]
    fn numbers_use_js_formatting() {
        // node：[4.5,100,0,1e+21,1e-7,0.1,12345678901234567000,2.3333333333333335]
        assert_eq!(
            rt("[4.50,1e2,-0,1e21,1e-7,0.1,12345678901234567890,2.3333333333333335]"),
            "[4.5,100,0,1e+21,1e-7,0.1,12345678901234567000,2.3333333333333335]"
        );
    }

    #[test]
    fn strings_escape_like_json_stringify() {
        // node：JSON.stringify(JSON.parse(...)) → "中/\t\u001f<U+2028><U+007F>\"\\"
        assert_eq!(
            rt(r#""\u4e2d\/\t\u001f\u2028\u007f\"\\""#),
            "\"中/\\t\\u001f\u{2028}\u{7f}\\\"\\\\\""
        );
    }

    #[test]
    fn nested_values_round_trip() {
        let s = r#"{"a":[1,{"b":null,"c":[true,false]}],"d":"x"}"#;
        assert_eq!(rt(s), s);
    }

    #[test]
    fn invalid_json_errors() {
        assert!(JsJson::parse("hello").is_err());
        assert!(JsJson::parse("{\"a\":}").is_err());
        assert!(JsJson::parse("").is_err());
    }

    #[test]
    fn accessors_and_builder() {
        let v = JsJson::parse(r#"{"s":"x","n":2,"a":[1]}"#).unwrap();
        assert_eq!(v.get("s").and_then(JsJson::as_str), Some("x"));
        assert_eq!(v.get("n").and_then(JsJson::as_f64), Some(2.0));
        assert_eq!(
            v.get("a").and_then(JsJson::as_array).map(<[JsJson]>::len),
            Some(1)
        );
        assert!(v.get("missing").is_none());
        assert!(JsJson::Num(1.0).get("s").is_none());
        let built = JsJson::obj(vec![
            ("z", JsJson::Num(1.0)),
            ("a", JsJson::Null),
            ("z", JsJson::Num(2.0)),
        ]);
        assert_eq!(built.stringify(), r#"{"z":2,"a":null}"#);
    }
}
