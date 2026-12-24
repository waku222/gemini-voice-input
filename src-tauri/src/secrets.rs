//! API キーの取り出しと保管（③）
//!
//! 解決の順序は Electron 版と同じ: 環境変数 GEMINI_API_KEY → Keychain。
//! Keychain の項目は試作用に分ける（Electron 版の「VoiceInput Safe Storage」には触れない）。
//!
//! Keychain を読み書きするのは同梱の補助 `key-helper`（native/key-helper/main.swift）。
//! 本体が直接読むと、自己署名の証明書では項目の partition_id が本体の cdhash になり、作り直す
//! たびに確認のダイアログが出ていた。補助は作り直さないので cdhash が変わらない（2026-12-15）。
//! 補助は親が本体でなければ答えない（守れる範囲は native/key-helper/main.swift の冒頭）。
//!
//! 移行: 補助の項目が「無い」ときだけ、前の項目（本体が直接書いたもの）を読み、補助へ写す。
//! このとき前の項目の確認が 1 回出る（「常に許可」でも「許可」でもよい）。前の項目は消さない。
//! 補助が「読めない」（拒否・エラー）ときは前の項目に戻らない。新しいキーに替えたあとで
//! 古いキーに巻き戻すことになるため（2026-12-15 の 2 者レビュー）。写すときも、補助の項目が
//! すでにあれば上書きしない（save-if-absent）。
use crate::log;
use security_framework::passwords::get_generic_password;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// 前の項目（本体が直接書いていたもの）
const LEGACY_SERVICE: &str = "com.waku222.voiceinput.poc";
const LEGACY_ACCOUNT: &str = "gemini-api-key";
/// 値を入れ忘れたときの目印（ひな型のままの値。Electron 版と同じ）
const PLACEHOLDER: &str = "REPLACE_ME";
/// key-helper の終了コード: 保存されていない
const NOT_FOUND: i32 = 3;

fn normalize(value: &str) -> Option<String> {
    let v = value.trim();
    (!v.is_empty() && v != PLACEHOLDER).then(|| v.to_string())
}

fn helper() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("実行ファイルの場所が分かりません: {e}"))?;
    let path = exe.with_file_name("key-helper");
    if path.exists() {
        Ok(path)
    } else {
        Err(format!("{} がありません", path.display()))
    }
}

/// 補助を起動する。キーは環境変数で渡さない（GEMINI_API_KEY を継がせない）
fn helper_command(arg: &str) -> Result<Command, String> {
    let mut cmd = Command::new(helper()?);
    cmd.arg(arg).env_remove("GEMINI_API_KEY");
    Ok(cmd)
}

/// 補助の標準エラーの 1 行目（補助は決まった文言しか書かないが、念のため長さも抑える）
fn reason(code: Option<i32>, stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line: String = text.lines().next().unwrap_or("").chars().take(200).collect();
    format!("終了コード {}: {line}", code.map_or("なし".to_string(), |c| c.to_string()))
}

/// 補助から読む。保存されていなければ Ok(None)。空・壊れた値も「読めない」とする（無いとは区別する）
fn helper_get() -> Result<Option<String>, String> {
    let out = helper_command("get")?.output().map_err(|e| format!("key-helper を起動できません: {e}"))?;
    match out.status.code() {
        Some(0) => String::from_utf8(out.stdout)
            .ok()
            .as_deref()
            .and_then(normalize)
            .map(Some)
            .ok_or_else(|| "保存された値が空か壊れています".to_string()),
        Some(NOT_FOUND) => Ok(None),
        code => Err(reason(code, &out.stderr)),
    }
}

/// 補助に保存させる（値は標準入力で渡し、引数にもログにも出さない）。mode は save か save-if-absent
fn helper_save(mode: &str, value: &str) -> Result<(), String> {
    let mut child = helper_command(mode)?
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("key-helper を起動できません: {e}"))?;
    // 書き込みに失敗しても（補助が先に終わったなど）必ず待ち、補助の理由を優先して返す
    let written = child.stdin.take().map(|mut stdin| stdin.write_all(format!("{value}\n").as_bytes()));
    let out = child.wait_with_output().map_err(|e| format!("key-helper が終わりません: {e}"))?;
    if !out.status.success() {
        return Err(reason(out.status.code(), &out.stderr));
    }
    match written {
        Some(Err(e)) => Err(format!("key-helper に渡せません: {e}")),
        _ => Ok(()),
    }
}

/// 前の項目を読む（本体の cdhash が partition_id に無ければ確認のダイアログが出る）
/// 「無い」と「読めない」（拒否・ロック中など）を分けてログに残す（レビュー C5）
fn legacy_get() -> Option<String> {
    /// errSecItemNotFound
    const NOT_FOUND_STATUS: i32 = -25300;
    match get_generic_password(LEGACY_SERVICE, LEGACY_ACCOUNT) {
        Ok(bytes) => {
            let value = String::from_utf8(bytes).ok().as_deref().and_then(normalize);
            if value.is_none() {
                log!("Secrets", "前の項目の値が空か壊れています");
            }
            value
        }
        Err(e) if e.code() == NOT_FOUND_STATUS => {
            log!("Secrets", "前の項目もありません（scripts/save-api-key.sh で保存してください）");
            None
        }
        Err(e) => {
            log!("Secrets", "前の項目を読めません（{e}）");
            None
        }
    }
}

pub fn resolve() -> Option<(String, &'static str)> {
    if let Some(v) = std::env::var("GEMINI_API_KEY").ok().as_deref().and_then(normalize) {
        return Some((v, "環境変数"));
    }
    match helper_get() {
        Ok(Some(v)) => return Some((v, "Keychain（key-helper）")),
        Ok(None) => log!("Secrets", "key-helper の項目がまだありません。前の項目から写します"),
        Err(e) => {
            log!("Secrets", "key-helper から読めません（{e}）。古いキーに戻さないよう、前の項目は読みません");
            return None;
        }
    }
    let value = legacy_get()?;
    match helper_save("save-if-absent", &value) {
        Ok(()) => log!("Secrets", "前の項目のキーを key-helper の項目へ写しました（次からは確認が出ません）"),
        Err(e) => log!("Secrets", "key-helper の項目へ写せません: {e}"),
    }
    Some((value, "Keychain（前の項目）"))
}

/// `--save-api-key`: 標準入力の 1 行目を、補助を通して Keychain に保存して終わる
pub fn save_from_stdin() -> Result<(), String> {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).map_err(|e| format!("標準入力を読めません: {e}"))?;
    let value = normalize(&line).ok_or("API キーが空、または REPLACE_ME のままです")?;
    helper_save("save", &value).map_err(|e| format!("Keychain に保存できません: {e}"))
}
