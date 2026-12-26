# Gemini Live を SDK なしで使う

`src-tauri/src/gemini_live.rs` は、Google の公式 SDK（`@google/genai`）を使わずに、WebSocket で
Gemini Live API と直接やりとりしている。ここには、その手順と、作る途中ではまった点を書く。

電文の形は、公式 SDK の送受信を横取りして採取したものを正とした（`scripts/capture-live.mjs`）。
確かめたモデルは `gemini-3.5-transcribe-live` と、後継の `gemini-transcribe-live-1`（2026-12 時点）。
API の仕様は変わりうるので、公式の文書とあわせて読むこと。

## 接続先

```
wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?key=<API キー>
```

キーは URL のクエリに載る。接続のエラーの文言に URL が入ることがあるので、ログに出す前に必ず伏せる
（`redact`）。不正なキーで試すと、接続の直後に Close（`1007 API key not valid`）が返った（上の 2 つのモデルとも）。

## 手順

押しっぱなしの口述 1 回が、接続 1 本に当たる。

1. 接続して `setup` を送る
2. `setupComplete` が届くまで、ほかのものを送らない
3. `activityStart` を送る（発話の始まり）
4. 音声を送る（16kHz・16bit・モノラル・リトルエンディアンの PCM を base64 にしたもの。100ms ぶんずつ）
5. `activityEnd` を送る（発話の終わり）
6. 確定結果（`inputTranscription`）を、`generationComplete` が届くまで連結する
7. 閉じる

### setup

```json
{
  "setup": {
    "model": "models/gemini-transcribe-live-1",
    "generationConfig": { "responseModalities": ["TEXT"] },
    "inputAudioTranscription": {
      "languageCodes": ["ja-JP"],
      "mode": "VERBATIM",
      "customVocabulary": ["語1", "語2"]
    },
    "realtimeInputConfig": { "automaticActivityDetection": { "disabled": true } }
  }
}
```

- **自動の発話検出（VAD）は切る。** 押しっぱなしなので、発話の区切りは手元で分かる。区切りを
  `activityStart`・`activityEnd` でこちらから宣言する
- `customVocabulary` は辞書の語。空のときはキーごと付けない

### 送るもの

```json
{ "realtimeInput": { "activityStart": {} } }
{ "realtimeInput": { "audio": { "data": "<base64>", "mimeType": "audio/pcm;rate=16000" } } }
{ "realtimeInput": { "activityEnd": {} } }
```

### 届くもの

```json
{ "setupComplete": {} }
{ "serverContent": { "interimInputTranscription": { "text": "話している途中の" } } }
{ "serverContent": { "inputTranscription": { "text": "確定した文。" } } }
{ "serverContent": { "generationComplete": true } }
```

- `interimInputTranscription` は仮結果。試した範囲（手動 VAD で 1 回の発話）では、録音の先頭からの累積が届いた
- `inputTranscription` は確定結果。公式の解説では、`VERBATIM` は区切りごとに届くものを連結し、`SMART` は
  累積で届くものに置き換える。このアプリは `VERBATIM` なので、`generationComplete` まで連結する
  （測った範囲では、どれも 1 通で届いた）

## はまった点

### サーバの電文は Binary のメッセージで届く

中身は UTF-8 の JSON だが、採取した範囲では、WebSocket のメッセージの種類はすべて Binary だった。
Text のメッセージだけを見ていると、何も届いていないように見える。Text も Binary も同じように JSON として読む（`frame_text`）。

### 声が無いとき、`generationComplete` が届かなかった

無音と雑音を 3 秒ずつ送ると、40 秒待っても確定結果も `generationComplete` も届かなかった。黙ったまま
押して離すたびに上限まで待ち、失敗として扱うのでは使いにくい。

そこで、`activityEnd` の時点で文字（仮結果か確定結果）がまだ一度も届いていなければ、短い猶予（1.2 秒）だけ
待ち、届かなければ「話していない」とみなして静かに閉じる。猶予の間に届いたら、通常の上限まで延ばす（`finish`）。

「一定より長く録ったのに文字が無ければ待たない」という判定は使えなかった。接続が遅れた口述
（次の項）では、長く録っていても、離した時点でまだ 1 文字も届いていないことがあるため。

### 音声をまとめて送ると、確定が遅れる

キーを押してから接続が成り立つまでの音声は、手元にためておき、`setupComplete` のあとにまとめて送る。
このとき、`activityEnd` から確定までの時間は、まとめて送った音声が長いほど延びた
（2026-12、`gemini-transcribe-live-1`）。

