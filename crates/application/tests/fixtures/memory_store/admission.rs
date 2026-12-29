//! Conditional state transitions shared by application contract fixtures.

use skill_issue_application::ports::{
    BreakerFence, PermitAdmission, PostDebitRequest, PromptReservationOutcome, ReservePromptRequest,
};
use skill_issue_domain::breaker::{BreakerMode, BreakerState, TripOrigin};
use skill_issue_domain::governor::{OperationScope, PostLimit, SkipReason};
use skill_issue_domain::session::SessionRef;

use super::{CommittedPermit, MemoryStore};

fn require(condition: bool, denial: PermitAdmission) -> Result<(), PermitAdmission> {
    condition.then_some(()).ok_or(denial)
}

fn breaker_denial(breaker: &BreakerState) -> PermitAdmission {
    breaker.trip_origin.map_or(
        PermitAdmission::Denied(SkipReason::BreakerDenied),
        |origin| {
            [
                PermitAdmission::TransportOrigin,
                PermitAdmission::AuthOrigin,
            ][usize::from(origin == TripOrigin::Auth)]
            .clone()
        },
    )
}

impl MemoryStore {
    pub(super) fn visible_winners(
        &self,
        project: &str,
    ) -> std::collections::BTreeMap<String, super::IndexedSkillRecord> {
        let roots = self.roots.borrow();
        let skills = self.skills.borrow();
        let mut visible: Vec<_> = skills
            .iter()
            .filter(|rec| {
                roots.iter().any(|root| {
                    root.scope_root_id == rec.key.scope_root_id
                        && root
                            .project_key
                            .as_ref()
                            .is_none_or(|owner| owner == project)
                })
            })
            .collect();
        visible.sort_by_key(|rec| {
            (
                std::cmp::Reverse(rec.scope_priority),
                &rec.key.scope_root_id,
                &rec.rel_path,
            )
        });
        let mut winners = std::collections::BTreeMap::new();
        visible.into_iter().for_each(|rec| {
            winners
                .entry(rec.key.skill_id.clone())
                .or_insert_with(|| rec.clone());
        });
        winners
    }

    pub(super) fn admit(&self, req: &PostDebitRequest) -> Result<CommittedPermit, PermitAdmission> {
        let breaker = self
            .breakers
            .borrow()
            .get(&req.endpoint_key)
            .cloned()
            .unwrap_or_else(BreakerState::closed);
        let now = req.grant.now_ms;
        require(
            BreakerFence::capture(&breaker) == req.fence
                && !matches!(breaker.mode, BreakerMode::Open)
                && req
                    .fence
                    .lease_until_ms
                    .is_none_or(|end| i64::try_from(now).unwrap_or(i64::MAX) <= end),
            breaker_denial(&breaker),
        )?;
        require(
            i64::try_from(now).unwrap_or(i64::MAX) >= breaker.retry_until_ms,
            PermitAdmission::Denied(SkipReason::RetryAfter),
        )?;
        let mut global = self.permit_ledger.borrow_mut();
        let mut endpoints = self.permit_endpoints.borrow_mut();
        check_capacity(req, &global, &endpoints)?;
        let mut grant = req.grant.clone();
        grant.config.max_posts_per_minute = PostLimit::Unlimited;
        let (granted, permit) = global
            .grant_permit(&grant)
            .map_err(PermitAdmission::Denied)?;
        let (consumed, spent) = granted
            .consume_permit(permit.id)
            .ok_or(PermitAdmission::Denied(SkipReason::Budget))?;
        *global = consumed;
        endpoints.insert(permit.id, req.endpoint_key.clone());
        self.permit_fences
            .borrow_mut()
            .insert(permit.id, req.fence.clone());
        req.debounce
            .as_ref()
            .into_iter()
            .for_each(|(session, mark)| {
                self.debounce
                    .borrow_mut()
                    .insert(session.key.clone(), mark.clone());
            });
        Ok(spent)
    }

