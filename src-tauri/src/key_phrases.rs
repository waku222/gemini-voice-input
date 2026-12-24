//! キーの合図になっている語（electron/dictation-actions.ts の KEY_PHRASES・isKeyPhrase を写したもの）
//!
//! 「エンター」を Return キーにする処理（actions.rs）と、辞書の置き換えの別表記に合図の語を
//! 使わせない検査（vocabulary.rs）が使う。
use unicode_normalization::UnicodeNormalization;

/// 断片が丸ごとこれだったら、Electron 版は貼らずに Return キーを送る
const RETURN_PHRASES: &[&str] = &["エンター", "えんたー", "enter", "改行", "<br>", "<br/>", "<br />"];

/// 比較用に整える。全角半角・大小文字・末尾の句読点の揺れを吸収する
fn normalize(text: &str) -> String {
    let s: String = text.nfkc().collect();
    let s = s.trim();
    let s = s.trim_end_matches(|c: char| "。．.、，,！!？?".contains(c) || c.is_whitespace());
    s.to_lowercase()
}

/// キーの合図になっている語か
pub fn is_key_phrase(text: &str) -> bool {
    let n = normalize(text);
    !n.is_empty() && RETURN_PHRASES.contains(&n.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 合図の語は揺れを吸収して当てる() {
        assert!(is_key_phrase("エンター。"));
        assert!(is_key_phrase("ＥＮＴＥＲ"));
        assert!(is_key_phrase(" 改行 "));
        assert!(!is_key_phrase("エンターキーを押してください。"));
        assert!(!is_key_phrase("。"));
    }
}
