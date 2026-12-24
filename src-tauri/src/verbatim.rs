//! VERBATIM の確定テキストの空白を詰め（electron/verbatim.ts の tidySpaces を写したもの）、
//! 半角の疑問符を全角にする（こちらは Tauri 版だけ）
//!
//! VERBATIM は語の間に空白を入れる。`1 行 目 です 。` のように全部の語の間に入るときと、
//! `明日の会議は 10 時から` のように英数字の前後だけに入るときがある。
//! 日本語の文字に接する空白は詰める（英字どうしの間の空白は残す）。改行は残す。
//!
//! Electron 版の tidyVerbatim の残り（「エンター」だけの文を独立した行にする）は、
//! 「エンター」を Return キーにする仕組みと一緒に移す。それが無いまま行を分けると、
//! 「エンター」の文字が別の行に貼られるだけになる。
use regex::Regex;
use std::sync::LazyLock;

/// 空白を詰める相手になる文字。かな・漢字・全角の記号
const JA: &str = r"\p{Han}\p{Hiragana}\p{Katakana}ー々〆〇、。，．・「」『』（）！？：；…〜";

static SPACE_AFTER_JA: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"([{JA}])[ \t\x{{3000}}]+")).unwrap());
// JS 版は先読み（?=）。regex は先読みが無いので、相手の文字も取って書き戻す。
// 先に「日本語の後ろの空白」を消してあるので、取った文字の後ろに続く空白は残っておらず、結果は同じになる
static SPACE_BEFORE_JA: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"[ \t\x{{3000}}]+([{JA}])")).unwrap());

static HAS_JA: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("[{JA}]")).unwrap());

/// 確定テキストの空白と疑問符を整える。仮結果の表示にも使う
pub fn tidy(text: &str) -> String {
    // 疑問符が先。全角にすると、後ろの空白（`ですか? はい`）も一緒に詰まる
    tidy_spaces(&widen_question(text))
}

/// 日本語を含む口述の半角「?」を全角にする（モデルは日本語の文でも半角で返す）。
/// 英語だけの口述と、URL の `?q=1` のように英数字に挟まれたものは半角のまま残す
fn widen_question(text: &str) -> String {
    if !text.contains('?') || !HAS_JA.is_match(text) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 8);
    let mut prev: Option<char> = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let in_ascii = prev.is_some_and(|p| p.is_ascii_graphic()) && chars.peek().is_some_and(|n| n.is_ascii_alphanumeric());
        out.push(if c == '?' && !in_ascii { '？' } else { c });
        prev = Some(c);
    }
    out
}

/// 日本語の文字に接する空白を詰める
fn tidy_spaces(text: &str) -> String {
    let s = SPACE_AFTER_JA.replace_all(text, "$1");
    SPACE_BEFORE_JA.replace_all(&s, "$1").into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    // electron/verbatim.test.ts の tidySpaces の試験と同じ。入力は 2026-10-04 に VERBATIM で実際に返ってきた形

    #[test]
    fn 語ごとに入った空白を詰める() {
        assert_eq!(tidy_spaces("1 行 目 です 。"), "1行目です。");
    }

    #[test]
    fn 英数字と日本語の間の空白を詰め_英字どうしの空白は残す() {
        assert_eq!(
            tidy_spaces("LLM のモデルを Gemini 3.1 フラッシュではなくて 3.5 フラッシュにしてください。"),
            "LLMのモデルをGemini 3.1フラッシュではなくて3.5フラッシュにしてください。"
        );
        assert_eq!(tidy_spaces("サンプル AI ナビで確認"), "サンプルAIナビで確認");
    }

    #[test]
    fn 改行は詰めない() {
        assert_eq!(tidy_spaces("一行目です。\n二行目です。"), "一行目です。\n二行目です。");
    }

    #[test]
    fn 全角の空白も詰める() {
        assert_eq!(tidy_spaces("公益\u{3000}法人"), "公益法人");
    }

    #[test]
    fn 日本語の口述の疑問符を全角にする() {
        assert_eq!(tidy("できませんかね?"), "できませんかね？");
        assert_eq!(tidy("これ で いい です か ? はい 。"), "これでいいですか？はい。");
        assert_eq!(tidy("使うのは Gemini?"), "使うのはGemini？");
        assert_eq!(tidy("本当ですか?OKです。"), "本当ですか？OKです。");
        assert_eq!(tidy("そうですか？"), "そうですか？");
    }

    #[test]
    fn 英語だけの口述と_url_の疑問符は半角のまま() {
        assert_eq!(tidy("What is this? I see."), "What is this? I see.");
        assert_eq!(tidy("https://example.com/?q=1 を開いて"), "https://example.com/?q=1を開いて");
    }
}
