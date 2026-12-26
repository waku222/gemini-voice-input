//! Gemini Live（gemini-transcribe-live-1）と WebSocket で直接話す
//!
//! 公式 SDK が肩代わりしていた手順を自前で行う。電文の形は、今の SDK の送受信を
//! scripts/capture-live.mjs で採取したものを正とした（2026-12-14 に gemini-3.5-transcribe-live で採り、
//! 2026-12-26 に gemini-transcribe-live-1 で採り直して同じ形だった）:
//!
//! - URL は `…/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?key=…`
//! - 最初に `setup` を送り、`setupComplete` を受けるまで他は送らない
//! - サーバの電文はすべて Binary のメッセージ（中身は UTF-8 の JSON）で届いた。Text も同じに扱う
//! - 確定結果（`inputTranscription`）のあとに `generationComplete` が来る。確定は複数通に
//!   分かれうるので、`generationComplete` まで連結する
//! - `audioStreamEnd` は、API リファレンスに自動 VAD のときだけ送ると明記がある
//!   （https://aistudio.google.com/api-reference/live）。手動 VAD で送っても送らなくても、
//!   確定結果の文は同じだった。ここでは送るかを呼び出し側で選べるようにしてある
//!
//! キーは URL のクエリに載るので、エラーの文言からは必ず伏せる（[`Error`] の Display）。
//!
//! 気をつけていること:
//! - 受信は録音中も含めてすべて [`Session`] が受け、確定結果はここに貯める（読み捨てない）
//! - [`Session`] を落とすと受信タスクも止め、ソケットを閉じる（捨てた口述の接続を残さない）
//! - 送信にも上限時間を置く（回線が黙って止まったときに口述が永久に終わらないのを防ぐ）
//! - 確定は `generationComplete` を受けて初めて完了とする（途中で切れたら貼らない）
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::{timeout, Instant};
use tokio_tungstenite::tungstenite::Message;

pub const MODEL: &str = "gemini-transcribe-live-1";
const ENDPOINT: &str = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
/// 接続（setupComplete まで）の上限。SDK は永久に待つので自前で打ち切る（Electron 版と同じ）
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// 確定待ちの上限 = 基本 + 音声 1 秒あたりの猶予、天井あり（Electron 版と同じ決め方）
const FLUSH_BASE_MS: u64 = 2_500;
const FLUSH_PER_SECOND_MS: u64 = 25;
const FLUSH_CAP_MS: u64 = 10_000;
/// activityEnd の時点で文字がまだ一度も届いていなければ、これだけ待って届かなければ
/// 話していないとみなして閉じる（無音・雑音の各 3 秒では、40 秒待っても generationComplete が
/// 届かなかった。2026-12-26。待ち続けると上限で失敗になる）。
/// 最初の仮結果は発話開始から最大 1.36 秒（旧モデルの Electron 版のログ）。
/// 届いたら上限（flush_limit）まで延ばす。Electron 版と同じ
const NO_SPEECH_GRACE: Duration = Duration::from_millis(1_200);
/// 16kHz × 16bit モノラル
pub const BYTES_PER_SECOND: usize = 16_000 * 2;
/// 1 通の送信の上限。100ms ぶんの音声は約 4KB なので、これで止まるなら回線が止まっている
const SEND_TIMEOUT: Duration = Duration::from_secs(3);
/// 捨てるときに Close を送る上限
const CLOSE_TIMEOUT: Duration = Duration::from_millis(300);

