//! The database does one thing at a time, in the background. Whatever is asked of it meanwhile
//! waits here in order, so nothing gets lost and nobody has to wait for it.

use super::*;

pub type Job = Box<dyn FnOnce(&mut View, &mut Window, &mut Context<View>)>;

impl View {
    /// Runs `work` in the background once everything asked for earlier is done, then `done`.
    pub fn with_db<R: Send + 'static>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl FnOnce(&mut Chat) -> R + Send + 'static,
        done: impl FnOnce(&mut Self, R, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.in_turn(window, cx, move |this, window, cx| {
            this.start(window, cx, work, done);
        });
    }

    /// Changes something that peers should hear about, if `change` says that it did.
    pub fn share_change(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Chat) -> duplex_chat::Result<bool> + Send + 'static,
    ) {
        let changes = self.changes.clone();
        self.with_db(
            window,
            cx,
            move |db| {
                let changed = change(db)?;
                if changed {
                    changes.wake();
                }
                duplex_chat::Result::Ok(())
            },
            |this, changed, window, cx| {
                if let Err(e) = changed {
                    this.error = Some(e.to_string());
                }
                this.run(Command::Refresh, window, cx);
            },
        );
    }

    /// For work that depends on what earlier jobs left behind. `job` may call `start` once.
    pub fn in_turn(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        job: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.is_busy() {
            self.waiting.push_back(Box::new(job));
        } else {
            job(self, window, cx);
        }
    }

    pub fn is_busy(&self) -> bool {
        self.working || !self.waiting.is_empty()
    }

    /// Only for jobs, which run one after the other.
    pub fn start<R: Send + 'static>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl FnOnce(&mut Chat) -> R + Send + 'static,
        done: impl FnOnce(&mut Self, R, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if std::mem::replace(&mut self.working, true) {
            debug_assert!(false, "a job started twice");
            return;
        }
        let db = self.db.clone();
        // The worker may be using the database, but never for long. Once asked for, work gets
        // done even if the window closes meanwhile.
        let (tx, result) = async_channel::bounded(1);
        cx.background_spawn(async move {
            let result = work(&mut *db.lock().await);
            let _ = tx.send(result).await;
        })
        .detach();
        cx.spawn_in(window, async move |weak, cx| {
            let Ok(result) = result.recv().await else {
                return;
            };
            weak.update_in(cx, |this, window, cx| {
                this.working = false;
                done(this, result, window, cx);
                this.start_next(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn start_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while !self.working {
            if let Some(job) = self.waiting.pop_front() {
                job(self, window, cx);
            } else if std::mem::take(&mut self.pending_refresh) {
                self.run(Command::Refresh, window, cx);
            } else {
                break;
            }
        }
    }
}