| 音声の長さ | まとめて送る | 実時間で送る |
|---|---|---|
| 4 秒 | 1.23〜1.37 秒 | 0.24〜0.38 秒 |
| 12 秒 | 3.26〜3.59 秒 | 0.33〜0.38 秒 |
| 17.1 秒 | 約 4.7 秒 | — |

別の Mac で測ったときは、4 秒で約 1.9 秒、12 秒で約 4.8 秒かかった。

そこで、送った音声の長さが `activityStart` からの実時間を上回っているぶん（`backlog`）だけ、猶予と上限を延ばす。

### `audioStreamEnd` は要らない

[API リファレンス](https://aistudio.google.com/api-reference/live)に "This should only be sent when
automatic activity detection is enabled" とあり、自動 VAD のときに送るものと明記されている。手動 VAD で、
送る場合と送らない場合を 20 回ずつ比べると、確定結果の文はどちらも同じで、送って速くなる様子も
無かった（確定までの中央値は、送ると 202 ミリ秒、送らないと 162 ミリ秒）。そこで、送っていない（`live_check --stream-end` で送る側を試せる）。

### 確定が間に合わないとき

確定の待ちには上限を置いている（2.5 秒＋音声 1 秒あたり 25 ミリ秒、最大 10 秒。まとめて送ったぶんは
さらに延ばす）。上限に間に合わなければ、最後に届いた仮結果（録音の先頭からの累積）を使う。
仮結果は末尾が欠けていることがあるので、文末が「エンター」でも Return キーは送らない。

確定結果の途中で接続が閉じられたとき（`generationComplete` が来ていない）は、途中までの文を完全な文として
貼らず、履歴に控えるだけにしている。

### 口述ごとに接続する

Live API のセッションには時間の上限があり、つなぎっぱなしにすると、上限の前の張り直しや `goAway` の扱いが
要る。口述ごとに接続して終わったら閉じる形にすると、張り直しが要らない。`goAway` が届いたときは、
切断として扱うだけにしている。

代わりに、押してから接続が成り立つまでの音声を手元にためる仕組みが要る（上の「まとめて送った音声」）。
40 回つないだ試験では、接続を始めてから `setupComplete` が届くまでの中央値は
約 200 ミリ秒（163〜389 ミリ秒）だった（2026-12、`gemini-transcribe-live-1`）。

### 小さな電文が遅れないようにする

`activityEnd` のような小さな電文が、直前の送信の ACK 待ちで遅れないよう、ソケットの Nagle を切っている
（`connect_async_with_config` の第 3 引数）。

## VERBATIM と SMART

`inputAudioTranscription.mode` には、聞こえたとおりに書き起こす `VERBATIM` と、言いよどみや言い直しを
整える `SMART` がある。このアプリは `VERBATIM` を使う。

`SMART` では、「A ではなくて B」という対比の「A ではなくて」が消えることがあった。
`systemInstruction` に削らないよう書いて 3 回送っても、結果は同じだった。意味が変わってしまうので、`VERBATIM` にして、整形は手元で行っている。

`VERBATIM` の日本語には空白が入る。`gemini-transcribe-live-1` では数字や英字の前後に入り（`3 階`・`AI ナビ`）、
前のモデルでは語の間にも入った（`1 行 目 です 。`）。日本語の文字に接する空白を
詰めて（`verbatim.rs` の `tidy_spaces`）、そのあとで辞書の置き換えを掛けている。

## 試す

マイクを使わずに、WAV を送って確かめる CLI がある。リポジトリの直下から始める。

```bash
scripts/build-sidecar.sh       # 同梱する Swift の補助を作る（無いと cargo build が止まる）
scripts/make-fixtures.sh       # macOS の say で、合成音声の WAV を作る
cd src-tauri
cargo build --release --example live_check
```

API キーを環境変数に入れる。次の 1 行だけを先に実行し、キーを貼り付けて Enter を押す（画面には出ない。
コマンドの行にキーを直接書くと、シェルの履歴に残りうる）。

```bash
read -s GEMINI_API_KEY && export GEMINI_API_KEY
```

そのあと、同じシェルで試す。

```bash
target/release/examples/live_check ../scripts/fixtures/short.wav --repeat 5
```

`--burst`（音声を待たずにまとめて送る）、`--silent`（渡した WAV に声が無いものとして結果を判定する）、
`--bad-key`（不正なキー）などで、上に書いた場合を再現できる。`--silent` は音声を無音にするものではないので、
声の無い WAV を別に用意する。文字が届かなかったときは、猶予で閉じたのか、`generationComplete` が
届いたのかを分けて表示する。