#[derive(Debug)]
pub enum Error {
    /// 接続できない・setupComplete が上限内に来ない
    Connect(String),
    /// 接続後に閉じられた・通信が壊れた
    Closed(String),
    /// 確定結果が上限内に揃わない。interim は最後に届いた仮結果（録音の先頭からの累積）
    FlushTimeout { partial: String, interim: String },
    /// 確定結果の途中で閉じられた（generationComplete が来ていない）
    Incomplete { partial: String, reason: String },
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Connect(m) => write!(f, "接続できません: {m}"),
            Error::Closed(m) => write!(f, "接続が閉じられました: {m}"),
            // 口述の中身はログに出さない。文字数だけ
            Error::FlushTimeout { partial, interim } => write!(
                f,
                "確定結果が揃いませんでした（確定 {}・仮結果 {}）",
                crate::log::chars(partial),
                crate::log::chars(interim)
            ),
            Error::Incomplete { partial, reason } => {
                write!(f, "確定結果の途中で閉じられました: {reason}（確定 {}）", crate::log::chars(partial))
            }
        }
    }
}

/// サーバから届いたもののうち、呼び出し側が使うもの
#[derive(Debug, Clone)]
pub enum Event {
    /// 録音の先頭からの累積の仮結果
    Interim(String),
    /// 確定結果の一片
    Final(String),
    /// このターンの確定結果が出揃った
    GenerationComplete,
    /// 閉じられた（理由）
    Closed(String),
}

#[derive(Clone)]
pub struct Options {
    pub api_key: String,
    pub vocabulary: Vec<String>,
    /// activityEnd のあとに audioStreamEnd も送るか
    pub send_stream_end: bool,
    /// 接続先の差し替え（回線断の試験用）。None なら本物
    pub endpoint: Option<String>,
}

type Sink = futures_util::stream::SplitSink<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    Message,
>;

pub struct Session {
    sink: Sink,
    events: mpsc::UnboundedReceiver<Event>,
    /// 受信タスク。Session を落としたら止める（ソケットの読み側はこのタスクが握っている）
    recv_task: tokio::task::AbortHandle,
    send_stream_end: bool,
    sent_bytes: usize,
    /// 届いた確定結果（録音中に届いたものも含む）
    finals: String,
    pieces: usize,
    /// generationComplete を受けたか
    complete: bool,
    /// 中身のある仮結果か確定結果を一度でも受けたか
    heard: bool,
    /// 最後に届いた中身のある仮結果（確定が間に合わないときの退避先）
    last_interim: String,
    /// activityStart を送った時刻（保留音声をまとめて送ったぶんの遅れを測る）
    live_at: Option<Instant>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.recv_task.abort();
    }
}

/// エラーの文言からキーを伏せる
fn redact(message: String, key: &str) -> String {
    if key.is_empty() { message } else { message.replace(key, "<KEY>") }
}

fn setup_message(vocabulary: &[String]) -> Value {
    let mut transcription = json!({ "languageCodes": ["ja-JP"], "mode": "VERBATIM" });
    if !vocabulary.is_empty() {
        transcription["customVocabulary"] = json!(vocabulary);
    }
    json!({ "setup": {
        "model": format!("models/{MODEL}"),
        "generationConfig": { "responseModalities": ["TEXT"] },
        "inputAudioTranscription": transcription,
        // 自動 VAD は使わない。発話の切れ目はこちらで宣言する（理由は docs/gemini-live.md の「setup」）
        "realtimeInputConfig": { "automaticActivityDetection": { "disabled": true } },
    }})
}

/// 受信した JSON を Event に直す。setupComplete は Ok(None) ではなく別に扱う
fn parse(value: &Value) -> Vec<Event> {
    let mut out = Vec::new();
    if let Some(c) = value.get("serverContent") {
        if let Some(t) = c.pointer("/interimInputTranscription/text").and_then(Value::as_str) {
            out.push(Event::Interim(t.to_string()));
        }
        if let Some(t) = c.pointer("/inputTranscription/text").and_then(Value::as_str) {
            out.push(Event::Final(t.to_string()));
        }
        if c.get("generationComplete").and_then(Value::as_bool) == Some(true) {
            out.push(Event::GenerationComplete);
        }
    }
    if value.get("goAway").is_some() {
        out.push(Event::Closed("goAway を受けました".into()));
    }
    out
}

fn frame_text(msg: &Message) -> Option<&str> {
    match msg {
        Message::Text(t) => Some(t.as_str()),
        Message::Binary(b) => std::str::from_utf8(b).ok(),
        _ => None,
    }
}

