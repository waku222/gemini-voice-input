//! カスタム語彙（辞書）の読み込み（electron/vocabulary.ts を写したもの）
//!
//! `~/Library/Application Support/VoiceInput/vocabulary.json` を読む（Electron 版と同じファイル。
//! 両方の版で同じ辞書を使うため）。ひな型は docs/vocabulary.sample.json。
//! 口述のたびに読み直すので、ファイルを直せば次の口述から効く。
//!
//! 形は `["語", ...]` か `{ "phrases": [...] }`。要素は語の文字列か、
//! `{ "phrase": "見本協", "aliases": ["見本教"] }`（置き換えつき）。
use crate::key_phrases::is_key_phrase;
use crate::log;
use crate::replacements::{validate, Replacement};
use serde_json::Value;
use std::path::PathBuf;

/// API 側の上限。ただし公式の推奨は 100 語程度
const MAX_PHRASES: usize = 1000;

#[derive(Default, Clone)]
pub struct Vocabulary {
    /// `customVocabulary` に渡す語。置き換えの語もここに入る
    pub phrases: Vec<String>,
    /// 確定テキストに対する置き換え。検査済み
    pub replacements: Vec<Replacement>,
}

/// 語彙ファイルの場所（Electron 版の userData と同じ）
pub fn path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home).join("Library/Application Support/VoiceInput/vocabulary.json")
}

/// 空でない文字列か
fn text(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.trim().is_empty())
}

/// 語彙ファイルを読む。無い・壊れているときは空（口述は辞書なしで続ける）
pub fn load() -> Vocabulary {
    let file = path();
    let Ok(body) = std::fs::read_to_string(&file) else {
        return Vocabulary::default(); // 無いのは普通（辞書を使わない人）
    };
    match parse(&body) {
        Ok(v) => v,
        Err(e) => {
            log!("Vocabulary", "{e}: {}", file.display());
            Vocabulary::default()
        }
    }
}

fn parse(body: &str) -> Result<Vocabulary, String> {
    let parsed: Value = serde_json::from_str(body).map_err(|e| format!("読み込みエラー（{e}）"))?;
    let raw = match &parsed {
        Value::Array(a) => a,
        Value::Object(o) => match o.get("phrases") {
            Some(Value::Array(a)) => a,
            _ => return Err("配列でも { phrases: [...] } でもないため無視します".into()),
        },
        _ => return Err("配列でも { phrases: [...] } でもないため無視します".into()),
    };

    let mut phrases = Vec::new();
    let mut entries = Vec::new();
    for item in raw {
        if let Some(s) = text(item) {
            phrases.push(s.trim().to_string());
            continue;
        }
        let Some(phrase) = item.get("phrase").and_then(text) else { continue };
        let aliases: Vec<String> = item
            .get("aliases")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(text).map(str::to_string).collect())
            .unwrap_or_default();
        phrases.push(phrase.trim().to_string());
        if !aliases.is_empty() {
            entries.push(Replacement { phrase: phrase.trim().to_string(), aliases });
        }
    }

    let (replacements, rejected) = validate(&entries, &phrases, is_key_phrase);
    if rejected > 0 {
        // 語そのものは出さない
        log!("Vocabulary", "危ない置き換え {rejected} 件を使わずに無視しました（1 文字・辞書の語の一部・合図の語・重複のどれか）");
    }
    phrases.truncate(MAX_PHRASES);
    Ok(Vocabulary { phrases, replacements })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 二つの形と置き換えつきの語を読む() {
        let v = parse(r#"["公益法人", " ", {"phrase": "見本協", "aliases": ["見本教", ""]}, {"phrase": "別の語"}, 3]"#).unwrap();
        assert_eq!(v.phrases, vec!["公益法人", "見本協", "別の語"]);
        assert_eq!(v.replacements, vec![Replacement { phrase: "見本協".into(), aliases: vec!["見本教".into()] }]);
        let v = parse(r#"{"phrases": ["公益法人"]}"#).unwrap();
        assert_eq!(v.phrases, vec!["公益法人"]);
    }

    #[test]
    fn 合図の語は置き換えに使わない() {
        let v = parse(r#"[{"phrase": "見本協", "aliases": ["エンター"]}]"#).unwrap();
        assert!(v.replacements.is_empty());
    }

    #[test]
    fn 形が違えば使わない() {
        assert!(parse(r#"{"words": []}"#).is_err());
        assert!(parse("壊れた").is_err());
    }
}
