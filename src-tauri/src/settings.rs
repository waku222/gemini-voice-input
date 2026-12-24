//! 設定ファイル（Electron 版の userData の .env.local に当たるもの）
//!
//! Finder・`open` で起動した .app には、端末で設定した環境変数が届かない。そこで起動のはじめに
//! `~/Library/Application Support/VoiceInput/settings.env` を読み、`VOICE_INPUT_` で始まる
//! 設定を環境変数として入れる。以後の各モジュールは今までどおり環境変数を読む。
//! 置き場は辞書（vocabulary.json）と同じフォルダ（トレイの「設定フォルダを開く」で開く）。
//! Electron 版の .env.local とはファイルを分ける（両方を同時に動かしても F8 を取り合わないため）。
//!
//! 書き方は 1 行に `名前=値`。`#` で始まる行と空行は読み飛ばす。値は "…" か '…' で囲んでもよい。
//! 囲まない値は ` #` から後を説明として捨てる。同じ名前が 2 行あれば後の行が勝つ（dotenv と同じ）。
//! 端末から渡した環境変数のほうを優先する（Electron 版の dotenv と同じ）。
//! NUL を含む行は読み飛ばす（set_var が panic するため。2026-12-15 の 2 者レビュー）。
//! 秘密（API キー）は書かない。`VOICE_INPUT_` で始まらない名前は無視する。
//!
//! 例（F8 へ移るとき）:
//!   VOICE_INPUT_PTT_KEYCODE=100
use std::path::PathBuf;

/// 受け付ける名前の頭
const PREFIX: &str = "VOICE_INPUT_";

pub fn path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home).join("Library/Application Support/VoiceInput/settings.env")
}

/// 1 行を読む。設定でなければ None
fn parse_line(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let line = line.strip_prefix("export ").unwrap_or(line);
    let (name, value) = line.split_once('=')?;
    let name = name.trim();
    if !name.starts_with(PREFIX) || name.len() == PREFIX.len() {
        return None;
    }
    if line.contains('\0') {
        return None;
    }
    let value = value.trim();
    let quoted = ['"', '\''].iter().find_map(|q| value.strip_prefix(*q).and_then(|v| v.strip_suffix(*q)));
    let value = match quoted {
        Some(v) => v,
        // 囲んでいない値の ` #` から後は説明
        None => value.split_once(" #").map_or(value, |(v, _)| v).trim_end(),
    };
    Some((name.to_string(), value.to_string()))
}

/// 設定の一覧。同じ名前は後の行が勝つ
fn parse(body: &str) -> Vec<(String, String)> {
    let body = body.strip_prefix('\u{feff}').unwrap_or(body);
    let mut out: Vec<(String, String)> = Vec::new();
    for (name, value) in body.lines().filter_map(parse_line) {
        out.retain(|(n, _)| *n != name);
        out.push((name, value));
    }
    out
}

/// 設定ファイルを読み、まだ入っていない環境変数に入れる。入れた名前を返す（ログ用）。
/// ほかのスレッドが環境変数を読み始める前（起動のはじめ）に呼ぶこと
pub fn load() -> Result<Vec<String>, String> {
    let file = path();
    let body = match std::fs::read_to_string(&file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(format!("{} を読めません: {e}", file.display())),
    };
    let mut applied = Vec::new();
    for (name, value) in parse(&body) {
        if std::env::var_os(&name).is_some() {
            continue;
        }
        std::env::set_var(&name, value);
        applied.push(name);
    }
    Ok(applied)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 設定の行だけを読む() {
        let body = "# 試作の設定\n\nVOICE_INPUT_PTT_KEYCODE=100\nexport VOICE_INPUT_HOTKEY=\"Control+Option+V\"\nVOICE_INPUT_TAIL_MS = '120'\nGEMINI_API_KEY=秘密\nVOICE_INPUT_=x\nこわれた行\n";
        assert_eq!(
            parse(body),
            vec![
                ("VOICE_INPUT_PTT_KEYCODE".to_string(), "100".to_string()),
                ("VOICE_INPUT_HOTKEY".to_string(), "Control+Option+V".to_string()),
                ("VOICE_INPUT_TAIL_MS".to_string(), "120".to_string()),
            ]
        );
    }

    #[test]
    fn 説明_重複_bom_nul_を扱う() {
        let body = "\u{feff}VOICE_INPUT_TAIL_MS=120 # 少し短く\nVOICE_INPUT_HOTKEY=\"A #B\"\nVOICE_INPUT_TAIL_MS=100\nVOICE_INPUT_ENTER_KEY=0\0\n";
        assert_eq!(
            parse(body),
            vec![
                ("VOICE_INPUT_HOTKEY".to_string(), "A #B".to_string()),
                ("VOICE_INPUT_TAIL_MS".to_string(), "100".to_string()),
            ]
        );
    }
}