    pub(super) fn complete_breaker(
        &self,
        req: &super::BreakerFinalizeRequest,
        current: &BreakerState,
    ) -> Option<BreakerState> {
        let valid = req.permit.as_ref().map_or_else(
            || {
                req.fence.owner.is_some()
                    && req.outcome
                        == skill_issue_domain::breaker::CompletionOutcome::LocalPolicyDenied
            },
            |permit| self.verifies_permit(req, permit),
        );
        valid.then_some(())?;
        req.paired_auth
            .as_ref()
            .is_none_or(|auth| self.verifies_pair(req, auth))
            .then_some(())?;
        req.after_embargo.as_ref().map_or_else(
            || {
                (req.fence == BreakerFence::capture(current))
                    .then(|| req.complete(current, None))
                    .flatten()
            },
            |embargo| self.complete_after_embargo(req, current, embargo),
        )
    }

    fn verifies_permit(
        &self,
        req: &super::BreakerFinalizeRequest,
        permit: &CommittedPermit,
    ) -> bool {
        self.permit_ledger
            .borrow()
            .permits
            .iter()
            .any(|spent| spent == permit && spent.consumed)
            && self.permit_endpoints.borrow().get(&permit.id) == Some(&req.endpoint_key)
            && self.permit_fences.borrow().get(&permit.id) == Some(&req.fence)
    }

    fn complete_after_embargo(
        &self,
        req: &super::BreakerFinalizeRequest,
        current: &BreakerState,
        embargo: &CommittedPermit,
    ) -> Option<BreakerState> {
        self.verifies_pair(req, embargo).then_some(())?;
        let receipts = self.embargo_receipts.borrow();
        req.complete(current, Some(receipts.get(&embargo.id)?))
    }

    fn verifies_pair(&self, req: &super::BreakerFinalizeRequest, other: &CommittedPermit) -> bool {
        req.fence.owner.is_none()
            && req.permit.as_ref().is_some_and(|permit| {
                permit.scope == other.scope
                    && permit.id != other.id
                    && self.verifies_permit(req, other)
            })
    }

    pub(super) fn update_topic(&self, session: &SessionRef, invalidate: bool, reset_pending: bool) {
        invalidate.then(|| {
            self.anchors
                .borrow_mut()
                .get_mut(&session.key)
                .map(|anchor| anchor.unresolved_substantive = true)
        });
        let key = (session.key.clone(), session.generation);
        reset_pending.then(|| self.reset_pending.borrow_mut().insert(key));
    }

    pub(super) fn reserve(&self, req: &ReservePromptRequest) -> PromptReservationOutcome {
        self.reserve_with_owner(req)
            .unwrap_or_else(|outcome| outcome)
    }

    fn reserve_with_owner(
        &self,
        req: &ReservePromptRequest,
    ) -> Result<PromptReservationOutcome, PromptReservationOutcome> {
        let mut reg = self.registry.borrow_mut();
        let key = (req.session.key.clone(), req.session.generation);
        let receipt_key = (key.0.clone(), key.1, req.prompt_id.clone());
        let was_reserved = reg.reservations.contains_key(&receipt_key);
        let turn_seq = reg
            .reserve_turn(
                &req.session,
                &req.prompt_id,
                &req.request_digest,
                req.event_ts_ms,
            )
            .ok_or(PromptReservationOutcome::Duplicate)?;
        let mut owners = self.inflight_owners.borrow_mut();
        let busy = owners.contains_key(&key);
        (busy && !was_reserved).then(|| {
            reg.apply_turn_skipped(&req.session, &req.prompt_id, turn_seq, req.event_ts_ms);
            self.update_topic(
                &req.session,
                req.substantive,
                req.substantive && req.reset_pending,
            );
        });
        (!busy)
            .then_some(())
            .ok_or(PromptReservationOutcome::InFlight)?;
        (!was_reserved)
            .then_some(())
            .ok_or(PromptReservationOutcome::Duplicate)?;
        self.on_reserve_hook
            .borrow_mut()
            .take()
            .into_iter()
            .for_each(|touch| {
                reg.record_touch(
                    &req.session,
                    touch,
                    u64::try_from(req.event_ts_ms).unwrap_or(0),
                );
            });
        owners.insert(key, req.owner_token.clone());
        Ok(PromptReservationOutcome::Reserved {
            turn_seq,
            owner_token: req.owner_token.clone(),
            catalog_revision: reg.catalog.revision,
        })
    }
}

