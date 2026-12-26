# VoiceInput

macOS のメニューバーに常駐する、日本語向けの音声入力アプリ。
**キーを押している間だけ録音し、離すと、いま使っているアプリのカーソル位置に文字が入る。**

文字起こしは Google の Gemini Live API（`gemini-transcribe-live-1`）。Tauri 2 と Rust で書いてあり、
公式 SDK を使わずに WebSocket で直接つないでいる。

- ビルド済みのアプリは配っていない。自分の Mac でビルドして使う
- 動かすには自分の Gemini API キーが要る
- 作者が毎日使っている道具をそのまま出したもので、確認は Apple Silicon の Mac だけ

## できること

- **押しっぱなしで口述**（既定は F9。離して 0.3〜0.8 秒ほどで貼り付く）
- 画面下の小さな HUD に、状態・音量メーター・話している途中の文字を出す（口述の間だけ）
- **辞書**: 固有名詞や専門用語を登録すると認識されやすくなる。別の表記に化けた語を戻す置き換えもできる
- 文末で「エンター」と言うと Return キーを送る。離した直後にキーを軽く押しても Return
  （確定が間に合わず途中の聞き取りを貼ったときは、「エンター」の Return を送らない）
- 口述の履歴（直近 50 件。コピー・貼り直し。ディスクには保存しない）
- 貼り付けのあと、クリップボードを元の内容に戻す（画像なども含めて）
- パスワードの入力中（Secure Input）は貼らない。押したときと前面のアプリが変わっていたら貼らずにクリップボードに残す
- 無音が続いたら HUD で知らせる（マイク本体のミュートに気づける）
- アクセシビリティの許可が無いときは、グローバルショートカットのトグル方式に自動で切り替わる

## 知っておくこと

- **口述の音声と、辞書に登録した語は、Google の Gemini API に送られる。** 無料枠で使うと、送った内容が
  Google の製品の改善に使われることがある。扱いは Google の利用規約で確かめること
- 料金の目安は 1 分あたり約 0.0064 ドル（2026-12-16 に Google の料金ページで確認した単価から計算。
  1 日 30 分を月 20 日使って 4 ドル弱）。単価は変わるので、使う前に <https://ai.google.dev/pricing> を見ること
- 認識する言語は日本語（`ja-JP`）に固定してある
- ログ（`~/Library/Logs/VoiceInput/voice-input.log`）に口述の中身は書かない。書くのは文字数だけ
- API キーは Keychain に入れる。自己署名の証明書で使うための割り切りがあるので、
  [docs/signing-and-keychain.md](docs/signing-and-keychain.md) の「守れる範囲」を読んでおくこと
- Keychain の項目は、サービス名が `com.waku222.voiceinput.poc.key-helper`、アカウントが `gemini-api-key`
  （キーチェーンアクセスの一覧には「VoiceInput（Gemini API キー）」の名前で出る）。`poc` は試作のときの
  名前で、変えると保存済みのキーを読めなくなるので、そのままにしている。この項目が無いときだけ、
  試作の版が書いた項目（サービス名 `com.waku222.voiceinput.poc`）も読む（新しく使う人には無い）
- 脆弱性を見つけたときの連絡先は [SECURITY.md](SECURITY.md)

## 要るもの

- macOS 13 以降（確認したのは Apple Silicon）
- Xcode のコマンドラインツール（`swiftc` と `codesign` を使う。`xcode-select --install`）
- Rust（<https://rustup.rs/>）
- Tauri CLI 2.13.1（`cargo install tauri-cli --version 2.13.1 --locked`）
- Gemini API キー（Google AI Studio <https://aistudio.google.com/apikey> で作る）

## セットアップ

リポジトリを clone して、その中で行う。

```bash
# 1. 署名用の証明書を作る（その Mac で初回だけ。管理者パスワードを聞かれる）
scripts/make-signing-cert.sh

# 2. 同梱する Swift の補助（キー監視・Keychain）をビルドする
scripts/build-sidecar.sh

# 3. アプリをビルドする
cd src-tauri
cargo tauri build --bundles app

# 4. /Applications に置く
ditto target/release/bundle/macos/VoiceInput.app /Applications/VoiceInput.app
cd ..

# 5. API キーを Keychain に保存する（キーを尋ねられる。入力は表示されない）
scripts/save-api-key.sh

# 6. 起動する
open /Applications/VoiceInput.app
```

