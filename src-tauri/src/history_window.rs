//! 口述の履歴を見る窓（electron/history-window.ts と components/History.tsx・app/page.tsx を写したもの）
//!
//! トレイから開く。起動時には出さない。閉じても終了しない。録音は窓が無くてもできる。
//! 中身は ui/history.html。窓の側から呼ぶ命令（history_list など）は下の #[tauri::command]。
//! 状態と履歴の変化は、HUD と同じく eval で窓の関数を呼んで流す。
use crate::actions::Action;
use crate::history::{self, History};
use crate::hud_state::Mode;
use crate::log;
use crate::paste::Paster;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

const LABEL: &str = "history";

/// 最後に出した状態（窓を開いたときに最初に出すため）
static LAST_STATUS: Mutex<Option<(String, Mode)>> = Mutex::new(None);

/// 履歴の窓を開く（既にあれば前面へ）
pub fn open(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.unminimize();
        let _ = w.show();
        // Dock に出していないので、アプリごと前面に出さないと窓が上がってこない（set_focus が行う）
        let _ = w.set_focus();
        return;
    }
    let built = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("history.html".into()))
        .title("口述の履歴")
        .inner_size(720.0, 640.0)
        .min_inner_size(480.0, 360.0)
        .build();
    match built {
        Ok(w) => {
            let _ = w.set_focus();
        }
        Err(e) => log!("History", "窓を開けません: {e}"),
    }
}

fn eval(app: &AppHandle, js: String) {
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.eval(js);
    }
}

/// 状態を窓の上の帯に出す
pub fn status(app: &AppHandle, text: &str, mode: Mode) {
    let label = crate::hud_state::short_label(text, mode);
    *LAST_STATUS.lock().unwrap_or_else(|e| e.into_inner()) = Some((label.clone(), mode));
    eval(app, format!("window.statusUpdate && window.statusUpdate({}, {:?})", json!(label), format!("{mode:?}")));
}

/// 履歴が変わったら窓に流すよう繋ぐ
pub fn watch(app: &AppHandle, history: &History) {
    let app = app.clone();
    history.on_change(move |list| {
        eval(&app, format!("window.historyUpdate && window.historyUpdate({})", history::to_json(list)));
    });
}

#[tauri::command]
pub fn history_list(history: tauri::State<'_, Arc<History>>) -> Value {
    history::to_json(&history.list())
}

#[tauri::command]
pub fn app_status() -> Value {
    match LAST_STATUS.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        Some((label, mode)) => json!({ "label": label, "mode": format!("{mode:?}") }),
        None => json!({ "label": "起動中…", "mode": "Idle" }),
    }
}

#[tauri::command]
pub fn history_copy(id: u64, history: tauri::State<'_, Arc<History>>) -> Result<(), String> {
    let entry = history.find(id).ok_or("履歴が見つかりません")?;
    objc2::rc::autoreleasepool(|_| crate::paste::copy(&entry.text))?;
    log!("History", "履歴をクリップボードにコピーしました");
    Ok(())
}

/// 直前に使っていたアプリへ貼る。押した時点では自分の窓が前面なので、引っ込めてから貼る
#[tauri::command]
pub async fn history_paste(id: u64, app: AppHandle) -> Result<(), String> {
    let entry = app.state::<Arc<History>>().find(id).ok_or("履歴が見つかりません")?;
    let paster = app.try_state::<Paster>().map(|p| p.inner().clone()).ok_or("口述の準備がまだです")?;
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.hide();
    }
    let _ = app.hide();
    // 前面の入れ替わりは非同期。待たずに貼ると自分がまだ前面のことがある（Electron 版と同じ 250ms）
    tokio::time::sleep(Duration::from_millis(250)).await;
    let target = crate::clipboard::frontmost_pid();
    let result = paster.run(vec![Action::Text(entry.text)], target).await;
    if let Err(e) = &result {
        log!("History", "貼り直せません: {e}");
    }
    result
}

#[tauri::command]
pub fn history_clear(history: tauri::State<'_, Arc<History>>) {
    history.clear();
}

#[tauri::command]
pub fn toggle_recording(app: AppHandle) {
    crate::tray::toggle(&app);
}
