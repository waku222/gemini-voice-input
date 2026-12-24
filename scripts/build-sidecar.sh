#!/bin/bash
# 目的: Tauri 版に同梱する ptt-listener と key-helper を target triple 付きの名前でビルドする
# 区分: safe
#
# Tauri の bundle.externalBin は「<名前>-<target triple>」のファイルを探す。
# ptt-listener のソースは Electron 版と同じ native/ptt-listener/main.swift（書き直さない）。
# key-helper（native/key-helper/main.swift）は Keychain の読み書きの係。
#
# ソースより新しければ作り直さない。特に key-helper は作り直すと cdhash が変わり、
# Keychain の確認が 1 回出る（作り直さない限り、本体を何度作り直しても出ない）。
set -euo pipefail

root="$(cd "$(dirname "${RUN_SCRIPT:-$0}")/.." && pwd)"
triple="$(rustc -vV | sed -n 's/^host: //p')"
out_dir="$root/src-tauri/binaries"
mkdir -p "$out_dir"

for name in ptt-listener key-helper; do
    src="$root/native/${name}/main.swift"
    out="$out_dir/${name}-${triple}"
    if [ -f "$out" ] && [ "$out" -nt "$src" ]; then
        echo "[build-sidecar] 最新です: $out"
        continue
    fi
    swiftc -O -o "$out" "$src"
    echo "[build-sidecar] ビルドしました: $out"
done
