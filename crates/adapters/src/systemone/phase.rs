use std::{
    collections::BTreeMap,
    sync::mpsc::{self, Sender},
    thread::{self, Scope},
};

use skill_issue_application::ports::{ScorerPhaseDriver, ScorerPost, ScorerWireOutcome};

use super::SystemOneClient;

struct Completion {
    ordinal: u32,
    permit: u64,
    outcome: ScorerWireOutcome,
}

#[derive(Default)]
struct Window {
    next_send: u32,
    next_observation: u32,
    pending: BTreeMap<u32, Option<Completion>>,
    in_flight: usize,
    exhausted: bool,
}

pub(super) fn run(
    scorer: &SystemOneClient,
    driver: &mut dyn ScorerPhaseDriver,
    parallelism: usize,
) {
    let (send, received) = mpsc::channel();
    thread::scope(|scope| {
        let mut window = Window::default();
        loop {
            window.fill(scope, scorer, driver, parallelism.max(1), &send);
            if window.in_flight == 0 {
                break;
            }
            let Ok(completion) = received.recv() else {
                break;
            };
            window.in_flight -= 1;
            window.observe(driver, completion);
        }
    });
}

impl Window {
    fn fill<'scope>(
        &mut self,
        scope: &'scope Scope<'scope, '_>,
        scorer: &'scope SystemOneClient,
        driver: &mut dyn ScorerPhaseDriver,
        parallelism: usize,
        send: &Sender<Completion>,
    ) {
        while !self.exhausted && self.in_flight + self.pending.len() < parallelism {
            let Some(post) = driver.next_post() else {
                self.exhausted = true;
                break;
            };
            let ordinal = self.next_send;
            let permit = post.permit_id();
            self.next_send += 1;
            let send = send.clone();
            let worker = thread::Builder::new().spawn_scoped(scope, move || {
                let outcome = dispatch(post, scorer, ordinal);
                send.send(Completion {
                    ordinal,
                    permit,
                    outcome,
                })
            });
            match worker {
                Ok(_) => self.in_flight += 1,
                Err(_) => self.observe(
                    driver,
                    Completion {
                        ordinal,
                        permit,
                        outcome: ScorerWireOutcome::Transport(
                            "Could not start SystemOne worker".into(),
                        ),
                    },
                ),
            }
        }
    }

    fn observe(&mut self, driver: &mut dyn ScorerPhaseDriver, completion: Completion) {
        let ordinal = completion.ordinal;
        if matches!(completion.outcome, ScorerWireOutcome::Scores(_)) {
            self.pending.insert(ordinal, Some(completion));
        } else {
            driver.observe(completion.permit, completion.outcome);
            self.pending.insert(ordinal, None);
        }
        // Report failures immediately while delivering successful observations in request order.
        while let Some(buffered) = self.pending.remove(&self.next_observation) {
            if let Some(done) = buffered {
                driver.observe(done.permit, done.outcome);
            }
            self.next_observation += 1;
        }
    }
}

fn dispatch(post: ScorerPost, scorer: &SystemOneClient, ordinal: u32) -> ScorerWireOutcome {
    let noul = matches!(post, ScorerPost::Noul(_));
    let mut wire = post.dispatch(scorer);
    if noul && let ScorerWireOutcome::Scores(chunk) = &mut wire {
        for row in &mut chunk.observations {
            row.group_id = ordinal;
        }
    }
    wire
}
