//! 読み↔表記の置き換え（electron/replacements.ts を写したもの）
//!
//! `customVocabulary` はヒントであって置換ではないので、登録してあっても文の中では
//! 同音の別表記に化けることがある。確定テキストに現れたその別表記（alias）を、正しい表記に戻す。
//! 書きたい語が書けなくなる害が大きいので、迷ったら置き換えない側に倒す。
//! 規則の詳細は main の docs/reading-mapping/README.md。
//!
//! JS 版は語の並びを 1 本の正規表現（大小文字を区別しない・英数字の語は英単語の途中に当てない）に
//! して走査する。regex には後読み・先読みが無いので、同じ順序の規則で手で走査する:
//! 各位置で、長い語から順に（同じ長さなら並べた順に）試し、最初に当たったものを採る。
//! 当たらなければ 1 文字進む。
use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;

/// 置き換えの 1 項目。`aliases` のどれかが現れたら `phrase` にする
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replacement {
    pub phrase: String,
    pub aliases: Vec<String>,
}

/// 比較用のキー。全角半角と大小文字の揺れを吸収する
fn key_of(text: &str) -> String {
    text.nfkc().collect::<String>().trim().to_lowercase()
}

/// 危ない alias を取り除く。戻り値は（使う項目, 捨てた alias の数）
///
/// - 1 文字の alias（どこにでも当たる）
/// - 辞書のどれかの語に含まれる alias（「公益」を登録すると「公益法人」が壊れる）
/// - 予約された語（「エンター」「改行」など、キーの合図になっている語）
/// - 別の項目ですでに使われている alias（どちらに直すか決められない）
pub fn validate(entries: &[Replacement], phrases: &[String], is_reserved: impl Fn(&str) -> bool) -> (Vec<Replacement>, usize) {
    let phrase_keys: Vec<String> = phrases.iter().map(|p| key_of(p)).collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut rejected = 0;
    for entry in entries {
        let mut aliases = Vec::new();
        for raw in &entry.aliases {
            let alias = raw.nfkc().collect::<String>().trim().to_string();
            let key = alias.to_lowercase();
            if alias.is_empty() {
                continue;
            }
            let unsafe_alias = alias.chars().count() < 2
                || phrase_keys.iter().any(|p| p.contains(&key))
                || is_reserved(&alias)
                || seen.contains(&key);
            if unsafe_alias {
                rejected += 1;
                continue;
            }
            seen.insert(key);
            aliases.push(alias);
        }
        if !aliases.is_empty() {
            out.push(Replacement { phrase: entry.phrase.clone(), aliases });
        }
    }
    (out, rejected)
}

/// 大小文字を区別しない比較のための畳み込み（1 文字に畳めないものはそのまま）
fn fold(c: char) -> char {
    let mut l = c.to_lowercase();
    match (l.next(), l.next()) {
        (Some(x), None) => x,
        _ => c,
    }
}

/// text の start から pattern が当たれば、当たった末尾（バイト位置）を返す
fn match_at(text: &str, start: usize, pattern: &[char]) -> Option<usize> {
    let mut it = text[start..].char_indices();
    for &p in pattern {
        let (_, c) = it.next()?;
        if fold(c) != fold(p) {
            return None;
        }
    }
    Some(it.next().map(|(i, _)| start + i).unwrap_or(text.len()))
}

/// 英数字で始まる・終わる語は、英単語の途中に当てない（`clear` を `nuclear` に当てない）
fn bounded_ok(text: &str, start: usize, end: usize, pattern: &[char]) -> bool {
    let alnum = |c: char| c.is_ascii_alphanumeric();
    if pattern.first().is_some_and(|&c| alnum(c)) && text[..start].chars().next_back().is_some_and(alnum) {
        return false;
    }
    if pattern.last().is_some_and(|&c| alnum(c)) && text[end..].chars().next().is_some_and(alnum) {
        return false;
    }
    true
}

