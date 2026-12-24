//! 口述の履歴（electron/history.ts を写したもの）
//!
//! 貼り付けに失敗したとき（前面のアプリが変わった・許可が無い）や、貼り付け先を間違えたときに
//! 取り戻せるようにするための控え。**ディスクには保存しない**（仕事の内容がそのまま残るので、
//! アプリを終えたら消える。Electron 版と同じ）。
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// 持っておく件数。古いものから捨てる
const MAX_ENTRIES: usize = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: u64,
    pub text: String,
    /// 口述した時刻（UNIX ミリ秒）。表示の形は窓の側で決める
    pub at_ms: u64,
}

type OnChange = Box<dyn Fn(&[Entry]) + Send + Sync>;

pub struct History {
    inner: Mutex<(u64, VecDeque<Entry>)>,
    on_change: Mutex<Option<OnChange>>,
}

impl Default for History {
    fn default() -> Self {
        History { inner: Mutex::new((0, VecDeque::new())), on_change: Mutex::new(None) }
    }
}

impl History {
    /// 履歴が変わったときの通知先（窓へ流すのは呼び出し側の仕事）
    pub fn on_change(&self, f: impl Fn(&[Entry]) + Send + Sync + 'static) {
        *self.on_change.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(f));
    }

    fn changed(&self) {
        let list = self.list();
        if let Some(f) = self.on_change.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            f(&list);
        }
    }

    /// 新しい順の一覧
    pub fn list(&self) -> Vec<Entry> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).1.iter().cloned().collect()
    }

    pub fn find(&self, id: u64) -> Option<Entry> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).1.iter().find(|e| e.id == id).cloned()
    }

    /// 口述 1 回ぶんを積む。空文字は積まない
    pub fn add(&self, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.0 += 1;
            let at_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
            let entry = Entry { id: g.0, text: text.to_string(), at_ms };
            g.1.push_front(entry);
            g.1.truncate(MAX_ENTRIES);
        }
        self.changed();
    }

    pub fn clear(&self) {
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if g.1.is_empty() {
                return;
            }
            g.1.clear();
        }
        crate::log!("History", "履歴を消去しました");
        self.changed();
    }
}

/// 窓へ渡す形
pub fn to_json(entries: &[Entry]) -> Value {
    Value::Array(entries.iter().map(|e| json!({ "id": e.id, "text": e.text, "at": e.at_ms })).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn 新しい順に積み_上限で古いものを捨てる() {
        let h = History::default();
        for i in 0..(MAX_ENTRIES + 3) {
            h.add(&format!("文{i}"));
        }
        let list = h.list();
        assert_eq!(list.len(), MAX_ENTRIES);
        assert_eq!(list[0].text, format!("文{}", MAX_ENTRIES + 2));
        assert!(h.find(1).is_none());
        assert_eq!(h.find(list[0].id).unwrap().text, list[0].text);
    }

    #[test]
    fn 空文字は積まず_変わったら知らせる() {
        let h = History::default();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        h.on_change(move |l| s.lock().unwrap().push(l.len()));
        h.add("  ");
        h.add("こんにちは");
        h.clear();
        h.clear();
        assert_eq!(*seen.lock().unwrap(), vec![1, 0]);
    }
}
