#!/bin/bash
# 目的: VoiceInput（Tauri 版・Electron 版）の常駐メモリを同じ方法で測る
# 区分: safe
#
# 使い方:
#   measure-memory.sh pid <本体のPID> [<WebKit の PID>...]   … 動いているものを測る
#   measure-memory.sh launch <.app> <待ち秒> <回数> [アプリへの引数...]
#                                                           … 起動して待ち、測って終了する
#
# 主な指標は footprint の Summary（対象の PID をまとめて渡す）。補助に RSS の合計。
# WebKit の WebContent・Networking・GPU は launchd 直下（PPID=1）なので、
# launch では起動前後の PID の差分でアプリの分を特定する。
set -euo pipefail

webkit_pids() {
    pgrep -f '/WebKit.framework/.*/XPCServices/com\.apple\.WebKit\.' | sort -n || true
}

# 本体と、その子孫（ptt-listener・Electron のヘルパ）
tree_pids() {
    local root="$1" queue="$1" next out="$1"
    while [ -n "$queue" ]; do
        next=""
        for p in $queue; do
            for c in $(pgrep -P "$p" || true); do
                out="$out $c"; next="$next $c"
            done
        done
        queue="$next"
    done
    echo "$out"
}

report() {
    local label="$1"; shift
    local pids="$*" args="" p
    for p in $pids; do args="$args -p $p"; done
    local fp rss
    # shellcheck disable=SC2086
    fp="$(footprint --noCategories $args 2>/dev/null | sed -n 's/^Summary Footprint: //p')"
    if [ -z "$fp" ]; then
        # 対象が1つだと Summary が出ないので、その1つの値を使う
        # shellcheck disable=SC2086
        fp="$(footprint --noCategories $args 2>/dev/null | sed -n 's/.*Footprint: \([0-9.]* [KMG]B\).*/\1/p' | head -1)"
    fi
    rss="$(ps -o rss= -p "$(echo $pids | tr ' ' ',')" | awk '{s+=$1} END {printf "%.0f MB", s/1024}')"
    echo "${label}	footprint=${fp}	rss=${rss}	pids=$(echo $pids | wc -w | tr -d ' ')"
    # shellcheck disable=SC2086
    ps -o pid=,rss=,comm= -p "$(echo $pids | tr ' ' ',')" | awk '{n=split($3,a,"/"); printf "    %s\t%.0f MB\t%s\n", $1, $2/1024, a[n]}'
}

case "${1:-}" in
    pid)
        shift
        root="$1"; shift
        report "pid ${root}" $(tree_pids "$root") "$@"
        ;;
    launch)
        app="$2"; wait_s="$3"; times="$4"; shift 4
        exe_name="$(defaults read "${app}/Contents/Info" CFBundleExecutable)"
        for i in $(seq 1 "$times"); do
            before="$(webkit_pids)"
            open -n "$app" --args "$@"
            sleep 3
            root="$(pgrep -nf "${app}/Contents/MacOS/${exe_name}")"
            sleep "$wait_s"
            after="$(webkit_pids)"
            new_webkit="$(comm -13 <(echo "$before") <(echo "$after") | tr '\n' ' ')"
            report "run ${i} ($*)" $(tree_pids "$root") $new_webkit
            kill "$root"
            sleep 3
        done
        ;;
    *)
        sed -n '2,12p' "$0"; exit 2 ;;
esac
