//
//  押しっぱなし方式（Push-to-Talk）のためのキー監視プロセス。
//
//  もとは Electron 版のために作った。Electron の globalShortcut は keydown しか取れない（electron#26301）。
//  押している間だけ録音する方式には keyup が要るので、CGEventTap を張る
//  小さな別プロセスをここに置き、親（アプリ本体）へ行区切りで報告する。
//
//  別プロセスにしている理由:
//    - 前面アプリにキーを渡さない（consume）ことができる
//    - 自動リピートをここで落とせる
//    - 落ちても本体を巻き込まない（親が再起動する）
//
//  TCC の許可は親プロセス（アプリ本体）に付く。子プロセスは親の権限で動く。
//
//  使い方:
//    ptt-listener --keycode 98 [--consume] [--diagnose]
//
//  標準出力（行区切り。親はこれを読む）:
//    READY               タップを張った
//    DOWN                対象キーが押された（自動リピートは除く）
//    UP                  対象キーが離された
//    DEGRADED <理由>     タップを張れない（許可待ちなど）。許可が下りたら READY を出す
//    SECURE on|off       Secure Input（パスワード欄など）の状態が変わった
//

import ApplicationServices
import Carbon
import Foundation

// ── 引数 ───────────────────────────────────────

/// 監視するキーコード。既定は F7（kVK_F7 = 0x62）。
/// F6 は Aqua Voice が使っているので既定にしない。
var targetKeyCode: Int64 = 100
/// 対象キーを前面アプリに渡さないか
var consume = false
/// 何のキーが来ているかを調べるだけのモード（すべてのキーを表示し、何も消費しない）
var diagnose = false

var args = Array(CommandLine.arguments.dropFirst())
while let arg = args.first {
    args.removeFirst()
    switch arg {
    case "--keycode":
        guard let raw = args.first, let value = Int64(raw) else {
            FileHandle.standardError.write(Data("--keycode に数値が要ります\n".utf8))
            exit(2)
        }
        args.removeFirst()
        targetKeyCode = value
    case "--consume":
        consume = true
    case "--diagnose":
        diagnose = true
    default:
        FileHandle.standardError.write(Data("知らない引数: \(arg)\n".utf8))
        exit(2)
    }
}

// パイプ越しでも 1 行ずつ届くようにする（既定のブロックバッファだと親が待たされる）
setvbuf(stdout, nil, _IOLBF, 0)

func emit(_ line: String) {
    print(line)
}

// ── タップ ─────────────────────────────────────

/// 張ってあるタップ。監視の再開（無言故障からの復帰）に使う
var eventTap: CFMachPort?
/// 対象キーを押している最中か。リピートの二重防御と、タップ再作成時の復帰に使う
var keyIsDown = false

/// 対象キーかどうか。診断モードでは全キーを見る
func isTarget(_ keyCode: Int64) -> Bool {
    diagnose || keyCode == targetKeyCode
}

let callback: CGEventTapCallBack = { _, type, event, _ in
    // タップが無効化されたら（入力の遅延・許可の変更）張り直す。
    // これを放っておくと「作成は成功しているのに発火しない」無言故障になる。
    if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
        if let tap = eventTap {
            CGEvent.tapEnable(tap: tap, enable: true)
        }
        return Unmanaged.passUnretained(event)
    }

    let keyCode = event.getIntegerValueField(.keyboardEventKeycode)
    let repeated = event.getIntegerValueField(.keyboardEventAutorepeat) != 0

    guard isTarget(keyCode) else { return Unmanaged.passUnretained(event) }

    if diagnose {
        let flags = event.flags.rawValue
        emit("KEY type=\(type == .keyDown ? "down" : "up") keycode=\(keyCode) "
            + "autorepeat=\(repeated ? 1 : 0) flags=0x\(String(flags, radix: 16))")
        return Unmanaged.passUnretained(event)
    }

    if type == .keyDown {
        // 押しっぱなしの自動リピートは録音の開始ではない。捨てる
        if !repeated && !keyIsDown {
            keyIsDown = true
            emit("DOWN")
        }
        // 消費するのは keyDown だけ。keyUp を止めると前面アプリに
        // 「押されたままのキー」が残る（Amical のヘルパも同じ扱い）
        return consume ? nil : Unmanaged.passUnretained(event)
    }

    if type == .keyUp {
        if keyIsDown {
            keyIsDown = false
            emit("UP")
        }
        return Unmanaged.passUnretained(event)
    }

    return Unmanaged.passUnretained(event)
}

