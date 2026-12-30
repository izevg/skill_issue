mod lifecycle;

use std::fs;

use serde_json::{Value, json};
use skill_issue_application::{
    ApplicationError,
    ports::{ClockPort, ConfigPort, IndexedSkillRecord, LoadTerminalCommit, StateStorePort},
    pull::{
        ConfirmLoadRequest, LoadSkillRequest, SearchRequest, confirm_skill_load_terminal,
        search_skills, stage_skill_load,
    },
    push::{
        LifecycleDeps, LifecycleEvent, PromptRequest, PushOutcome, handle_lifecycle_event,
        handle_user_prompt,
    },
};
use skill_issue_domain::{
    breaker::BreakerMode,
    governor::SkipReason,
    session::{DeliveryChannel, ScopeKey, SessionRef, TerminalPayload},
};
use skill_issue_harness::HarnessId;

use crate::{args::ReplayMode, output::Failure};

use super::{
    super::super::fixtures::{field, hash},
    data::{Engine, project},
};

impl Engine<'_> {
    pub fn event(&mut self, event: &Value, mode: ReplayMode) -> Result<Value, Failure> {
        self.set_time(event)?;
        let kind = field(event, "type")?;
        let id = field(event, "session_id")?;
        if kind == "storage_fault" {
            return self.admin_event(event, kind);
        }
        if kind == "hook_event"
            && matches!(
                self.store.health_check(),
                Err(ApplicationError::StoreCorrupt(_))
            )
        {
            return super::actions::observe_corrupt_hook(self, event);
        }
        let mut outcome = self.dispatch(event, mode, kind)?;
        let delivery = self.delivery()?;
        outcome["delivery_state"] = delivery.get(id).cloned().unwrap_or_else(|| json!({}));
        outcome["delivered"] = json!(delivered(&outcome["delivery_state"]));
        outcome["delivery_state_by_session"] = delivery;
        outcome["session_id"] = json!(id);
        outcome["turn_id"] = event["turn_id"].clone();
        Ok(outcome)
    }

    pub(super) fn set_time(&self, event: &Value) -> Result<(), Failure> {
        self.clock.set(
            event["timestamp_ms"]
                .as_u64()
                .ok_or_else(|| Failure::usage("Invalid replay clock"))?,
        );
        Ok(())
    }

    fn dispatch(&mut self, event: &Value, mode: ReplayMode, kind: &str) -> Result<Value, Failure> {
        match kind {
            "hook_event" => self.prompt(event, mode),
            "mcp_load" | "native_read" => self.observe_load(event, kind),
            "mcp_lookup" => self.lookup(event),
            "post_compaction" => {
                let session = self.ensure_session(event)?;
                self.invalidate_context(event, session)
            }
            "session_resume" | "session_fork" => self.native_session_start(event),
            "pre_compaction" => Ok(json!({})),
            _ => self.admin_event(event, kind),
        }
    }

    pub(super) fn delivery(&self) -> Result<Value, Failure> {
        let snapshot = self.store.read_ui_snapshot()?;
        let mut reports = serde_json::Map::new();
        for (id, reference) in &self.sessions {
            let state = snapshot
                .sessions
                .iter()
                .find(|state| state.session_ref() == reference);
            let Some(state) = state else { continue };
            let converted = crate::commands::session_status(state, &snapshot);
            let bindings = converted["skills"].as_array().into_iter().flatten();
            let report: serde_json::Map<_, _> = bindings
                .filter_map(|value| {
                    value["skill_id"]
                        .as_str()
                        .map(|id| (id.to_owned(), value["delivery_state"].clone()))
                })
                .collect();
            reports.insert(id.clone(), Value::Object(report));
        }
        Ok(Value::Object(reports))
    }

    pub(super) fn ensure_session(&mut self, event: &Value) -> Result<SessionRef, Failure> {
        let id = field(event, "session_id")?;
        if let Some(session) = self.sessions.get(id) {
            return Ok(session.clone());
        }
        let harness = event["harness"]
            .as_str()
            .and_then(HarnessId::from_slug)
            .unwrap_or(HarnessId::Codex);
        let root = project(self.dir.path(), event)?
            .to_string_lossy()
            .into_owned();
        let scope = ScopeKey::new(&root, &root);
        let session =
            SessionRef::try_root(harness.into(), scope, id).map_err(ApplicationError::from)?;
        self.lifecycle(LifecycleEvent::SessionStart {
            session: session.clone(),
            source_id: format!("fixture-start:{id}"),
            event_ts_ms: self.time(),
        })?;
        self.sessions.insert(id.into(), session.clone());
        Ok(session)
    }

    fn lifecycle(&self, event: LifecycleEvent) -> Result<(), Failure> {
        let result = handle_lifecycle_event(
            &LifecycleDeps {
                store: &self.store,
                update: None,
            },
            event,
        )?;
        if result.transition == skill_issue_application::ports::LifecycleCommitOutcome::Rejected {
            return Err(Failure::unavailable(
                "Replay lifecycle transition was rejected",
            ));
        }
        Ok(())
    }

    fn invalidate_context(&mut self, event: &Value, session: SessionRef) -> Result<Value, Failure> {
        self.lifecycle(LifecycleEvent::CompactGeneration {
            expected_gen: session.generation,
            session: session.clone(),
            source_id: field(event, "event_id")?.into(),
            event_ts_ms: self.time(),
        })?;
        let next = session.with_generation(session.generation + 1);
        let snapshot = self
            .store
            .load_session_snapshot(&next, self.clock.now_ms())?
            .ok_or_else(|| Failure::unavailable("Replay generation did not advance"))?;
        self.sessions
            .insert(field(event, "session_id")?.into(), snapshot.session.clone());
        Ok(json!({"session_generation":snapshot.session.generation}))
    }

    fn time(&self) -> i64 {
        i64::try_from(self.clock.now_ms()).unwrap_or(i64::MAX)
    }

    fn prompt(&mut self, event: &Value, mode: ReplayMode) -> Result<Value, Failure> {
        let turn = field(event, "turn_id")?;
        self.begin_turn(turn);
        if matches!(mode, ReplayMode::BaselineSearch) {
            return self.lookup(event);
        }
        let session = self.ensure_session(event)?;
        let prompt = field(event, "prompt")?;
        let instructions = self.project_instructions(event)?;
        let actual = handle_user_prompt(
            &self.search(),
            &PromptRequest {
                session,
                prompt_id: field(event, "event_id")?.into(),
                host_turn_id: Some(turn.into()),
                request_digest: hash(prompt),
                event_ts_ms: self.time(),
                prompt: prompt.into(),
                project_instructions: instructions,
                dialogue_turns: Vec::new(),
                explicit_reask: event["payload"]["explicit_reask"] == true,
                reset_covered: false,
                extra_footer_bytes: 0,
            },
        );
        let trace = self.take_trace();
        let mut result = outcome(actual)?;
        trace.report(&mut result);
        result["noul_replay_scores"] = json!(
            trace
                .scores
                .iter()
                .filter(|(_, score)| score.none.is_none())
                .map(|(id, score)| (id, score.score(false, Default::default()).probability()))
                .collect::<std::collections::BTreeMap<_, _>>()
        );
        let endpoint = self.config.load_endpoint_config()?;
        let breaker = self.store.load_breaker(endpoint.canonical_identity())?;
        result["breaker_open"] = json!(!matches!(breaker.mode, BreakerMode::Closed));
        Ok(result)
    }

    pub(super) fn project_instructions(&self, event: &Value) -> Result<Option<String>, Failure> {
        let path = project(self.dir.path(), event)?.join("AGENTS.md");
        match fs::read_to_string(path) {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn lookup(&mut self, event: &Value) -> Result<Value, Failure> {
        let project = project(self.dir.path(), event)?
            .to_string_lossy()
            .into_owned();
        let result = search_skills(
            &self.search(),
            &SearchRequest {
                query: field(event, "prompt")?.into(),
                limit: 5,
                include_delivered: true,
                offline: true,
                session: None,
                project_root: project,
                operation_id: field(event, "event_id")?.into(),
                turn_seq: None,
            },
        )?;
        let hits: Vec<_> = result.results.into_iter().map(|hit| hit.skill_id).collect();
        Ok(json!({"skills":hits,"recommended":hits}))
    }

    fn observe_load(&mut self, event: &Value, kind: &str) -> Result<Value, Failure> {
        let session = self.ensure_session(event)?;
        let skill = field(event, "skill_id")?;
        let record = self
            .store
            .load_skill_record(&session.scope.project_root, skill)?
            .ok_or_else(|| ApplicationError::SkillNotFound(skill.into()))?;
        if kind == "native_read" {
            return self.native_read(event, &session, &record);
        }
        self.mcp_load(event, session, record)
    }

    fn mcp_load(
        &self,
        event: &Value,
        session: SessionRef,
        record: IndexedSkillRecord,
    ) -> Result<Value, Failure> {
        let skill = &record.key.skill_id;
        let root = self
            .roots
            .iter()
            .find(|root| root.scope_root_id == record.key.scope_root_id)
            .cloned()
            .ok_or_else(|| ApplicationError::SkillNotFound(skill.clone()))?;
        let invocation_id = event["seq"]
            .as_u64()
            .ok_or_else(|| Failure::usage("Replay load sequence missing"))?;
        let result = stage_skill_load(
            &self.load(),
            &LoadSkillRequest {
                skill_id: skill.into(),
                project_root: session.scope.project_root.clone(),
                root,
                channel: DeliveryChannel::Mcp,
                expected_fingerprint: None,
                session: Some(session.clone()),
                invocation_id,
                deadline_ms: self.time().saturating_add(30_000),
            },
        )?;
        let tokens = if event["outcome"] == "ok" {
            confirm_skill_load_terminal(
                &self.load(),
                &ConfirmLoadRequest {
                    session,
                    skill_key: record.key,
                    invocation_id,
                    channel: DeliveryChannel::Mcp,
                    model_visible_bytes: result.total_bytes,
                    model_visible_sha256: result.file_sha256,
                    receipt_ts_ms: self.time(),
                    event_ts_ms: self.time(),
                    whole_untransformed: true,
                },
            )?;
            result.total_bytes.div_ceil(4)
        } else {
            self.failed_load(session, record, invocation_id)?;
            0
        };
        Ok(json!({"loaded_tokens":tokens}))
    }

    fn failed_load(
        &self,
        session: SessionRef,
        record: IndexedSkillRecord,
        invocation_id: u64,
    ) -> Result<(), Failure> {
        self.store.apply_load_terminal_report(&LoadTerminalCommit {
            session,
            key: record.key,
            invocation_id,
            channel: DeliveryChannel::Mcp,
            payload: TerminalPayload::Failed {
                reason: "fixture load failure".into(),
            },
            mcp_tool_id: None,
            native_witness: None,
            event_ts_ms: self.time(),
        })?;
        Ok(())
    }
}

fn outcome(actual: PushOutcome) -> Result<Value, Failure> {
    Ok(match actual {
        PushOutcome::Recommended(result) => {
            let recommended: Vec<_> = result
                .required_ids
                .iter()
                .chain(&result.optional_ids)
                .collect();
            let abstain = recommended.is_empty();
            json!({
                "recommended":recommended,"required":result.required_ids,"optional":result.optional_ids,
                "primary_recommended":recommended.first(),"injected_chars":result.frame.chars().count(),
                "frame_tokens":result.frame.len().div_ceil(4),"abstain_recorded":abstain,"frame":result.frame,
                "verdict_status":if abstain { "NO_SKILL_NEEDED" } else { "SCORED" },
            })
        }
        PushOutcome::Skipped(reason) => {
            let mut output = json!({"recommended":[],"required":[],"optional":[],"injected_chars":0,"frame_tokens":0});
            output["duplicate_suppressed"] = json!(reason == SkipReason::Duplicate);
            if let Some(code) = super::live::skip_reason(reason)? {
                output["degraded_reason"] = json!(code);
            }
            if reason == SkipReason::Empty {
                output["verdict_status"] = json!("NO_SKILL_NEEDED");
            }
            output
        }
        PushOutcome::Degraded { reason, detail } => {
            let diagnostic = detail
                .strip_prefix("HTTP ")
                .and_then(|value| value.split_once(':'))
                .map(|(status, _)| status.parse::<u16>())
                .transpose();
            let reason = match diagnostic {
                Ok(Some(500..=599)) => "http_5xx",
                _ => reason,
            };
            json!({"recommended":[],"required":[],"optional":[],"degraded_reason":reason,"injected_chars":0,"frame_tokens":0})
        }
    })
}

fn delivered(states: &Value) -> Vec<&String> {
    states
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, state)| *state == "delivered")
        .map(|(skill, _)| skill)
        .collect()
}
