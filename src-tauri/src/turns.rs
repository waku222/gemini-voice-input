//! 貼り付けの番号札。番号の小さい口述から順に、貼るか飛ばすかして次へ回す
//!
//! 口述ごとに [`Ticket`] を持たせ、終わりは Drop で必ず届ける。口述が途中で失敗・panic しても
//! 札が止まらない（3者レビュー A7。以前は最後の `advance()` に届かないと以後の口述が全部止まった）。
//! 終わった順は問わない。番号が若いものが全部終わるまで、次の番は来ない。
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::Notify;

pub struct Turns {
    state: Mutex<State>,
    notify: Notify,
}

struct State {
    /// 今の番
    next: u64,
    /// 番より先に終わった札
    done: BTreeSet<u64>,
}

impl Turns {
    pub fn new() -> Arc<Self> {
        Arc::new(Turns { state: Mutex::new(State { next: 1, done: BTreeSet::new() }), notify: Notify::new() })
    }

    /// 番号 seq の札を出す（番号は 1 から順に振る）
    pub fn ticket(self: &Arc<Self>, seq: u64) -> Ticket {
        Ticket { turns: self.clone(), seq }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn finish(&self, seq: u64) {
        let mut s = self.lock();
        s.done.insert(seq);
        loop {
            let n = s.next;
            if !s.done.remove(&n) {
                break;
            }
            s.next += 1;
        }
        drop(s);
        self.notify.notify_waiters();
    }

    #[cfg(test)]
    fn next(&self) -> u64 {
        self.lock().next
    }
}

pub struct Ticket {
    turns: Arc<Turns>,
    seq: u64,
}

impl Ticket {
    /// 自分の番が来るまで待つ
    pub async fn wait(&self) {
        loop {
            let notified = self.turns.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.turns.lock().next == self.seq {
                return;
            }
            notified.await;
        }
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.turns.finish(self.seq);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn 先に終わった札は前の札が終わるまで番を進めない() {
        let turns = Turns::new();
        let (t1, t2, t3) = (turns.ticket(1), turns.ticket(2), turns.ticket(3));
        drop(t2);
        assert_eq!(turns.next(), 1);
        drop(t1);
        assert_eq!(turns.next(), 3);
        drop(t3);
        assert_eq!(turns.next(), 4);
    }

    #[tokio::test]
    async fn 前の口述が_panic_しても次の番が来る() {
        let turns = Turns::new();
        let t1 = turns.ticket(1);
        let t2 = turns.ticket(2);
        let first = tokio::spawn(async move {
            t1.wait().await;
            panic!("口述の途中で落ちた");
        });
        assert!(first.await.is_err());
        tokio::time::timeout(Duration::from_secs(1), t2.wait()).await.expect("2 番の番が来ない");
    }
}
