//! VoiceInput（Tauri 版。Electron 版から移し、2026-12-16 に正式版にした）
//!
//! 引数:
//!   --no-hud        HUD の窓を作らない（メモリの切り分け用）
//!   --save-api-key  標準入力の 1 行目を Keychain に保存して終わる（scripts/save-api-key.sh から使う）
//!
//! 環境変数（試験で切り替えるもの）:
//!   VOICE_INPUT_MIC    always（既定）| press … マイクの持ち方
//!   VOICE_INPUT_PASTE  osascript（既定）| cgevent … Cmd+V の送り方
//!
//! 環境変数（Electron 版と同じ名前のもの）:
//!   VOICE_INPUT_PTT_KEYCODE   押しっぱなしで見るキーコード（既定 101 = F9。100 = F8）
//!   VOICE_INPUT_ENTER_TAP_MS  離した直後の短い押下を Enter とみなす窓（既定 400・0 で無効）
//!   VOICE_INPUT_ENTER_KEY     0 で「エンター」を Return キーに変えず、そのまま貼る
//!   VOICE_INPUT_TAIL_MS・VOICE_INPUT_TAIL_ADAPTIVE  離したあとの余白（tail.rs）
//!   VOICE_INPUT_HOTKEY_MODE・VOICE_INPUT_HOTKEY      トグル方式（hotkey.rs）
//!
//! .app には端末の環境変数が届かないので、同じ名前の設定を
//! ~/Library/Application Support/VoiceInput/settings.env に書ける（settings.rs）
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod clipboard;
mod dictate;
mod dictation;
mod gemini_live;
mod history;
mod history_window;
mod hotkey;
mod hud;
mod hud_state;
mod key_phrases;
mod log;
mod paste;
mod permissions;
mod ptt;
mod recorder;
mod replacements;
mod resample;
mod secrets;
mod settings;
mod silence_watch;
mod tail;
mod tray;
mod tray_icon;
mod turns;
mod verbatim;
mod vocabulary;

use std::sync::Arc;
use tauri::Manager;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--save-api-key") {
        match secrets::save_from_stdin() {
            Ok(()) => {
                println!("API キーを Keychain に保存しました（key-helper の項目 com.waku222.voiceinput.poc.key-helper）");
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }
    // 二重起動を防ぐ（レビュー C7）。キー監視と貼り付けが 2 重になる。ロックはプロセスが終われば外れる
    let Some(_lock) = single_instance() else {
        eprintln!("VoiceInput はすでに起動しています");
        std::process::exit(0);
    };
    let with_hud = !args.iter().any(|a| a == "--no-hud");
    // 設定ファイルは、ほかのスレッドが環境変数を読み始める前に入れる
    let settings = settings::load();
    log::init();
    log!("Main", "起動しました（pid {}）", std::process::id());
    match settings {
        Ok(names) if names.is_empty() => {}
        Ok(names) => log!("Main", "設定ファイルから読みました: {}", names.join(", ")),
        Err(e) => log!("Main", "{e}"),
    }
    // panic は標準エラーにしか出ず、open で起動するとどこにも残らない。ログにも書く
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log!("Panic", "{info}");
        default_hook(info);
    }));

    tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .setup(move |app| {
            // Dock に出さない（Info.plist の LSUIElement と同じ扱いを実行時にも）
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            // 口述の履歴。ディスクには保存しない
            let history = Arc::new(history::History::default());
            history_window::watch(app.handle(), &history);
            app.manage(history);
            tray::create(app.handle())?;
            if with_hud {
                hud::create(app.handle())?;
            }
            let handle = app.handle().clone();
            // 許可の要求は答えを待つので、別スレッドで順に行ってから口述を始める
            std::thread::spawn(move || start(handle));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            history_window::history_list,
            history_window::app_status,
            history_window::history_copy,
            history_window::history_paste,
            history_window::history_clear,
            history_window::toggle_recording,
        ])
        .build(tauri::generate_context!())
        .expect("VoiceInput の起動に失敗しました")
        .run(|app, event| match event {
            // 常駐アプリなので、窓が全部閉じても終わらせない（終了はトレイのメニューから）
            tauri::RunEvent::ExitRequested { code: None, api, .. } => api.prevent_exit(),
            tauri::RunEvent::Exit => ptt::stop(),
            // もう一度起動された（Finder・Spotlight から開いた）。Dock が無いので、これを履歴を開く入口にする
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => history_window::open(app),
            _ => {}
        });
}

/// 起動中の印のファイルにロックをかける。ほかが握っていれば None
fn single_instance() -> Option<std::fs::File> {
    let dir = settings::path().parent()?.to_path_buf();
    let _ = std::fs::create_dir_all(&dir);
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("voice-input.lock")).ok()?;
    match file.try_lock() {
        Ok(()) => Some(file),
        Err(std::fs::TryLockError::WouldBlock) => None,
        // ロックそのものが使えない（ファイルシステムの都合）なら、起動は止めない
        Err(std::fs::TryLockError::Error(_)) => Some(file),
    }
}

/// 許可をまとめて求め、キーを読み、キー監視と口述を始める
fn start(app: tauri::AppHandle) {
    let mic = permissions::request_mic();
    let ax = permissions::accessibility_trusted(true);
    let automation = match paste::Method::from_env() {
        paste::Method::Osascript => Some(permissions::request_automation()),
        paste::Method::CgEvent => None,
    };
    log!("Main", "許可: マイク {mic:?}／アクセシビリティ {ax}／オートメーション {automation:?}");

    let Some((api_key, source)) = secrets::resolve() else {
        log!("Main", "API キーを読めません（無ければ scripts/save-api-key.sh で保存。理由は上の [Secrets] の行）");
        hud::apply(&app, "API キーを読めません（ログを確かめてください）", hud_state::Mode::Alert);
        return;
    };
    log!("Main", "API キー: {source} から読みました");

    let recorder = recorder::Recorder::new(recorder::MicMode::from_env());
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    // トレイ・履歴の窓からの録音の開始／停止も、キー監視と同じ道で口述の制御へ送る
    app.manage(tray::PttSender(tx.clone()));
    // トグル方式を選んでいれば、キー監視は張らない（口述の制御がショートカットを登録する）
    if !hotkey::toggle_only() {
        ptt::spawn(tx);
    }
    tauri::async_runtime::spawn(dictation::controller(app, rx, recorder, api_key, mic == permissions::Mic::Authorized));
}