/// タップを張る。張れたら true
@discardableResult
func installTap() -> Bool {
    guard eventTap == nil else { return true }

    let mask = (1 << CGEventType.keyDown.rawValue) | (1 << CGEventType.keyUp.rawValue)

    // 消費しないなら listenOnly を選ぶ。listenOnly は「許可を取り消された瞬間に
    // システム全体の入力が止まる」事故（Apple Feedback FB24619068）を避けられる
    let options: CGEventTapOptions = (consume && !diagnose) ? .defaultTap : .listenOnly

    guard let tap = CGEvent.tapCreate(
        tap: .cgSessionEventTap,
        place: .headInsertEventTap,
        options: options,
        eventsOfInterest: CGEventMask(mask),
        callback: callback,
        userInfo: nil
    ) else {
        return false
    }

    let source = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, tap, 0)
    CFRunLoopAddSource(CFRunLoopGetCurrent(), source, .commonModes)
    CGEvent.tapEnable(tap: tap, enable: true)

    eventTap = tap
    emit("READY")
    return true
}

// ── 権限 ───────────────────────────────────────

/// アクセシビリティが未許可ならタップは張れない。
/// ここでダイアログは出さない（親が出す）。許可されるまで待つ。
func tryStart() {
    guard eventTap == nil else { return }

    guard AXIsProcessTrusted() else {
        emit("DEGRADED accessibility")
        return
    }

    if !installTap() {
        emit("DEGRADED tap-create-failed")
    }
}

tryStart()

// 許可が後から下りたら張り直す。ユーザーがシステム設定でチェックを入れた瞬間に届く
DistributedNotificationCenter.default().addObserver(
    forName: NSNotification.Name("com.apple.accessibility.api"),
    object: nil,
    queue: .main
) { _ in
    // 通知の直後はまだ AXIsProcessTrusted() が古い値を返すことがあるので少し置く
    DispatchQueue.main.asyncAfter(deadline: .now() + 1.0) { tryStart() }
}

// ── Secure Input ───────────────────────────────

// パスワード欄などにフォーカスがあると macOS が Secure Input を有効にし、
// CGEventTap にはキーが一切届かなくなる。許可の問題ではないので DEGRADED には
// しない（トグルに落としても同じく効かない）。状態だけ親に伝えて案内させる。
var secureInputOn = IsSecureEventInputEnabled()
emit("SECURE \(secureInputOn ? "on" : "off")")

Timer.scheduledTimer(withTimeInterval: 1.0, repeats: true) { _ in
    let now = IsSecureEventInputEnabled()
    guard now != secureInputOn else { return }
    secureInputOn = now
    emit("SECURE \(now ? "on" : "off")")

    // 押している最中に始まると keyUp が二度と来ない。録音を終わらせるために離させる
    if now && keyIsDown {
        keyIsDown = false
        emit("UP")
    }
}

// 見張り: タップが黙って死んでいたら張り直す。
// 再署名のあとに「作成は成功・enabled なのに発火しない」報告があるため。
Timer.scheduledTimer(withTimeInterval: 5.0, repeats: true) { _ in
    guard let tap = eventTap else {
        tryStart()
        return
    }

    if !CGEvent.tapIsEnabled(tap: tap) {
        CGEvent.tapEnable(tap: tap, enable: true)
    }
}

// 親が死んだら道連れにする（孤児プロセスがキーを消費し続けるのを防ぐ）
let parentWatch = DispatchSource.makeProcessSource(identifier: getppid(), eventMask: .exit, queue: .main)
parentWatch.setEventHandler { exit(0) }
parentWatch.resume()

CFRunLoopRun()
