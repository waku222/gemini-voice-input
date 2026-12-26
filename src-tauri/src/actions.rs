//! 口述テキストを「貼り付け」と「キー送出」の列にする
//! （Electron 版から写したもの）
//!
//! - 文として丸ごと「エンター」の箇所を独立した行にする（VERBATIM では文字のまま届く）
//! - 最後の行が合図の語なら貼らずに Return キーを送る。途中の行なら落とす（前後の改行が残る）
//! - 文中の改行は Return にしない。モデルは話の区切りで勝手に段落を分けるので、
//!   Return にするとチャットが文の途中で送信される
//!
//! 環境変数 VOICE_INPUT_ENTER_KEY=0 で合図の語も Return に変えず、そのまま貼る（Electron 版と同じ）。
use crate::key_phrases::is_key_phrase;
use crate::verbatim::tidy;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// クリップボード経由で貼り付ける
    Text(String),
    /// Return キーを送る
    Return,
}

/// 文の区切り（この直後から次の文が始まる）
const BREAKS: &[char] = &['。', '！', '？', '!', '?', '\n'];

/// 確定テキストを整える。空白と疑問符を整え、「エンター」だけの文を独立した行にする
pub fn tidy_verbatim(text: &str) -> String {
    let text = tidy(text);
    // JS 版の /(?<=^|[。！？!?\n])[^。！？!?\n]+[。．.！？!?]?/gu と同じ切り方:
    // 区切りでない文字の連なり＋直後の句点 1 つ（あれば）を 1 文とみなす
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if BREAKS.contains(&chars[i]) {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && !BREAKS.contains(&chars[i]) {
            i += 1;
        }
        if i < chars.len() && chars[i] != '\n' {
            i += 1; // 句点を文に含める
        }
        let sentence: String = chars[start..i].iter().collect();
        if is_key_phrase(&sentence) {
            out.push('\n');
            out.push_str(sentence.trim());
            out.push('\n');
        } else {
            out.push_str(&sentence);
        }
    }
    out
}

fn enter_key_enabled() -> bool {
    std::env::var("VOICE_INPUT_ENTER_KEY").as_deref() != Ok("0")
}

/// 確定テキスト（tidy_verbatim と辞書の置き換えの後）を実行する順の列にする
pub fn to_actions(text: &str) -> Vec<Action> {
    to_actions_with(text, enter_key_enabled())
}

fn to_actions_with(text: &str, enter_key: bool) -> Vec<Action> {
    let mut actions = Vec::new();
    if !enter_key {
        if !text.is_empty() {
            actions.push(Action::Text(text.to_string()));
        }
        return actions;
    }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<&str> = normalized.split('\n').collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    // 最後の行が丸ごと「エンター」だった。貼らずにキーを送る
    let last = lines.last().is_some_and(|l| is_key_phrase(l));
    if last {
        lines.pop();
    }
    let body = lines.into_iter().filter(|l| !is_key_phrase(l)).collect::<Vec<_>>().join("\n");
    if !body.trim().is_empty() {
        actions.push(Action::Text(body));
    }
    if last {
        actions.push(Action::Return);
    }
    actions
}

/// Return キーを除いた列と、除いたものがあったかを返す（確定していない文を貼るとき用）
pub fn without_return(actions: Vec<Action>) -> (Vec<Action>, bool) {
    let before = actions.len();
    let list: Vec<Action> = actions.into_iter().filter(|a| *a != Action::Return).collect();
    let held = list.len() < before;
    (list, held)
}

/// 列の中の貼り付けぶんだけをつなぐ（貼らずにクリップボードに残すとき・履歴に控えるとき用）
pub fn joined_text(actions: &[Action]) -> String {
    actions
        .iter()
        .map(|a| match a {
            Action::Text(t) => t.as_str(),
            Action::Return => "\n",
        })
        .collect()
}

#[cfg(test)]
mod tests {
    // Electron 版の「エンター」の試験と同じ。入力は 2026-10-04 に VERBATIM で実際に返ってきた形
    use super::*;

    #[test]
    fn 文中の_エンター_は改行になる() {
        let text = tidy_verbatim("1 行 目 です 。 エンター 。 2 行 目 です 。");
        assert_eq!(to_actions_with(&text, true), vec![Action::Text("1行目です。\n2行目です。".into())]);
    }

    #[test]
    fn 文末の_エンター_は_return_キーになる() {
        let text = tidy_verbatim("明日の会議は 10 時からです 。 エンター 。");
        assert_eq!(to_actions_with(&text, true), vec![Action::Text("明日の会議は10時からです。".into()), Action::Return]);
    }

    #[test]
    fn エンター_とだけ言ったら_return_キーだけを送る() {
        assert_eq!(to_actions_with(&tidy_verbatim("エンター。"), true), vec![Action::Return]);
    }

    #[test]
    fn 文の一部の_エンター_には触らない() {
        let text = "エンターキーを押してください。";
        assert_eq!(tidy_verbatim(text), text);
    }

    #[test]
    fn モデルが入れた段落の改行は_return_にしない() {
        let text = "予定です。\n\nもうほとんど終わりました。";
        assert_eq!(to_actions_with(text, true), vec![Action::Text(text.into())]);
    }

    #[test]
    fn 無効にすると合図の語もそのまま貼る() {
        assert_eq!(to_actions_with("エンター", false), vec![Action::Text("エンター".into())]);
    }

    #[test]
    fn 確定していない文では_return_を除く() {
        let list = to_actions_with(&tidy_verbatim("資料を送ります。エンター。"), true);
        assert_eq!(without_return(list), (vec![Action::Text("資料を送ります。".into())], true));
        assert_eq!(without_return(vec![Action::Return]), (vec![], true));
        let text = vec![Action::Text("あ".into())];
        assert_eq!(without_return(text.clone()), (text, false));
    }

    #[test]
    fn 貼り付けぶんをつなぐ() {
        assert_eq!(joined_text(&[Action::Text("あ".into()), Action::Return, Action::Text("い".into())]), "あ\nい");
    }
}
