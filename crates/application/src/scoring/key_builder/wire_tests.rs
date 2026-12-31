use super::*;

fn input() -> ScoredCandidateItem {
    ScoredCandidateItem {
        handle: 7,
        scope_root_id: "global".into(),
        skill_id: "query".into(),
        name: "Query \"Plan\"".into(),
        description: "Explain \\ review".into(),
        fingerprint: "catalog-version".into(),
    }
}

const STATE: &str = "Résumé\nsecond\tline\u{0001}";
const PREFIX: &str = r#"{"model":"scorer-v1","state":"Résumé\nsecond\tline\u0001","questions":"#;

#[test]
fn noul_cache_key_embeds_exact_json_for_approved_state_and_candidate() {
    // Arrange
    let candidate = input();
    let candidates = [candidate];
    let key_parts = KeyBuildParams {
        endpoint_key: "scorer.example",
        model_pin: "scorer-v1",
        policy_revision: 1,
        scope_digest: scope_digest_unbound(),
        catalog_fingerprint: "catalog-version",
        mode: "noul",
        rendered_state: STATE,
        candidates: &candidates,
    };

    // Act
    let key = build_mode_key(&key_parts);

    // Assert
    assert_eq!(key.scope_digest, "unbound");
    assert_eq!(
        key.authorized_request_bodies,
        [format!(
            "{PREFIX}{}",
            concat!(
                r#"{"s7":{"type":"noul","instructions":"Does fulfilling CURRENT REQUEST require loading skill "#,
                r#"`Query \"Plan\"`? Scope: Explain \\ review. Return false for casual conversation, "#,
                r#"brief acknowledgments, or tasks outside this scope."}}}"#,
            ),
        )]
    );
}

#[test]
fn choice_cache_key_binds_exact_wire_body_and_group_handles() {
    // Arrange
    let candidate = input();
    let candidates = [candidate];
    let key_parts = KeyBuildParams {
        endpoint_key: "scorer.example",
        model_pin: "scorer-v1",
        policy_revision: 1,
        scope_digest: "verified-scope",
        catalog_fingerprint: "catalog-version",
        mode: "choice",
        rendered_state: STATE,
        candidates: &candidates,
    };

    // Act
    let key = build_mode_key(&key_parts);

    // Assert
    assert_eq!(
        key.authorized_request_bodies,
        [format!(
            "{PREFIX}{}",
            concat!(
                r#"{"skills":{"type":"choice","instructions":"Select the skill required to fulfill "#,
                r#"CURRENT REQUEST, or __none__ if no skill applies.","criteria":{"s7":"Query \"Plan\". "#,
                r#"Explain \\ review","__none__":"No skill is required: casual conversation, "#,
                r#"brief acknowledgment, or general task."}}}}"#,
            ),
        )]
    );
    assert_eq!(
        key.choice_groups,
        [ChoiceGroup {
            id: 0,
            handles: vec![7]
        }]
    );
}
