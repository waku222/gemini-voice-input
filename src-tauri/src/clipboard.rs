//! クリップボードの退避と書き戻し、前面アプリの pid（paste.rs から使う）
//!
//! 3者レビュー A2: 以前はテキスト以外の型が1つでもあると「戻さない」としたうえで消していたので、
//! 画像やファイルのコピーが失われ、書式付きのテキストも素の文字列に落ちていた。
//! ここでは全項目を型ごとのデータで退避し、項目を作り直して書き戻す。
use crate::log;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardWriting, NSWorkspace};
use objc2_foundation::{NSArray, NSData, NSString};

/// 退避する大きさの上限。超えたら戻すのを諦める（大きな画像など）
const MAX_BYTES: usize = 64 * 1024 * 1024;

/// 退避したクリップボード。項目ごとに（型, データ）の並び
pub enum Snapshot {
    Items(Vec<Vec<(String, Vec<u8>)>>),
    /// 大きすぎて退避しなかった
    TooLarge(usize),
}

impl Snapshot {
    pub fn take(pb: &NSPasteboard) -> Snapshot {
        let mut items = Vec::new();
        let mut total = 0usize;
        for item in pb.pasteboardItems().map(|a| a.to_vec()).unwrap_or_default() {
            let mut entries = Vec::new();
            for t in item.types().to_vec() {
                let Some(data) = item.dataForType(&t) else { continue };
                total += data.len();
                if total > MAX_BYTES {
                    return Snapshot::TooLarge(total);
                }
                entries.push((t.to_string(), data.to_vec()));
            }
            items.push(entries);
        }
        Snapshot::Items(items)
    }

    pub fn describe(&self) -> String {
        match self {
            Snapshot::Items(items) => {
                let bytes: usize = items.iter().flatten().map(|(_, d)| d.len()).sum();
                format!("{} 項目・{} バイト", items.len(), bytes)
            }
            Snapshot::TooLarge(n) => format!("{n} バイト超（大きすぎるので退避していない）"),
        }
    }

    /// 書き戻す。元が空なら空に戻す
    pub fn restore(&self, pb: &NSPasteboard) {
        let Snapshot::Items(items) = self else {
            log!("Paste", "元の中身は大きすぎて退避していないので戻せません");
            return;
        };
        pb.clearContents();
        if items.is_empty() {
            return;
        }
        let mut objects: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = Vec::new();
        for entries in items {
            let item = NSPasteboardItem::new();
            for (t, bytes) in entries {
                item.setData_forType(&NSData::with_bytes(bytes), &NSString::from_str(t));
            }
            objects.push(ProtocolObject::from_retained(item));
        }
        if !pb.writeObjects(&NSArray::from_retained_slice(&objects)) {
            log!("Paste", "元の中身を書き戻せませんでした");
        }
    }
}

/// 前面のアプリの pid
pub fn frontmost_pid() -> Option<i32> {
    NSWorkspace::sharedWorkspace().frontmostApplication().map(|a| a.processIdentifier())
}
