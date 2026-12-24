//
//  VoiceInput（Tauri 版）の API キーを Keychain に読み書きする小さな別プロセス。
//
//  別プロセスにしている理由:
//    Keychain の項目には「読んでよいプログラム」の記録が 2 つ付く。1 つは署名の要件
//    （証明書と識別子。作り直しても変わらない）、もう 1 つは partition_id。Apple 発行でない
//    証明書（自己署名の VoiceInput Local）では partition_id が実行ファイルの cdhash になり、
//    本体を作り直すたびに変わって確認のダイアログが出ていた（2026-12-15 に dump-keychain で確認。
//    本体の cdhash が 9 つたまっていた）。
//    この補助は一度作れば中身が変わらない（scripts/build-sidecar.sh はソースが新しく
//    ならない限り作り直さない。Tauri が署名し直しても cdhash は同じ。ptt-listener で確認）ので、
//    Keychain を触るのをここに寄せれば、本体を何度作り直しても確認は出ない。
//
//  呼び出し元の確認と、守れる範囲:
//    親プロセスが本体（識別子 com.waku222.voiceinput.tauri、かつ自分と同じ証明書で署名）で
//    なければ答えない。これで防げるのは、うっかり・素朴に直接起動されることまで。
//    同じユーザーで動く悪意あるプログラムは、子の標準出力を自分のパイプにしてこの補助を起動させ、
//    その子を本体に exec させれば（pid は変わらない）検査を通り、確認なしにキーを読める
//    （2026-12-15 の 2 者レビュー。pid の代わりに audit token で見ても、検査の時点の親は本物なので防げない）。
//    本体が直接読んでいたときは securityd が確認を出して防いでいたので、その点では弱くなっている。
//    根本の対策は Team ID 付きの証明書で署名して補助をなくすこと（無料の Personal Team は、もう一方の
//    Mac で証明書を作ると失効し、失効すると本体が起動できなくなるので見送った。2026-12-15）。
//
//  使い方:
//    key-helper get    キーを標準出力に 1 行で出す（無ければ終了コード 3）
//    key-helper save            標準入力の 1 行目を保存する（あれば上書き）
//    key-helper save-if-absent  まだ無いときだけ保存する（前の項目からの移行用。あれば何もしない）
//
//  終了コード: 0 成功／1 失敗（理由は標準エラー）／2 呼び出し元が本体でない／3 保存されていない
//
import CryptoKit
import Foundation
import Security

// 項目の名前は試作のときのまま（替えると保存済みのキーを読めなくなる）
let service = "com.waku222.voiceinput.poc.key-helper"
let account = "gemini-api-key"
let appIdentifier = "com.waku222.voiceinput.tauri"

func fail(_ message: String, _ code: Int32) -> Never {
    FileHandle.standardError.write(Data("key-helper: \(message)\n".utf8))
    exit(code)
}

func describe(_ status: OSStatus) -> String {
    let text = SecCopyErrorMessageString(status, nil) as String? ?? "不明"
    return "\(text)（\(status)）"
}

/// 自分の署名の葉の証明書の SHA-1（署名の要件の書式）
func ownLeafHash() -> String? {
    var me: SecCode?
    guard SecCodeCopySelf([], &me) == errSecSuccess, let me else { return nil }
    var staticCode: SecStaticCode?
    guard SecCodeCopyStaticCode(me, [], &staticCode) == errSecSuccess, let staticCode else { return nil }
    var info: CFDictionary?
    let flags = SecCSFlags(rawValue: kSecCSSigningInformation)
    guard SecCodeCopySigningInformation(staticCode, flags, &info) == errSecSuccess,
          let dict = info as? [String: Any],
          let certs = dict[kSecCodeInfoCertificates as String] as? [SecCertificate],
          let leaf = certs.first
    else { return nil }
    let digest = Insecure.SHA1.hash(data: SecCertificateCopyData(leaf) as Data)
    return digest.map { String(format: "%02x", $0) }.joined()
}

/// 親プロセスが試作の本体か
func parentIsApp() -> Bool {
    guard let leaf = ownLeafHash() else {
        FileHandle.standardError.write(Data("key-helper: 自分の署名を読めません\n".utf8))
        return false
    }
    let attrs = [kSecGuestAttributePid: getppid()] as CFDictionary
    var parent: SecCode?
    guard SecCodeCopyGuestWithAttributes(nil, attrs, [], &parent) == errSecSuccess, let parent else { return false }
    var requirement: SecRequirement?
    let text = "identifier \"\(appIdentifier)\" and certificate leaf = H\"\(leaf)\"" as CFString
    guard SecRequirementCreateWithString(text, [], &requirement) == errSecSuccess, let requirement else { return false }
    return SecCodeCheckValidity(parent, [], requirement) == errSecSuccess
}

func baseQuery() -> [String: Any] {
    [
        kSecClass as String: kSecClassGenericPassword,
        kSecAttrService as String: service,
        kSecAttrAccount as String: account,
    ]
}

func get() -> Never {
    var query = baseQuery()
    query[kSecReturnData as String] = true
    query[kSecMatchLimit as String] = kSecMatchLimitOne
    var out: CFTypeRef?
    let status = SecItemCopyMatching(query as CFDictionary, &out)
    if status == errSecItemNotFound { fail("保存されていません", 3) }
    guard status == errSecSuccess, let data = out as? Data, let value = String(data: data, encoding: .utf8) else {
        fail("読めません: \(describe(status))", 1)
    }
    FileHandle.standardOutput.write(Data((value + "\n").utf8))
    exit(0)
}

/// 保存する。消してから足すと、その間に失敗したときキーが無くなるので、足せなければ上書きする
/// （2026-12-15 の 2 者レビュー）。overwrite が false なら、あるときは何もしない
func save(overwrite: Bool) -> Never {
    guard let line = readLine(strippingNewline: true) else { fail("標準入力が空です", 1) }
    let value = line.trimmingCharacters(in: .whitespacesAndNewlines)
    if value.isEmpty { fail("値が空です", 1) }
    let data = Data(value.utf8)
    var item = baseQuery()
    item[kSecValueData as String] = data
    item[kSecAttrLabel as String] = "VoiceInput（Gemini API キー）"
    let added = SecItemAdd(item as CFDictionary, nil)
    if added == errSecSuccess { exit(0) }
    guard added == errSecDuplicateItem else { fail("保存できません: \(describe(added))", 1) }
    if !overwrite { exit(0) }
    let updated = SecItemUpdate(baseQuery() as CFDictionary, [kSecValueData as String: data] as CFDictionary)
    guard updated == errSecSuccess else { fail("上書きできません: \(describe(updated))", 1) }
    exit(0)
}

let args = CommandLine.arguments.dropFirst()
guard let command = args.first, ["get", "save", "save-if-absent"].contains(command) else {
    fail("使い方: key-helper get | save | save-if-absent", 1)
}
guard parentIsApp() else { fail("呼び出し元が VoiceInput ではないので答えません", 2) }
switch command {
case "get": get()
case "save": save(overwrite: true)
default: save(overwrite: false)
}