/// 接続して setup を送り、setupComplete まで待つ
pub async fn connect(opts: &Options) -> Result<Session, Error> {
    let key = opts.api_key.clone();
    let url = format!("{}?key={key}", opts.endpoint.as_deref().unwrap_or(ENDPOINT));

    let fut = async {
        // Nagle を切る（小さな activityEnd が前の送信の ACK 待ちで遅れないように）
        let (ws, _) = tokio_tungstenite::connect_async_with_config(url.as_str(), None, true)
            .await
            .map_err(|e| Error::Connect(redact(e.to_string(), &key)))?;
        let (mut sink, mut stream) = ws.split();

        let setup = setup_message(&opts.vocabulary).to_string();
        sink.send(Message::text(setup))
            .await
            .map_err(|e| Error::Connect(redact(e.to_string(), &key)))?;

        // setupComplete を待つ。その前に閉じられたら理由を返す（鍵が不正なときはここ）
        loop {
            match stream.next().await {
                Some(Ok(Message::Close(frame))) => {
                    let reason = frame.map(|f| format!("{} {}", f.code, f.reason)).unwrap_or_default();
                    return Err(Error::Connect(redact(reason, &key)));
                }
                Some(Ok(msg)) => {
                    if let Some(text) = frame_text(&msg) {
                        if let Ok(v) = serde_json::from_str::<Value>(text) {
                            if v.get("setupComplete").is_some() {
                                break;
                            }
                        }
                    }
                }
                Some(Err(e)) => return Err(Error::Connect(redact(e.to_string(), &key))),
                None => return Err(Error::Connect("setupComplete の前に切れました".into())),
            }
        }
        Ok((sink, stream))
    };

    let (sink, mut stream) = timeout(CONNECT_TIMEOUT, fut)
        .await
        .map_err(|_| Error::Connect(format!("タイムアウト（{}ms）", CONNECT_TIMEOUT.as_millis())))??;

    // 受信は別タスクで読み、Event にして渡す
    let (tx, rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        while let Some(item) = stream.next().await {
            match item {
                Ok(Message::Close(frame)) => {
                    let reason = frame.map(|f| format!("{} {}", f.code, f.reason)).unwrap_or_default();
                    let _ = tx.send(Event::Closed(redact(reason, &key)));
                    return;
                }
                Ok(msg) => {
                    if let Some(v) = frame_text(&msg).and_then(|t| serde_json::from_str::<Value>(t).ok()) {
                        for ev in parse(&v) {
                            if tx.send(ev).is_err() {
                                return; // 受け手（Session）が無くなった
                            }
                        }
                    }
                }
                Err(e) => {
                    let _ = tx.send(Event::Closed(redact(e.to_string(), &key)));
                    return;
                }
            }
        }
        let _ = tx.send(Event::Closed("(理由なし)".into()));
    });

    Ok(Session {
        sink,
        events: rx,
        recv_task: task.abort_handle(),
        send_stream_end: opts.send_stream_end,
        sent_bytes: 0,
        finals: String::new(),
        pieces: 0,
        complete: false,
        heard: false,
        last_interim: String::new(),
        live_at: None,
    })
}

impl Session {
    async fn send_json(&mut self, value: Value) -> Result<(), Error> {
        match timeout(SEND_TIMEOUT, self.sink.send(Message::text(value.to_string()))).await {
            Ok(r) => r.map_err(|e| Error::Closed(e.to_string())),
            Err(_) => Err(Error::Closed(format!("送信が {}ms 止まりました", SEND_TIMEOUT.as_millis()))),
        }
    }

    /// 発話区間の始まり。これを送るまでの音声はサーバに処理されない
    pub async fn activity_start(&mut self) -> Result<(), Error> {
        self.send_json(json!({ "realtimeInput": { "activityStart": {} } })).await?;
        self.live_at = Some(Instant::now());
        Ok(())
    }

