//! Thin admission and reservation helpers delegating to domain primitives.

use skill_issue_application::ports::{
    BreakerFence, ClaimPromptOwnerRequest, PermitAdmission, PostDebitRequest, PromptOwnerOutcome,
    PromptReservationOutcome, ReservePromptRequest,
};
use skill_issue_domain::breaker::{BreakerMode, BreakerState, TripOrigin};
use skill_issue_domain::governor::{OperationScope, PostLimit, SkipReason};
use skill_issue_domain::session::{BindingStatus, EventReceipt, SessionRef, TransitionOutcome};

use super::{CommittedPermit, MemoryStore};

fn breaker_denial(breaker: &BreakerState) -> PermitAdmission {
    match breaker.trip_origin {
        Some(TripOrigin::Auth) => PermitAdmission::AuthOrigin,
        Some(TripOrigin::Transport) => PermitAdmission::TransportOrigin,
        None => PermitAdmission::Denied(SkipReason::BreakerDenied),
    }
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
                rec.available
                    && roots.iter().any(|root| {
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
        for rec in visible {
            winners
                .entry(rec.key.skill_id.clone())
                .or_insert_with(|| rec.clone());
        }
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
        let now_i64 = i64::try_from(now).unwrap_or(i64::MAX);
        if BreakerFence::capture(&breaker) != req.fence
            || matches!(breaker.mode, BreakerMode::Open)
            || req.fence.lease_until_ms.is_some_and(|end| now_i64 > end)
        {
            return Err(breaker_denial(&breaker));
        }
        if now_i64 < breaker.retry_until_ms {
            return Err(PermitAdmission::Denied(SkipReason::RetryAfter));
        }
        let mut global = self.permit_ledger.borrow_mut();
        let mut endpoints = self.permit_endpoints.borrow_mut();
        if !has_capacity(req, &global, &endpoints) {
            return Err(PermitAdmission::Denied(SkipReason::Budget));
        }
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
        if let Some((session, mark)) = &req.debounce {
            self.debounce
                .borrow_mut()
                .insert(session.key.clone(), mark.clone());
        }
        Ok(spent)
    }

    pub(super) fn complete_breaker(
        &self,
        req: &super::BreakerFinalizeRequest,
        current: &BreakerState,
    ) -> Option<BreakerState> {
        let valid = match &req.permit {
            Some(permit) => self.verifies_permit(req, permit),
            None => {
                req.fence.owner.is_some()
                    && req.outcome
                        == skill_issue_domain::breaker::CompletionOutcome::LocalPolicyDenied
            }
        };
        if !valid {
            return None;
        }
        if let Some(auth) = &req.paired_auth
            && !self.verifies_pair(req, auth)
        {
            return None;
        }
        if let Some(embargo) = &req.after_embargo {
            if !self.verifies_pair(req, embargo) {
                return None;
            }
            let receipts = self.embargo_receipts.borrow();
            return req.complete(current, Some(receipts.get(&embargo.id)?));
        }
        (req.fence == BreakerFence::capture(current))
            .then(|| req.complete(current, None))
            .flatten()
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

    fn verifies_pair(&self, req: &super::BreakerFinalizeRequest, other: &CommittedPermit) -> bool {
        req.fence.owner.is_none()
            && req.permit.as_ref().is_some_and(|permit| {
                permit.scope == other.scope
                    && permit.id != other.id
                    && self.verifies_permit(req, other)
            })
    }

    pub(super) fn update_topic(&self, session: &SessionRef, invalidate: bool, reset_pending: bool) {
        if invalidate && let Some(anchor) = self.anchors.borrow_mut().get_mut(&session.key) {
            anchor.unresolved_substantive = true;
        }
        if reset_pending {
            self.reset_pending
                .borrow_mut()
                .insert((session.key.clone(), session.generation));
        }
    }

    pub(super) fn reserve(&self, req: &ReservePromptRequest) -> PromptReservationOutcome {
        let mut reg = self.registry.borrow_mut();
        let receipt_key = (
            req.session.key.clone(),
            req.session.generation,
            req.prompt_id.clone(),
        );
        if reg.reservations.contains_key(&receipt_key) {
            return PromptReservationOutcome::Duplicate;
        }
        let Some(turn_seq) = reg.reserve_turn(
            &req.session,
            &req.prompt_id,
            &req.request_digest,
            req.event_ts_ms,
            req.event_ts_ms,
        ) else {
            return PromptReservationOutcome::Duplicate;
        };
        if let Some(touch) = self.on_reserve_hook.borrow_mut().take() {
            reg.record_touch(
                &req.session,
                touch,
                u64::try_from(req.event_ts_ms).unwrap_or(0),
                req.event_ts_ms,
            );
        }
        PromptReservationOutcome::Reserved {
            turn_seq,
            owner_token: req.owner_token.clone(),
            catalog_revision: reg.catalog.revision,
        }
    }

    pub(super) fn claim_owner(&self, req: &ClaimPromptOwnerRequest) -> PromptOwnerOutcome {
        let mut reg = self.registry.borrow_mut();
        let key = (req.session.key.clone(), req.session.generation);
        let live_ok = reg.sessions.get(&req.session.key).is_some_and(|s| {
            s.session_ref() == &req.session && s.last_applied_turn_seq < req.turn_seq
        }) && reg.catalog.revision == req.catalog_revision;
        if !live_ok {
            return PromptOwnerOutcome::StaleFence;
        }
        let mut owners = self.inflight_owners.borrow_mut();
        if owners.contains_key(&key) {
            reg.apply_turn_skipped(
                &req.session,
                &req.prompt_id,
                req.turn_seq,
                req.event_ts_ms,
                req.event_ts_ms,
            );
            self.update_topic(
                &req.session,
                req.substantive,
                req.substantive && req.reset_pending,
            );
            return PromptOwnerOutcome::InFlight;
        }
        owners.insert(key, req.owner_token.clone());
        PromptOwnerOutcome::Claimed
    }

    pub(super) fn stage(&self, commit: &super::LoadStageCommit) -> super::LoadStageOutcome {
        use super::LoadStageOutcome;
        let mut registry = self.registry.borrow_mut();
        let Some(session) = registry
            .sessions
            .get(&commit.session.key)
            .filter(|state| state.session_ref() == &commit.session)
        else {
            return LoadStageOutcome::StaleScope;
        };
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
        if !row_matches || !self.roots.borrow().iter().any(|root| root == &commit.root) {
            return LoadStageOutcome::CatalogMismatch;
        }
        let receipt = EventReceipt::RequestLoad {
            generation: commit.session.generation,
            invocation_id: commit.slot.invocation_id,
        };
        if registry
            .receipts
            .contains_key(&(commit.session.key.clone(), receipt))
        {
            return LoadStageOutcome::DuplicateReceipt;
        }
        match session
            .bindings
            .get(&commit.key.slot_id())
            .filter(|b| b.key == commit.key)
            .map(|b| &b.status)
        {
            Some(BindingStatus::Delivered) => return LoadStageOutcome::AlreadyDelivered,
            Some(BindingStatus::LoadPending(_)) => return LoadStageOutcome::PendingConflict,
            _ => {}
        }
        let applied = registry.request_load(
            &commit.session,
            &commit.key,
            commit.slot.clone(),
            commit.event_ts_ms,
            commit.event_ts_ms,
        );
        if applied == TransitionOutcome::Applied {
            LoadStageOutcome::Staged
        } else {
            LoadStageOutcome::CatalogMismatch
        }
    }
}

fn has_capacity(
    req: &PostDebitRequest,
    ledger: &skill_issue_domain::governor::DebitLedger,
    endpoints: &std::collections::BTreeMap<u64, String>,
) -> bool {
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
    turn_ok
        && session_ok
        && cfg
            .max_posts_per_minute
            .allows(minute.saturating_add(offset))
}