初回の起動で、macOS が許可を求める。

| 許可 | 何に使うか | 出方 |
|---|---|---|
| マイク | 録音 | 起動時にダイアログ |
| オートメーション（System Events） | 貼り付け（⌘V）と Return キーを送る | 起動時にダイアログ |
| アクセシビリティ | 押しっぱなしのキーを監視する | システム設定 > プライバシーとセキュリティ > アクセシビリティ で VoiceInput を手でオンにする |

アクセシビリティをオンにすると、起動し直さなくても押しっぱなしが使えるようになる。
ログイン時に自動で起動したいときは、システム設定 > 一般 > ログイン項目 に VoiceInput を足す。

証明書を作る理由と、手順 1 を飛ばせない理由は [docs/signing-and-keychain.md](docs/signing-and-keychain.md)。

## 使い方

1. 文字を入れたい場所にカーソルを置く
2. **F9 を押したまま話す**（HUD が出る）
3. 離すと、少しして文字が入る

Apple のキーボードで F キーが特殊機能（音量・再生など）に割り当てられているときは、fn（地球儀）＋F9 で押す。
別のキーにしたいときは下の `VOICE_INPUT_PTT_KEYCODE` を使う。マウスやトラックボールのボタンに
そのキーを割り当てると、手元のボタンで口述できる。

メニューバーのマイクのアイコンから、録音の開始・停止、履歴の窓、設定フォルダ、ログフォルダを開ける。

## 設定

`~/Library/Application Support/VoiceInput/settings.env` に `名前=値` の形で書き、アプリを起動し直す
（メニューバーのアイコン >「設定フォルダを開く」）。`VOICE_INPUT_` で始まる名前だけを読む。

| 名前 | 既定 | 内容 |
|---|---|---|
| `VOICE_INPUT_PTT_KEYCODE` | `101`（F9） | 押しっぱなしで見るキーコード。`100` で F8、`97` で F6 |
| `VOICE_INPUT_HOTKEY_MODE` | `hold` | `toggle` にすると、初めからトグル方式（1 回押して開始、もう 1 回で停止）にする |
| `VOICE_INPUT_HOTKEY` | `Control+Option+Space` など | トグル方式のショートカット。既定は `Control+Option+Space`・`Control+Option+V`・`Control+Option+D` の順に登録できたもの |
| `VOICE_INPUT_ENTER_KEY` | `1` | `0` で「エンター」を Return キーに変えず、そのまま貼る |
| `VOICE_INPUT_ENTER_TAP_MS` | `400` | 離した直後の短い押下を Return とみなす時間（ミリ秒）。`0` で無効 |
| `VOICE_INPUT_TAIL_MS` | `150` | キーを離してから録音を止めるまでの余白（ミリ秒）。語尾が切れるなら増やす |
| `VOICE_INPUT_TAIL_ADAPTIVE` | `1` | `0` で、離す前に黙っていたぶん余白を縮める動きをやめる |
| `VOICE_INPUT_MIC` | `always` | `press` にすると、押している間だけマイクを開く（押してから録り始めるまでが遅くなる） |
| `VOICE_INPUT_PASTE` | `osascript` | `cgevent` にすると、⌘V を System Events を通さずに送る |

## 辞書

`~/Library/Application Support/VoiceInput/vocabulary.json` に置く。ひな型は
[docs/vocabulary.sample.json](docs/vocabulary.sample.json)。口述のたびに読み直すので、直したら次の口述から効く。

```json
{
  "phrases": [
    "稟議書",
    "Kubernetes",
    { "phrase": "見本協", "aliases": ["見本教", "見本強"] }
  ]
}
```

- 文字列は、認識のヒントとして Gemini に渡す語（`customVocabulary`）。100 語くらいまでが目安
- `aliases` を付けると、認識結果にその表記が出たときに `phrase` に置き換える

## しくみ