    /// 送った音声の長さが、activityStart からの実時間をどれだけ上回っているか。
    /// 接続が遅れて保留音声をまとめて送ったとき、サーバはそのぶん遅れて文字を返す
    fn backlog(&self) -> Duration {
        let sent = Duration::from_secs_f64(self.sent_bytes as f64 / BYTES_PER_SECOND as f64);
        let since = self.live_at.map(|t| t.elapsed()).unwrap_or_default();
        sent.saturating_sub(since)
    }

    /// 16kHz・16bit・モノラル・リトルエンディアンの PCM を送る
    pub async fn send_audio(&mut self, pcm: &[u8]) -> Result<(), Error> {
        self.sent_bytes += pcm.len();
        let data = base64::engine::general_purpose::STANDARD.encode(pcm);
        self.send_json(json!({ "realtimeInput": { "audio": { "data": data, "mimeType": "audio/pcm;rate=16000" } } }))
            .await
    }

    /// 確定結果を貯め、呼び出し側へはそのまま返す
    fn absorb(&mut self, ev: Event) -> Event {
        match &ev {
            Event::Final(t) => {
                self.finals.push_str(t);
                // 空の確定は数えない（Electron 版も空は無視する）
                if !t.trim().is_empty() {
                    self.pieces += 1;
                    self.heard = true;
                }
            }
            Event::Interim(t) if !t.trim().is_empty() => {
                self.heard = true;
                self.last_interim.clone_from(t);
            }
            Event::GenerationComplete => self.complete = true,
            _ => {}
        }
        ev
    }

    /// 次の受信を待つ（録音中に select! の腕として使う。キャンセルしても取りこぼさない）。
    /// 受信が終わっていたら Closed を返す
    pub async fn next_event(&mut self) -> Event {
        let ev = self.events.recv().await.unwrap_or_else(|| Event::Closed("受信が終わりました".into()));
        self.absorb(ev)
    }

    /// 受信を1つ取る（検証用の CLI が録音中に仮結果を見るため）。まだ無ければ None。
    /// 受信が終わっていたら Closed を返す
    #[allow(dead_code)] // examples/live_check.rs が使う
    pub fn try_event(&mut self) -> Option<Event> {
        let ev = match self.events.try_recv() {
            Ok(ev) => ev,
            Err(mpsc::error::TryRecvError::Empty) => return None,
            Err(mpsc::error::TryRecvError::Disconnected) => Event::Closed("受信が終わりました".into()),
        };
        Some(self.absorb(ev))
    }

    /// 口述を捨てるときに呼ぶ。Close を送ってから落とす（落とせば受信タスクも止まる）
    pub async fn close(mut self) {
        let _ = timeout(CLOSE_TIMEOUT, self.sink.send(Message::Close(None))).await;
    }

    /// 送った音声の長さから決める確定待ちの上限
    pub fn flush_limit(&self) -> Duration {
        let seconds = self.sent_bytes as u64 / BYTES_PER_SECOND as u64;
        Duration::from_millis((FLUSH_BASE_MS + seconds * FLUSH_PER_SECOND_MS).min(FLUSH_CAP_MS))
    }

