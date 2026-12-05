//! A thread per backend that runs its requests in order, so the UI loop never waits on a
//! command. Each answer wakes the loop.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

pub type Wake = Arc<dyn Fn() + Send + Sync>;

#[cfg(any(test, feature = "sim"))]
pub fn no_wake() -> Wake {
    Arc::new(|| {})
}

enum Out<A> {
    Msg(A),
    Done,
}

pub struct Worker<Q, A> {
    tx: Sender<Q>,
    rx: Receiver<Out<A>>,
    pending: usize,
}

impl<Q: Send + 'static, A: Send + 'static> Worker<Q, A> {
    /// `f` handles one request and posts any number of answers.
    pub fn start(wake: Wake, mut f: impl FnMut(Q, &dyn Fn(A)) + Send + 'static) -> Self {
        let (tx, requests) = channel::<Q>();
        let (out, rx) = channel();
        std::thread::spawn(move || {
            for q in requests {
                f(q, &|a| {
                    let _ = out.send(Out::Msg(a));
                    wake();
                });
                let _ = out.send(Out::Done);
                wake();
            }
        });
        Worker { tx, rx, pending: 0 }
    }

    pub fn send(&mut self, q: Q) {
        if self.tx.send(q).is_ok() {
            self.pending += 1;
        }
    }

    #[cfg(test)]
    pub fn busy(&self) -> bool {
        self.pending > 0
    }

    /// The answers posted so far.
    pub fn take(&mut self) -> Vec<A> {
        let mut v = Vec::new();
        while let Ok(o) = self.rx.try_recv() {
            match o {
                Out::Msg(a) => v.push(a),
                Out::Done => self.pending = self.pending.saturating_sub(1),
            }
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    #[test]
    fn requests_run_in_order_and_wake_the_loop() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        let mut worker = Worker::start(Arc::new(move || _ = w.fetch_add(1, Ordering::SeqCst)), |q: u32, post: &dyn Fn(u32)| {
            post(q);
            post(q * 10);
        });
        worker.send(1);
        worker.send(2);
        assert!(worker.busy());
        let t0 = Instant::now();
        let mut got = Vec::new();
        while worker.busy() && t0.elapsed() < Duration::from_secs(2) {
            got.extend(worker.take());
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(got, [1, 10, 2, 20]);
        assert_eq!(wakes.load(Ordering::SeqCst), 6);
    }
}
