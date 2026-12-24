#!/bin/bash
# 目的: 検証用に、日本語の音声ファイルを macOS の say で作る（マイクを使わない）
# 区分: safe
#
# 出力は scripts/fixtures/（.gitignore 済み）。語彙（customVocabulary）が効くかも見られるよう、
# アプリの辞書にありそうな語を入れてある。
set -euo pipefail

root="$(cd "$(dirname "${RUN_SCRIPT:-$0}")/.." && pwd)"
out="$root/scripts/fixtures"
mkdir -p "$out"

make() {
    local name="$1" text="$2"
    say -v Kyoko -o "$out/$name.aiff" "$text"
    # Electron 版と同じ 16kHz・モノラル・16bit の WAV も作っておく
    afconvert -f WAVE -d LEI16@16000 -c 1 "$out/$name.aiff" "$out/$name.wav"
    # マイクと同じ経路（モノラル化 → 16kHz への変換）を試すため、よくある入力の形でも作る
    afconvert -f WAVE -d LEF32@48000 -c 2 "$out/$name.aiff" "$out/$name-48k-stereo-f32.wav"
    afconvert -f WAVE -d LEI16@44100 -c 1 "$out/$name.aiff" "$out/$name-44k-i16.wav"
    echo "[make-fixtures] $out/$name.wav ($(afinfo "$out/$name.wav" | sed -n 's/^estimated duration: //p'))"
}

make short "来週の理事会では、公益認定等委員会への報告について確認します。"
make long "来週の理事会では、公益認定等委員会への報告について確認します。サンプルAIナビの資料もあわせて共有してください。なお、会場は三階の会議室ではなくて、二階の応接室に変更になりました。"