```mermaid
flowchart LR
  key["キーの押しっぱなし"] --> ptt["ptt-listener<br/>Swift・CGEventTap"]
  ptt -- "DOWN / UP" --> ctl["口述の制御<br/>Rust（tokio）"]
  mic["マイク<br/>cpal"] -- "48kHz f32" --> rs["16kHz へ変換<br/>rubato"]
  rs -- "100ms ずつ PCM" --> ws["Gemini Live<br/>WebSocket"]
  ctl --> ws
  ws -- "仮結果・確定" --> fmt["整形<br/>空白・辞書・「エンター」"]
  fmt --> paste["貼り付け<br/>クリップボード＋⌘V"]
  ctl --> hud["HUD<br/>WebView"]
  kh["key-helper<br/>Swift・Keychain"] -- "API キー" --> ctl
```

| 場所 | 中身 |
|---|---|
| `src-tauri/src/gemini_live.rs` | Gemini Live との WebSocket のやりとり |
| `src-tauri/src/dictation.rs`・`dictate.rs` | キーから口述 1 回ぶんまでの流れ |
| `src-tauri/src/recorder.rs`・`resample.rs` | 録音と 16kHz への変換 |
| `src-tauri/src/verbatim.rs`・`replacements.rs`・`actions.rs` | 文字の整形、辞書の置き換え、「エンター」 |
| `src-tauri/src/paste.rs`・`clipboard.rs` | 貼り付けとクリップボードの退避 |
| `src-tauri/src/tail.rs` | 離したあとの余白 |
| `native/ptt-listener/` | キーの押下と離しを取る補助（Swift） |
| `native/key-helper/` | Keychain を読み書きする補助（Swift） |
| `src-tauri/examples/live_check.rs` | マイクなしで Gemini Live を試す CLI |

もとは Electron で書いていたものを Tauri に移した。同じ Mac・同じ測り方（起動して 60 秒後の footprint）で、
待機中のメモリは 123MB から 55MB に、アプリの大きさは 573MB から 8.7MB になった。

くわしくは次の文書に書いた。

- [docs/gemini-live.md](docs/gemini-live.md) — Gemini Live を SDK なしで使う手順と、はまった点
- [docs/signing-and-keychain.md](docs/signing-and-keychain.md) — 自己署名の証明書と Keychain の扱い

## 開発

```bash
scripts/build-sidecar.sh                      # 同梱する Swift の補助（無いと、下のビルドがどれも止まる）
cd src-tauri
cargo test                                    # 単体試験
cargo build --release --example live_check    # Gemini Live を試す CLI

# 合成音声の WAV を作って、マイクなしで文字起こしを試す
../scripts/make-fixtures.sh
```

API キーを環境変数に入れる。次の 1 行だけを先に実行し、キーを貼り付けて Enter を押す（画面には出ない。
コマンドの行にキーを直接書くと、シェルの履歴に残りうる）。

```bash
read -s GEMINI_API_KEY && export GEMINI_API_KEY
```

そのあと、同じシェルで試す。

```bash
target/release/examples/live_check ../scripts/fixtures/short.wav
```

`key-helper` は、ソースを変えない限り作り直さないこと（`scripts/build-sidecar.sh` がそうしている）。
作り直すと、Keychain の確認のダイアログが 1 回出る。

## 困ったとき

まずログ `~/Library/Logs/VoiceInput/voice-input.log` を見る。

| 症状 | 確かめること |
|---|---|
| キーを押しても反応しない | アクセシビリティの許可。F キーが特殊機能になっていないか（fn を足して押す） |
| HUD に「マイクから音が届いていません」 | マイク本体のミュート、マイクの許可、入力装置の選択 |
| 文字が入らない | オートメーション（System Events）の許可。パスワード欄では貼らない |
| ビルドの署名で止まる | `scripts/make-signing-cert.sh` を済ませたか。`security find-identity -v -p codesigning` に「VoiceInput Local」が出るか |
| HUD に「API キーを読めません」 | `scripts/save-api-key.sh` をやり直す |

## ライセンス

[MIT](LICENSE)

履歴の窓のアイコンは [Lucide](https://lucide.dev/)（ISC ライセンス）の線を写したもの。
著作権表示と許諾文は [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) にある。
