use std::{
    collections::{BTreeMap, BTreeSet},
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
    in_flight: BTreeSet<u32>,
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
            if window.in_flight.is_empty() {
                break;
            }
            let Ok(completion) = received.recv() else {
                break;
            };
            window.in_flight.remove(&completion.ordinal);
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
        while !self.exhausted && self.in_flight.len() + self.pending.len() < parallelism {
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
                Ok(_) => {
                    self.in_flight.insert(ordinal);
                }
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

#[cfg(test)]
mod tests {
    use skill_issue_application::ports::{BreakerFence, NoulChunkRequest, SystemOneEndpointConfig};
    use skill_issue_domain::{
        breaker::BreakerState,
        governor::{CommittedPermit, OperationScope},
    };

    use super::*;

    struct Driver {
        posts: std::vec::IntoIter<ScorerPost>,
        observations: Vec<(u64, ScorerWireOutcome)>,
    }

    impl ScorerPhaseDriver for Driver {
        fn next_post(&mut self) -> Option<ScorerPost> {
            self.posts.next()
        }

        fn observe(&mut self, permit: u64, outcome: ScorerWireOutcome) {
            self.observations.push((permit, outcome));
        }
    }

    fn expired_post(id: u64) -> Result<ScorerPost, skill_issue_application::ApplicationError> {
        Ok(ScorerPost::Noul(NoulChunkRequest {
            endpoint: SystemOneEndpointConfig::validate_new(
                "http://127.0.0.1:1",
                "judge@1.2.3",
                None,
            )?,
            state: String::new(),
            candidates: Vec::new(),
            wire_body: "{}".into(),
            deadline_ms: 0,
            permit: CommittedPermit {
                id,
                scope: OperationScope::UnboundSearch {
                    operation_id: "phase".into(),
                },
                charged_ms: 0,
                consumed: true,
            },
            fence: BreakerFence::capture(&BreakerState::closed()),
            allow_auth: false,
        }))
    }

    #[test]
    fn a_completed_post_frees_the_slot_and_an_empty_window_ends_the_phase()
    -> Result<(), skill_issue_application::ApplicationError> {
        // Arrange
        let mut driver = Driver {
            posts: vec![expired_post(41)?, expired_post(42)?].into_iter(),
            observations: Vec::new(),
        };
        // Act
        run(&SystemOneClient, &mut driver, 1);
        // Assert
        assert_eq!(
            driver.observations,
            [
                (41, ScorerWireOutcome::Timeout),
                (42, ScorerWireOutcome::Timeout)
            ]
        );
        Ok(())
    }

    #[test]
    fn pending_buffered_completions_count_against_the_parallelism_window()
    -> Result<(), skill_issue_application::ApplicationError> {
        // Arrange
        let mut window = Window {
            next_send: 2,
            next_observation: 0,
            pending: BTreeMap::from([(1, None)]),
            in_flight: BTreeSet::from([0]),
            exhausted: false,
        };
        let mut driver = Driver {
            posts: vec![expired_post(43)?].into_iter(),
            observations: Vec::new(),
        };
        let (send, _received) = mpsc::channel();
        // Act
        thread::scope(|scope| {
            window.fill(scope, &SystemOneClient, &mut driver, 2, &send);
        });
        // Assert
        assert_eq!(window.in_flight.len(), 1);
        assert_eq!(driver.posts.len(), 1);
        Ok(())
    }
}
