//! Gemini Live を Rust から直接話す検証用の CLI
//!
//! 使い方（キーは環境変数。Keychain もマイクも使わない）:
//!   GEMINI_API_KEY=… src-tauri/target/release/examples/live_check <WAV> [--repeat N] [--silent]
//!   … --silent（声の無い音声。「声なし」を成功、文字が出たら失敗に数える。既定は声のある音声で、
//!   「声なし」は失敗に数える。猶予で閉じたか generationComplete が届いたかも表示する）／--stream-end（audioStreamEnd も送る。アプリは送らない）／
//!   --burst（音声を待たずにまとめて送る。接続が離したあとに成立したときのアプリと同じ）／
//!   --bad-key（わざと不正なキー）／--endpoint <wss://…>（接続先の差し替え）／
//!   --vocab（アプリと同じ辞書ファイルを読んで送り、確定文に整形と置き換えをかけた結果も出す）
//!
//! WAV は 16kHz・モノラル・16bit（scripts/make-fixtures.sh が作る）。
//! アプリと同じく 100ms ぶんずつ、実時間のペースで送る。
#[path = "../src/gemini_live.rs"]
mod gemini_live;
#[allow(dead_code)]
#[path = "../src/resample.rs"]
mod resample;
#[allow(dead_code)]
#[path = "../src/log.rs"]
mod log;
#[path = "../src/key_phrases.rs"]
mod key_phrases;
#[path = "../src/replacements.rs"]
mod replacements;
#[path = "../src/verbatim.rs"]
mod verbatim;
#[allow(dead_code)]
#[path = "../src/vocabulary.rs"]
mod vocabulary;

use gemini_live::{Error, Options, BYTES_PER_SECOND};
use std::time::{Duration, Instant};

/// 100ms ぶん
const CHUNK: usize = BYTES_PER_SECOND / 10;

/// WAV を読み、16kHz・16bit・モノラルの PCM にする。
/// 16kHz・16bit・モノラル以外は、マイクと同じ経路（モノラル化 → resample::To16k）を通す
fn read_wav_pcm(path: &str) -> Vec<u8> {
    let buf = std::fs::read(path).unwrap_or_else(|e| panic!("{path} を読めません: {e}"));
    let chunk = |id: &[u8]| {
        let pos = buf.windows(4).skip(12).position(|w| w == id).unwrap_or_else(|| panic!("WAV に {:?} がありません", id)) + 12;
        let size = u32::from_le_bytes(buf[pos + 4..pos + 8].try_into().unwrap()) as usize;
        &buf[pos + 8..(pos + 8 + size).min(buf.len())]
    };
    let fmt = chunk(b"fmt ");
    let format = u16::from_le_bytes([fmt[0], fmt[1]]);
    let channels = u16::from_le_bytes([fmt[2], fmt[3]]) as usize;
    let rate = u32::from_le_bytes(fmt[4..8].try_into().unwrap()) as usize;
    let bits = u16::from_le_bytes([fmt[14], fmt[15]]);
    let data = chunk(b"data");
    if rate == 16_000 && channels == 1 && bits == 16 {
        return data.to_vec();
    }
    // 3 = IEEE float。0xFFFE（拡張形式）で 32bit なら float とみなす（afconvert の LEF32）
    let samples: Vec<f32> = if format == 3 || (format == 0xFFFE && bits == 32) {
        data.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect()
    } else {
        data.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / i16::MAX as f32).collect()
    };
    println!("入力: {rate}Hz {channels}ch {bits}bit → モノラル化して 16kHz に変換します");
    let mut r = resample::To16k::new(rate);
    let mut out = Vec::new();
    // マイクのコールバックと同じく小分けに入れる（512 フレームずつ）
    for piece in samples.chunks(512 * channels) {
        r.push(&resample::downmix(piece, channels), &mut out);
    }
    r.finish(&mut out);
    out.iter().flat_map(|s| s.to_le_bytes()).collect()
}

struct Args {
    wav: String,
    repeat: usize,
    stream_end: bool,
    bad_key: bool,
    endpoint: Option<String>,
    silent: bool,
    burst: bool,
    vocab: bool,
}

fn parse_args() -> Args {
    let mut it = std::env::args().skip(1);
    let mut a = Args { wav: String::new(), repeat: 1, stream_end: false, bad_key: false, endpoint: None, silent: false, burst: false, vocab: false };
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--repeat" => a.repeat = it.next().and_then(|v| v.parse().ok()).expect("--repeat には数を"),
            "--stream-end" => a.stream_end = true,
            "--silent" => a.silent = true,
            "--burst" => a.burst = true,
            "--vocab" => a.vocab = true,
            "--bad-key" => a.bad_key = true,
            "--endpoint" => a.endpoint = it.next(),
            _ => a.wav = arg,
        }
    }
    // 差し替えた接続先には、利用者の実際の辞書（社名や人名が入りうる）を送らない
    if a.vocab && a.endpoint.is_some() {
        eprintln!("--vocab と --endpoint は一緒に使えません（実際の辞書を差し替えた接続先へ送らないため）。");
        std::process::exit(2);
    }
    if a.wav.is_empty() {
        eprintln!("使い方: live-check <WAV> [--repeat N] [--silent] [--burst] [--stream-end] [--bad-key] [--endpoint URL] [--vocab]");
        std::process::exit(2);
    }
    a
}