    /// 発話区間を閉じ、確定結果を generationComplete まで連結して返す。
    /// 仮結果は on_interim に渡す。generationComplete の前に閉じられたら、確定の一部を
    /// 受けていても Err（途中までの文を完全なものとして貼らない）
    pub async fn finish(mut self, mut on_interim: impl FnMut(&str)) -> Result<Finished, Error> {
        if self.complete {
            // 手動 VAD では activityEnd の前に完了しない見込み（未確認）。来ていたら次の完了を待つ
            self.complete = false;
        }
        self.send_json(json!({ "realtimeInput": { "activityEnd": {} } })).await?;
        if self.send_stream_end {
            self.send_json(json!({ "realtimeInput": { "audioStreamEnd": true } })).await?;
        }
        let ended = Instant::now();
        // まとめて送った保留音声があれば、そのぶん猶予も上限も延ばす。まとめて送ると確定が
        // 遅れる（live_check --burst、2026-12-26: 4 秒で 1.23〜1.37 秒、12 秒で 3.26〜3.59 秒、
        // 17.1 秒で約 4.7 秒。実時間で送れば 0.4 秒以内。別の Mac では 12 秒で約 4.8 秒かかった）
        let backlog = self.backlog();
        let limit = ended + self.flush_limit() + backlog;
        // 文字がまだ届いていなければ、まず猶予だけ待つ。受信キューに溜まっている分は、
        // 下のループが判定の前に取り込む
        let mut deadline = if self.heard { limit } else { (ended + NO_SPEECH_GRACE + backlog).min(limit) };

        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match timeout(left, self.next_event()).await {
                Err(_) if !self.heard => {
                    // 猶予のあいだ文字が届かなかった。話していないとみなして閉じる（失敗にしない）
                    self.close().await;
                    return Ok(Finished { text: String::new(), pieces: 0, flush: ended.elapsed(), heard: false, complete: false });
                }
                Err(_) if deadline < limit => deadline = limit, // 猶予の間に文字が届いた。上限まで延ばす
                Err(_) => {
                    return Err(Error::FlushTimeout {
                        partial: std::mem::take(&mut self.finals),
                        interim: std::mem::take(&mut self.last_interim),
                    })
                }
                Ok(Event::Interim(t)) => on_interim(&t),
                Ok(Event::Final(_)) => {} // absorb で貯めた
                Ok(Event::GenerationComplete) => break,
                Ok(Event::Closed(reason)) => {
                    if self.pieces > 0 {
                        return Err(Error::Incomplete { partial: std::mem::take(&mut self.finals), reason });
                    }
                    return Err(Error::Closed(reason));
                }
            }
        }
        let flush = ended.elapsed();
        let text = std::mem::take(&mut self.finals);
        let pieces = self.pieces;
        let heard = self.heard;
        self.close().await;
        Ok(Finished { text, pieces, flush, heard, complete: true })
    }
}

pub struct Finished {
    pub text: String,
    /// 確定結果が何通に分かれて届いたか
    pub pieces: usize,
    /// activityEnd から generationComplete まで（文字が届かなかったときは閉じるまで）
    pub flush: Duration,
    /// 中身のある文字が届いたか。false なら話していないとみなす
    pub heard: bool,
    /// generationComplete を受けて終わったか。false なら猶予のあいだ文字が届かずに閉じた
    pub complete: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_は採取した電文と同じ形() {
        let v = setup_message(&["サンプルAIナビ".into(), "品質管理委員会".into()]);
        let expected: Value = serde_json::from_str(r#"{"setup":{"model":"models/gemini-transcribe-live-1","generationConfig":{"responseModalities":["TEXT"]},"inputAudioTranscription":{"languageCodes":["ja-JP"],"mode":"VERBATIM","customVocabulary":["サンプルAIナビ","品質管理委員会"]},"realtimeInputConfig":{"automaticActivityDetection":{"disabled":true}}}}"#).unwrap();
        assert_eq!(v, expected);
    }

    #[test]
    fn 受信の解釈() {
        let ev = parse(&serde_json::from_str(r#"{"serverContent":{"inputTranscription":{"text":"確認します。"}}}"#).unwrap());
        assert!(matches!(ev.as_slice(), [Event::Final(t)] if t == "確認します。"));
        let ev = parse(&serde_json::from_str(r#"{"serverContent":{"generationComplete":true}}"#).unwrap());
        assert!(matches!(ev.as_slice(), [Event::GenerationComplete]));
        let ev = parse(&serde_json::from_str(r#"{"serverContent":{},"voiceActivity":{"type":"ACTIVITY_END"}}"#).unwrap());
        assert!(ev.is_empty());
    }

    #[test]
    fn キーを伏せる() {
        assert_eq!(redact("bad url ?key=abc123".into(), "abc123"), "bad url ?key=<KEY>");
    }
}
