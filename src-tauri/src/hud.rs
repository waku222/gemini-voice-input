//! 画面下に出る小さな HUD（表示だけ。録音は持たない）
//!
//! Electron 版（electron/hud.ts）と違い、録音は Rust 側に置くので、
//! この窓は無くても口述できる。窓は Tauri の設定だけで作っている（NSPanel は使っていない）。
use crate::hud_state::Mode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tauri::{AppHandle, LogicalPosition, Manager, WebviewUrl, WebviewWindowBuilder};

/// Electron 版と同じ大きさ。中身は下寄せで描く
const WIDTH: f64 = 460.0;
const HEIGHT: f64 = 148.0;
/// 作業領域（Dock を除いた範囲）の下端からの距離。0 で Dock のすぐ上に出る
/// （中身の下にも 12px の余白がある）。96 では上すぎて邪魔だった（2026-12-14）
const MARGIN_BOTTOM: f64 = 0.0;
/// 待機に戻ってから引っ込めるまで。すぐ消すとちらつく（Electron 版の HUD_HIDE_DELAY_MS と同じ）
const HIDE_DELAY: Duration = Duration::from_millis(400);
/// 失敗の知らせは読む時間が要るので長めに出す（Electron 版の HUD_ERROR_HIDE_DELAY_MS と同じ）
const NOTICE_HIDE_DELAY: Duration = Duration::from_secs(6);

/// 引っ込める予約の世代。出し方が変わるたびに進め、古い予約を無効にする
static HIDE_GEN: AtomicU64 = AtomicU64::new(0);

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let win = WebviewWindowBuilder::new(app, "hud", WebviewUrl::App("index.html".into()))
        .title("VoiceInput HUD")
        .inner_size(WIDTH, HEIGHT)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .skip_taskbar(true)
        // フォーカスを奪うと、貼り付け先の前面アプリが変わってしまう
        .focused(false)
        .focusable(false)
        .visible(false)
        .build()?;

    // 見えるだけで触れない。下のアプリにクリックを通す
    win.set_ignore_cursor_events(true)?;
    // 起動時は出さない。口述が始まったら apply が出す（Electron 版と同じ）
    Ok(())
}

/// 文言を差し替え、出し方（[`Mode`]）に合わせて窓を出し入れする
pub fn apply(app: &AppHandle, text: &str, mode: Mode) {
    show(app, text, mode);
    let Some(w) = app.get_webview_window("hud") else { return };
    let gen = HIDE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    match mode {
        Mode::Recording | Mode::Busy | Mode::Alert | Mode::Notice => {
            // 隠れていたときだけ、カーソルのある画面へ置き直す（Electron 版の showHud と同じ）。
            // 起動後に Dock・ディスプレイの構成が変わっても隠れないようにするためでもある
            if !w.is_visible().unwrap_or(false) {
                if let Err(e) = place_bottom_center(app, &w) {
                    crate::log!("HUD", "置き直せません: {e}");
                }
            }
            // focusable(false) なので key にならず、前面のアプリは変わらない
            let _ = w.show();
            if mode == Mode::Notice {
                hide_later(w, gen, NOTICE_HIDE_DELAY);
            }
        }
        Mode::Idle => hide_later(w, gen, HIDE_DELAY),
    }
}

/// delay ののち、その間に出し方が変わっていなければ引っ込める
fn hide_later(w: tauri::WebviewWindow, gen: u64, delay: Duration) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(delay).await;
        if HIDE_GEN.load(Ordering::SeqCst) == gen {
            let _ = w.hide();
        }
    });
}

/// カーソルのある画面の下中央に置く
fn place_bottom_center(app: &AppHandle, win: &tauri::WebviewWindow) -> tauri::Result<()> {
    // tao の cursor_position は主ディスプレイの倍率で物理座標にしたもの、monitor_from_point は
    // 論理座標（CGDisplayBounds）で探す。倍率の違う画面が混ざると外れるので、論理座標に戻す
    let primary = app.primary_monitor()?;
    let primary_scale = primary.as_ref().map(|m| m.scale_factor()).unwrap_or(1.0);
    let monitor = match app.cursor_position() {
        Ok(p) => {
            let p = p.to_logical::<f64>(primary_scale);
            app.monitor_from_point(p.x, p.y)?
        }
        Err(_) => None,
    }
    .or(primary);

    let Some(monitor) = monitor else {
        return Ok(());
    };
    let scale = monitor.scale_factor();
    let area = monitor.work_area();
    let x = area.position.x as f64 / scale + (area.size.width as f64 / scale - WIDTH) / 2.0;
    let y = area.position.y as f64 / scale + area.size.height as f64 / scale - HEIGHT - MARGIN_BOTTOM;
    win.set_position(LogicalPosition::new(x, y))?;
    Ok(())
}

/// HUD の文言と状態を差し替える（何を出すかは hud_state.rs が決め、見た目は ui/index.html が決める）
fn show(app: &AppHandle, text: &str, mode: Mode) {
    if let Some(w) = app.get_webview_window("hud") {
        let text = serde_json::to_string(text).unwrap_or_default();
        let _ = w.eval(format!("window.hudUpdate && window.hudUpdate({text}, {:?})", format!("{mode:?}")));
    }
}

/// 音量メーター（0〜1）。録音中に 100ms ごとに来る
pub fn level(app: &AppHandle, v: f32) {
    if let Some(w) = app.get_webview_window("hud") {
        let _ = w.eval(format!("window.hudLevel && window.hudLevel({v:.3})"));
    }
}