fn check_capacity(
    req: &PostDebitRequest,
    ledger: &skill_issue_domain::governor::DebitLedger,
    endpoints: &std::collections::BTreeMap<u64, String>,
) -> Result<(), PermitAdmission> {
    let now = req.grant.now_ms;
    let usage = ledger.usage_at(&req.grant.scope, now);
    let minute = ledger
        .permits
        .iter()
        .filter(|p| {
            endpoints.get(&p.id) == Some(&req.endpoint_key)
                && p.charged_ms <= now
                && now < p.charged_ms.saturating_add(60_000)
        })
        .count() as u64;
    let offset = req.required_posts.saturating_sub(1);
    let cfg = req.grant.config;
    let doctor = matches!(req.grant.scope, OperationScope::DoctorProbe { .. });
    let turn_usage = usage.turn_or_op.saturating_add(offset);
    let turn_ok =
        (doctor && turn_usage == 0) || (!doctor && cfg.max_posts_per_turn.allows(turn_usage));
    let session_ok = doctor
        || matches!(req.grant.scope, OperationScope::UnboundSearch { .. })
        || cfg
            .max_posts_per_session
            .allows(usage.session.saturating_add(offset));
    require(
        turn_ok
            && session_ok
            && cfg
                .max_posts_per_minute
                .allows(minute.saturating_add(offset)),
        PermitAdmission::Denied(SkipReason::Budget),
    )
}

impl MemoryStore {
    pub(super) fn stage(&self, commit: &super::LoadStageCommit) -> super::LoadStageOutcome {
        self.try_stage(commit)
            .map_or_else(|outcome| outcome, |()| super::LoadStageOutcome::Staged)
    }

    fn try_stage(&self, commit: &super::LoadStageCommit) -> Result<(), super::LoadStageOutcome> {
        use super::LoadStageOutcome;
        use skill_issue_domain::session::{BindingStatus, EventReceipt, TransitionOutcome};

        let mut registry = self.registry.borrow_mut();
        let session = registry
            .sessions
            .get(&commit.session.key)
            .filter(|state| state.session_ref() == &commit.session)
            .ok_or(LoadStageOutcome::StaleScope)?;
        let row_matches = self
            .visible_winners(&commit.session.scope.project_root)
            .get(&commit.key.skill_id)
            .is_some_and(|row| {
                row.key == commit.key
                    && row.rel_path == commit.rel_path
                    && row.resources == commit.resources
                    && row.digest == commit.slot.expected_digest
                    && row.bytes == commit.slot.expected_bytes
            });
        let root_matches = self.roots.borrow().iter().any(|root| root == &commit.root);
        (row_matches && root_matches)
            .then_some(())
            .ok_or(LoadStageOutcome::CatalogMismatch)?;
        let receipt = EventReceipt::RequestLoad {
            generation: commit.session.generation,
            invocation_id: commit.slot.invocation_id,
        };
        (!registry
            .receipts
            .contains_key(&(commit.session.key.clone(), receipt)))
        .then_some(())
        .ok_or(LoadStageOutcome::DuplicateReceipt)?;
        let binding = session
            .bindings
            .get(&commit.key.slot_id())
            .filter(|binding| binding.key == commit.key)
            .map(|b| &b.status);
        (!matches!(binding, Some(BindingStatus::Delivered)))
            .then_some(())
            .ok_or(LoadStageOutcome::AlreadyDelivered)?;
        (!matches!(binding, Some(BindingStatus::LoadPending(_))))
            .then_some(())
            .ok_or(LoadStageOutcome::PendingConflict)?;
        let applied = registry.request_load(
            &commit.session,
            &commit.key,
            commit.slot.clone(),
            commit.event_ts_ms,
        );
        (applied == TransitionOutcome::Applied)
            .then_some(())
            .ok_or(LoadStageOutcome::CatalogMismatch)
    }
}
