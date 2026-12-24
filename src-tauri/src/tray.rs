//! メニューバーのアイコンとメニュー（electron/tray.ts を写したもの）
//!
//! アイコンは Electron 版と同じマイク（録音中は赤い丸。tray_icon.rs）。
//! メニュー: 状態（押せない）／録音を開始・停止／口述の履歴…／履歴を消去／
//! 設定フォルダを開く（辞書の vocabulary.json の置き場）／ログフォルダを開く／終了
use crate::history::History;
use crate::history_window;
use crate::hud_state::Mode;
use crate::log;
use crate::ptt::Ptt;
use std::sync::{Arc, Mutex};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, Wry};
use tokio::sync::mpsc::UnboundedSender;

/// メニューのうち、状態で書き換える項目
struct Items {
    status: MenuItem<Wry>,
    toggle: MenuItem<Wry>,
    /// いま出しているアイコンが録音中のものか（同じものを出し直してちらつかせない）
    recording: Mutex<Option<bool>>,
}

/// トレイ・窓から口述の制御へ「録音の開始／停止」を送る口（キー監視と同じ道を通す）
pub struct PttSender(pub UnboundedSender<Ptt>);

/// 状態を口述の制御へ送る。まだ口述の準備ができていなければ何もしない
pub fn toggle(app: &AppHandle) {
    match app.try_state::<PttSender>() {
        Some(tx) => {
            let _ = tx.0.send(Ptt::Toggle);
        }
        None => log!("Tray", "口述の準備がまだなので、録音の開始を受けられません"),
    }
}

fn open_folder(path: std::path::PathBuf) {
    let _ = std::fs::create_dir_all(&path);
    if let Err(e) = std::process::Command::new("/usr/bin/open").arg(&path).env_remove("GEMINI_API_KEY").spawn() {
        log!("Tray", "フォルダを開けません: {e}");
    }
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let status = MenuItem::with_id(app, "status", "起動中…", false, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", "録音を開始", true, None::<&str>)?;
    let history = MenuItem::with_id(app, "history", "口述の履歴…", true, None::<&str>)?;
    let clear = MenuItem::with_id(app, "clear", "履歴を消去", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", "設定フォルダを開く", true, None::<&str>)?;
    let logs = MenuItem::with_id(app, "logs", "ログフォルダを開く", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "VoiceInput を終了", true, None::<&str>)?;
    let sep = || PredefinedMenuItem::separator(app);
    let menu = Menu::with_items(app, &[&status, &toggle, &sep()?, &history, &clear, &sep()?, &settings, &logs, &sep()?, &quit])?;

    let builder = TrayIconBuilder::with_id("main")
        .tooltip("VoiceInput")
        .menu(&menu)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "toggle" => self::toggle(app),
            "history" => history_window::open(app),
            "clear" => app.state::<Arc<History>>().clear(),
            "settings" => {
                if let Some(dir) = crate::vocabulary::path().parent() {
                    open_folder(dir.to_path_buf());
                }
            }
            "logs" => open_folder(crate::log::dir()),
            "quit" => app.exit(0),
            _ => {}
        });
    builder.build(app)?;
    app.manage(Items { status, toggle, recording: Mutex::new(None) });
    set_icon(app, false);
    Ok(())
}

/// 待機中（マイク）か録音中（赤い丸）のアイコンにする
fn set_icon(app: &AppHandle, recording: bool) {
    let Some(items) = app.try_state::<Items>() else { return };
    if *items.recording.lock().unwrap() == Some(recording) {
        return;
    }
    let Some(tray) = app.tray_by_id("main") else { return };
    let result = tray.with_inner_tray_icon(move |t| {
        if recording {
            t.set_icon(Some(crate::tray_icon::recording()))
        } else {
            t.set_icon_templated(Some(crate::tray_icon::idle()))
        }
    });
    match result.map_err(|e| e.to_string()).and_then(|r| r.map_err(|e| e.to_string())) {
        // 替えられたときだけ覚える（失敗したら次の更新で替え直す）
        Ok(()) => *items.recording.lock().unwrap() = Some(recording),
        Err(e) => log!("Tray", "アイコンを替えられません: {e}"),
    }
}

/// 状態の文言と、録音を開始／停止の項目を書き換える
pub fn status(app: &AppHandle, text: &str, mode: Mode) {
    let Some(items) = app.try_state::<Items>() else { return };
    let _ = items.status.set_text(crate::hud_state::short_label(text, mode));
    let busy = matches!(mode, Mode::Recording);
    let _ = items.toggle.set_text(if busy { "録音を停止" } else { "録音を開始" });
    set_icon(app, busy);
}