#[tokio::main]
async fn main() {
    let args = parse_args();
    // 差し替えた接続先には本物のキーを送らない。回線断の試験は偽のキーで足りる
    let api_key = if args.bad_key || args.endpoint.is_some() {
        "AIzaInvalidKeyForTesting000000000000000".to_string()
    } else {
        std::env::var("GEMINI_API_KEY").unwrap_or_else(|_| {
            eprintln!("環境変数 GEMINI_API_KEY がありません。");
            std::process::exit(2);
        })
    };
    let pcm = read_wav_pcm(&args.wav);
    println!(
        "音声: {}（{:.1} 秒）／audioStreamEnd: {}／{} 回",
        args.wav,
        pcm.len() as f64 / BYTES_PER_SECOND as f64,
        if args.stream_end { "送る" } else { "送らない" },
        args.repeat
    );

    let vocab = if args.vocab { vocabulary::load() } else { vocabulary::Vocabulary::default() };
    if args.vocab {
        println!("辞書: {} 語（置き換え {} 項目）", vocab.phrases.len(), vocab.replacements.len());
    }
    let opts = Options {
        api_key,
        vocabulary: if args.vocab { vocab.phrases.clone() } else { vec!["サンプルAIナビ".into(), "品質管理委員会".into()] },
        send_stream_end: args.stream_end,
        endpoint: args.endpoint.clone(),
    };

    let mut texts: Vec<String> = Vec::new();
    let mut flushes: Vec<u128> = Vec::new();
    let mut failures = 0;
    let mut no_speech = 0;
    // 声なしのうち、generationComplete が届いた回数
    let mut completed_empty = 0;

    for i in 1..=args.repeat {
        let t0 = Instant::now();
        let mut session = match gemini_live::connect(&opts).await {
            Ok(s) => s,
            Err(e) => {
                println!("[{i}] {e}（{}ms）", t0.elapsed().as_millis());
                failures += 1;
                continue;
            }
        };
        let connect_ms = t0.elapsed().as_millis();

        let mut interims = 0;
        let mut last_interim = String::new();
        let result: Result<_, Error> = async {
            session.activity_start().await?;
            for chunk in pcm.chunks(CHUNK) {
                while let Some(ev) = session.try_event() {
                    match ev {
                        gemini_live::Event::Interim(t) => {
                            interims += 1;
                            last_interim = t;
                        }
                        // 送信中に閉じられたら、そこで失敗にする。続けると理由が失われるうえ、
                        // 受信が終わったあとの try_event は Closed を返し続けるので抜けられない
                        gemini_live::Event::Closed(reason) => return Err(Error::Closed(reason)),
                        _ => {} // Session が貯めている
                    }
                }
                // 受信を見てから送る（閉じられたあとに送ると、理由でなく送信のエラーが出る）
                session.send_audio(chunk).await?;
                if !args.burst {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
            session.finish(|t| { interims += 1; last_interim = t.to_string(); }).await
        }
        .await;

        match result {
            Ok(done) if !done.heard => {
                let ms = done.flush.as_millis();
                if done.complete {
                    println!("[{i}] 声なし: 文字が無いまま generationComplete が届きました（{ms}ms）");
                    completed_empty += 1;
                } else {
                    println!("[{i}] 声なし: 猶予のあいだ文字も generationComplete も届かず、こちらから閉じました（{ms}ms）");
                }
                no_speech += 1;
            }
            Ok(done) => {
                println!(
                    "[{i}] 接続 {connect_ms}ms／確定 {}ms（{} 通）／仮結果 {interims} 回（最後: {last_interim:?}）\n    {}",
                    done.flush.as_millis(),
                    done.pieces,
                    done.text
                );
                flushes.push(done.flush.as_millis());
                if args.vocab {
                    let (fixed, count) = replacements::apply(&verbatim::tidy(&done.text), &vocab.replacements, &vocab.phrases);
                    println!("    → 整形・置き換え後（{count} か所）: {fixed}");
                }
                texts.push(done.text);
            }
            Err(e) => {
                println!("[{i}] {e}");
                failures += 1;
            }
        }
    }

    // まとめ: 失敗の数、文の揺れ、確定までの時間
    let mut distinct = texts.clone();
    distinct.sort();
    distinct.dedup();
    flushes.sort();
    println!("\n─── まとめ ───");
    println!("成功 {}／失敗 {failures}／声なし {no_speech}", texts.len());
    if no_speech > 0 {
        println!("声なしの内訳: 猶予で閉じた {}／generationComplete が届いた {completed_empty}", no_speech - completed_empty);
    }
    if !flushes.is_empty() {
        println!(
            "確定まで: 最小 {}ms／中央値 {}ms／最大 {}ms",
            flushes[0],
            flushes[flushes.len() / 2],
            flushes[flushes.len() - 1]
        );
    }
    println!("異なる文: {} 種", distinct.len());
    for t in &distinct {
        println!("  {} 回: {t}", texts.iter().filter(|x| *x == t).count());
    }
    // 期待と違う結果も失敗に数える（声のある音声で「声なし」、声の無い音声で文字が出た）
    let unexpected = if args.silent { texts.len() } else { no_speech };
    if failures > 0 || unexpected > 0 {
        println!("期待と違う結果: {unexpected} 回（{}）", if args.silent { "声の無い音声で文字が出た" } else { "声のある音声で声なし" });
        std::process::exit(1);
    }
}
