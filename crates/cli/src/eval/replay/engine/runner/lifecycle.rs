use serde_json::{Value, json};
use skill_issue_application::{
    ApplicationError,
    ports::StateStorePort,
    push::{LifecycleDeps, ToolObserveDeps},
};
use skill_issue_domain::session::{BindingStatus, SessionRef, SessionState};
use skill_issue_harness::{
    HarnessId, SkillEvent, adapter_for,
    protocol::{HookBinding, HookDeps, HookEventEvidence, run_hook},
};

use super::{Engine, Failure, field};

impl Engine<'_> {
    pub(super) fn native_session_start(&mut self, event: &Value) -> Result<Value, Failure> {
        let session_id = field(event, "session_id")?;
        let payload = native_payload(event, session_id)?;
        let (mut observed, source) = match parse_start(&payload, session_id)? {
            NativeStart::Resume { host } => (self.native_resume(event, &payload, &host)?, "resume"),
            NativeStart::Fork { host, child } => {
                (self.native_fork(event, &payload, &host, &child)?, "fork")
            }
        };
        observed["native_session_start_source"] = json!(source);
        Ok(observed)
    }

    fn run_native_start(
        &self,
        event: &Value,
        payload: &str,
        binding: HookBinding,
        parent: Option<SessionRef>,
    ) -> Result<(), Failure> {
        let deps = HookDeps {
            push: self.search(),
            tool_observe: ToolObserveDeps {
                store: &self.store,
                fs: &self.fs,
                clock: self.clock.as_ref(),
            },
            lifecycle: LifecycleDeps {
                store: &self.store,
                update: None,
            },
        };
        let evidence = HookEventEvidence {
            binding,
            parent,
            event_id: field(event, "event_id")?.into(),
            host_turn_id: None,
            event_ts_ms: self.time(),
            mcp_insertion: None,
        };
        let response = run_hook(
            adapter_for(HarnessId::Codex).as_ref(),
            payload,
            &deps,
            |_| Some(evidence),
        );
        if !response.stderr.is_empty() {
            return Err(Failure::unavailable(&response.stderr));
        }
        Ok(())
    }

    fn native_resume(
        &mut self,
        event: &Value,
        payload: &str,
        host: &str,
    ) -> Result<Value, Failure> {
        let current = self.sessions.get(host).cloned().ok_or_else(invalid)?;
        let binding = HookBinding::from_verified_launcher(current.clone(), host.into(), None)
            .ok_or_else(invalid)?;
        let before = self.store.load_registry()?;
        let prior = before.sessions.get(&current.key).ok_or_else(invalid)?;
        self.run_native_start(event, payload, binding, None)?;
        let registry = self.store.load_registry()?;
        let state = registry
            .sessions
            .get(&current.key)
            .filter(|state| state.session_ref().generation == current.generation + 1)
            .ok_or_else(|| Failure::unavailable("Native resume did not advance generation"))?;
        let bindings = resumed_bindings(prior, state)?;
        self.sessions
            .insert(host.into(), state.session_ref().clone());
        Ok(
            json!({"session_generation": state.session_ref().generation, "resumed_bindings": bindings}),
        )
    }

    fn native_fork(
        &mut self,
        event: &Value,
        payload: &str,
        host: &str,
        child_id: &str,
    ) -> Result<Value, Failure> {
        let parent = self.sessions.get(host).cloned().ok_or_else(invalid)?;
        let child = SessionRef::try_child(
            parent.key.harness.clone(),
            parent.scope.clone(),
            match HookBinding::child_identity(host, child_id) {
                skill_issue_domain::session::HostIdentity::Child(id) => id,
                _ => return Err(invalid()),
            },
        )
        .map_err(ApplicationError::from)?;
        let binding =
            HookBinding::from_verified_launcher(child.clone(), host.into(), Some(child_id.into()))
                .ok_or_else(invalid)?;
        self.run_native_start(event, payload, binding, Some(parent.clone()))?;
        let registry = self.store.load_registry()?;
        let state = registry
            .sessions
            .get(&child.key)
            .filter(|state| state.parent_key.as_ref() == Some(&parent.key))
            .ok_or_else(invalid)?;
        self.sessions
            .insert(child_id.into(), state.session_ref().clone());
        Ok(json!({"session_generation":state.session_ref().generation,"parent_session_id":host}))
    }
}

fn resumed_bindings(prior: &SessionState, resumed: &SessionState) -> Result<Vec<Value>, Failure> {
    let mut observed = Vec::new();
    for (slot, binding) in &prior.bindings {
        if binding.status == BindingStatus::Fresh {
            continue;
        }
        let saved = resumed
            .bindings
            .get(slot)
            .filter(|saved| {
                saved.generation == resumed.session_ref().generation
                    && saved.key == binding.key
                    && saved.status == BindingStatus::LoadUnknown
            })
            .ok_or_else(|| {
                Failure::unavailable("Native resume lost a versioned LoadUnknown binding")
            })?;
        observed.push(json!({
            "scope_root_id": saved.key.scope_root_id, "skill_id": saved.key.skill_id,
            "version_hash": saved.key.version_hash, "generation": saved.generation,
            "status": format!("{:?}", saved.status)
        }));
    }
    Ok(observed)
}

enum NativeStart {
    Resume { host: String },
    Fork { host: String, child: String },
}

fn parse_start(payload: &str, session_id: &str) -> Result<NativeStart, Failure> {
    let event = adapter_for(HarnessId::Codex)
        .parse_event(payload)
        .map_err(|_| invalid())?;
    let SkillEvent::SessionStart { hint, source } = event else {
        return Err(invalid());
    };
    match (source.as_deref(), hint.host_session_id, hint.child_id_opt) {
        (Some("resume"), Some(host), None) if host == session_id => {
            Ok(NativeStart::Resume { host })
        }
        (Some("fork"), Some(host), Some(child)) if child == session_id => {
            Ok(NativeStart::Fork { host, child })
        }
        _ => Err(invalid()),
    }
}

fn native_payload(event: &Value, session_id: &str) -> Result<String, Failure> {
    let parent_id = event["parent_session_id"].as_str();
    Ok(json!({
        "hook_event_name": field(event, "event_name")?,
        "session_id": parent_id.unwrap_or(session_id),
        "child_id": parent_id.map(|_| session_id),
        "source": field(event, "source")?,
    })
    .to_string())
}

fn invalid() -> Failure {
    Failure::usage(
        "Native Codex SessionStart did not provide the expected replay identity and source",
    )
}

#[cfg(test)]
mod tests;
