use super::super::super::digest;
use super::super::{TestResult, audit, confirmation, published, refresh, run, status};
use serde_json::json;
use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_application::ports::{LocalReplayAttestation, StateStorePort};
use skill_issue_domain::governance::{
    LiveSkillDigest, STAGE1_RULES_PREIMAGE, canonical_corpus_payload, canonical_entry_alias_payload,
};

#[test]
fn passing_fixture_replay_cannot_attest_operator_catalog() -> TestResult {
    let sandbox = published()?;
    let store = SqliteStore::open(sandbox.path().join("data/state.db"))?;
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/benchmarks/fixtures/replay-v1.jsonl"
    );

    let report = run(
        &sandbox,
        &["eval", "--cases", fixture, "--mode", "hybrid", "--offline"],
    )?;
    let persisted = store.load_local_replay_attestation()?;

    assert_eq!(report["passed"], 23);
    assert_eq!(persisted, None);
    assert!(report.get("attestation").is_none());
    Ok(())
}

fn stale_import(alias: &str, pinned: &str) -> TestResult {
    let sandbox = published()?;
    let store = SqliteStore::open(sandbox.path().join("data/state.db"))?;
    let old = status(&sandbox)?;
    let skill = LiveSkillDigest {
        scope_root_id: "global".into(),
        skill_id: "pdf-extract".into(),
        text_digest: old["active"][0]["expected_text_digest"]
            .as_str()
            .ok_or("text digest")?
            .into(),
    };
    let att = LocalReplayAttestation {
        corpus_digest: digest(&canonical_corpus_payload(std::slice::from_ref(&skill))),
        rules_digest: digest(STAGE1_RULES_PREIMAGE),
        alias_digest: old["alias_set_digest"].as_str().ok_or("set digest")?.into(),
        test_set_digest: digest(b"operator test set"),
        attested_at_ms: 900,
    };
    store.save_local_replay_attestation(&att)?;
    let imported = json!({"schema_version": 1, "entries": [{
        "namespace":"global","skill_id":"pdf-extract","expected_text_digest":skill.text_digest,
        "aliases":[alias], "evidence_status":"local_replay_verified", "approved_at_ms":900,
        "corpus_digest":att.corpus_digest, "rules_digest":att.rules_digest, "test_set_digest":att.test_set_digest,
        "alias_digest":digest(&canonical_entry_alias_payload(&[pinned.into()]))
    }]});
    sandbox.write("import.json", imported.to_string())?;
    let args = ["library", "aliases", "import", "--file", "../import.json"];
    let plan = run(&sandbox, &[args.as_slice(), &["--plan", "--json"]].concat())?;

    let applied = run(
        &sandbox,
        &[args.as_slice(), &["--apply"], &confirmation(&plan)?].concat(),
    )?;
    let indexed = refresh(&sandbox)?;
    let live = status(&sandbox)?;
    let report = audit(&sandbox)?;

    assert_eq!(
        applied["alias_set_digest"] == att.alias_digest,
        alias == "frizzle"
    );
    assert_eq!(indexed["alias_set_digest"], applied["alias_set_digest"]);
    assert_eq!(live["active"][0]["evidence_status"], "stale_unverified");
    assert_eq!(report["overlay"]["active"], live["active"]);
    assert_eq!(
        report["facets"]["skills"][0]["evidence_status"],
        "stale_unverified"
    );
    assert_eq!(
        report["overlay"]["evidence_breakdown"]["stale_unverified"],
        1
    );
    Ok(())
}

#[test]
fn matching_entry_pin_cannot_certify_changed_set_after_import() -> TestResult {
    stale_import("changedalias", "changedalias")
}

#[test]
fn matching_set_cannot_certify_wrong_entry_pin_after_import() -> TestResult {
    stale_import("frizzle", "wrongentry")
}