/// 確定テキストの中の alias を正しい表記に置き換える。戻り値は（置き換えた文, 置き換えた箇所の数）
///
/// 辞書の語がすでに正しく出ている箇所は守る（語と alias を同じ並びで走査し、語に当たった箇所は
/// そのまま残す）。一度置き換えた箇所はもう一度走査しない。テキストそのものは正規化しない。
/// `entries` は [`validate`] を通したものを渡すこと。`phrases` は守る語（辞書の全語）。
pub fn apply(text: &str, entries: &[Replacement], phrases: &[String]) -> (String, usize) {
    let mut targets: HashMap<String, &str> = HashMap::new();
    let mut target_order: Vec<String> = Vec::new();
    for entry in entries {
        for alias in &entry.aliases {
            let k = alias.to_lowercase();
            if !targets.contains_key(&k) {
                target_order.push(k.clone());
            }
            targets.insert(k, &entry.phrase);
        }
    }
    if targets.is_empty() || text.is_empty() {
        return (text.to_string(), 0);
    }

    // JS 版と同じ並び: 守る語、続いて alias。重複は先に出たほうを残し、長い順（UTF-16 の長さ、同じなら元の順）
    let mut seen = HashSet::new();
    let mut patterns: Vec<String> = phrases
        .iter()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .chain(target_order)
        .filter(|p| seen.insert(p.clone()))
        .collect();
    patterns.sort_by_key(|p| std::cmp::Reverse(p.encode_utf16().count()));
    let patterns: Vec<Vec<char>> = patterns.iter().map(|p| p.chars().collect()).collect();

    let mut out = String::with_capacity(text.len());
    let mut count = 0;
    let mut i = 0;
    while i < text.len() {
        let hit = patterns.iter().find_map(|p| {
            let end = match_at(text, i, p)?;
            bounded_ok(text, i, end, p).then_some(end)
        });
        match hit {
            Some(end) => {
                let matched = &text[i..end];
                match targets.get(&matched.to_lowercase()) {
                    Some(phrase) => {
                        out.push_str(phrase);
                        count += 1;
                    }
                    None => out.push_str(matched),
                }
                i = end;
            }
            None => {
                let c = text[i..].chars().next().unwrap();
                out.push(c);
                i += c.len_utf8();
            }
        }
    }
    (out, count)
}

#[cfg(test)]
mod tests {
    // electron/replacements.test.ts と同じ試験。語はすべて架空（見本協）か公的な用語
    use super::*;

    fn entry(phrase: &str, aliases: &[&str]) -> Replacement {
        Replacement { phrase: phrase.into(), aliases: aliases.iter().map(|s| s.to_string()).collect() }
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn base() -> Replacement {
        entry("見本協", &["見本教", "みほんきょう"])
    }

    fn replace_with(text: &str, entries: &[Replacement], phrases: &[&str]) -> (String, usize) {
        let phrases = strings(phrases);
        let (r, _) = validate(entries, &phrases, |_| false);
        apply(text, &r, &phrases)
    }

    fn replace(text: &str) -> (String, usize) {
        replace_with(text, &[base()], &["見本協", "公益法人", "/clear"])
    }

    #[test]
    fn 文中の_alias_を正しい表記にする() {
        assert_eq!(replace("確か見本教の事務所があったと思います。"), ("確か見本協の事務所があったと思います。".into(), 1));
    }

    #[test]
    fn 同じ_alias_が何度出ても全部置き換える() {
        assert_eq!(replace("見本教と、みほんきょう。").0, "見本協と、見本協。");
    }

    #[test]
    fn 正しい表記はそのまま残し_数えない() {
        assert_eq!(replace("見本協が定款を公開している。"), ("見本協が定款を公開している。".into(), 0));
    }

    #[test]
    fn 置き換えた結果をもう一度置き換えない() {
        let chain = [base(), entry("別の語", &["見本協会"])];
        assert_eq!(replace_with("見本教会", &chain, &["見本協", "別の語"]).0, "見本協会");
    }

    #[test]
    fn 長い_alias_を先に当てる() {
        let entries = [entry("短", &["ほんきょ"]), entry("見本協", &["みほんきょう"])];
        assert_eq!(replace_with("みほんきょう", &entries, &["短", "見本協"]).0, "見本協");
    }

    #[test]
    fn 英字は大文字小文字を区別せず_単語の途中には当てない() {
        let entries = [entry("/clear", &["slash clear"])];
        let phrases = ["見本協", "公益法人", "/clear"];
        assert_eq!(replace_with("Slash Clear を打つ", &entries, &phrases).0, "/clear を打つ");
        assert_eq!(replace_with("xslash clearx", &entries, &phrases).0, "xslash clearx");
    }

    #[test]
    fn 正規表現の記号を含む語でも壊れない() {
        let entries = [entry("C++", &["シープラプラ"])];
        assert_eq!(replace_with("シープラプラ（C++）", &entries, &["C++"]).0, "C++（C++）");
    }

    #[test]
    fn 置き換えが無ければ元の文字列をそのまま返す() {
        assert_eq!(replace_with("今日は晴れ。", &[], &["見本協", "公益法人", "/clear"]), ("今日は晴れ。".into(), 0));
    }

    #[test]
    fn 危ない_alias_は使わない() {
        let entries = [entry("見本協", &["見", "公益", "エンター", "見本教"]), entry("別の語", &["見本教"])];
        let (r, rejected) = validate(&entries, &strings(&["見本協", "公益法人", "別の語"]), |t| t == "エンター");
        // 1 文字・辞書の語の一部・合図の語・重複の 4 つ
        assert_eq!(rejected, 4);
        assert_eq!(r, vec![entry("見本協", &["見本教"])]);
    }

    #[test]
    fn alias_は_nfkc_で揃える() {
        let (r, _) = validate(&[entry("ABC", &["ｴｰﾋﾞｰ"])], &strings(&["ABC"]), |_| false);
        assert_eq!(r, vec![entry("ABC", &["エービー"])]);
    }
}
