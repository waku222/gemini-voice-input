#!/bin/bash
# 目的: Gemini API キーを Keychain に保存する（アプリ本体の --save-api-key に標準入力で渡す）
# 区分: external
#
# Keychain の項目のアクセス権は、書いたプログラムの署名に付く。そこで署名済みの .app の
# 実行ファイル自身に書かせる（本体はさらに同梱の key-helper に書かせる）。
# キーは画面にも引数にもログにも出さない。キーを替えるときも同じ手順でよい（上書きされる）。
#
# 使い方:
#   scripts/save-api-key.sh                 … キーを尋ねる（入力は表示されない）
#   printf '%s\n' "$KEY" | scripts/save-api-key.sh   … 標準入力から渡す
#   VOICE_INPUT_APP=/path/to/VoiceInput.app scripts/save-api-key.sh   … 置き場所が違うとき
set -euo pipefail

bundle="${VOICE_INPUT_APP:-/Applications/VoiceInput.app}"
app="$bundle/Contents/MacOS/voice-input"

if [ ! -x "$app" ]; then
    echo "VoiceInput が見つかりません: $app" >&2
    echo "先にビルドして /Applications に置いてください（README の「セットアップ」）" >&2
    exit 1
fi
if ! codesign --verify --deep --strict "$bundle" 2>/dev/null; then
    echo "署名を確かめられません: $bundle" >&2
    exit 1
fi

if [ -t 0 ]; then
    printf 'Gemini API キーを貼り付けて Enter（入力は表示されません）: ' >&2
    IFS= read -r -s key
    echo >&2
else
    IFS= read -r key
fi
if [ -z "$key" ]; then
    echo "キーが空です" >&2
    exit 1
fi

printf '%s\n' "$key" | "$app" --save-api-key
unset key
echo "動いている VoiceInput があれば、終了して起動し直してください。"
