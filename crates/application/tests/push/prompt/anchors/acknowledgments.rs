use super::*;

macro_rules! changed_anchor {
    ($test:ident, $change:expr) => {
        #[test]
        fn $test() -> Result<(), String> {
            // Arrange
            let h = PushHarness::new(5_000)?;
            h.store.allow_turn(&h.sref, "p2", 2, 5_000);
            let mut previous = h.anchored_snapshot(&["sql"]);
            let anchor = previous.anchor.as_mut().ok_or("fixture has no anchor")?;
            $change(anchor);
            h.store.reserve("p2", 2, previous);
            h.scorer.set_noul(vec![0], MockScorer::score_single(0, 8_500));

            // Act
            let output = h.send("p2", "ok", 5_000);

            // Assert
            assert!(matches!(output, PushOutcome::Recommended(ref result) if result.posts_sent == 1));
            Ok(())
        }
    }
}

changed_anchor!(
    ack_rescores_without_anchor_topics,
    |anchor: &mut skill_issue_application::ports::SemanticAnchor| anchor.topic_hashes.clear()
);
changed_anchor!(
    ack_rescores_after_generation_change,
    |anchor: &mut skill_issue_application::ports::SemanticAnchor| anchor.generation = 0
);
changed_anchor!(
    ack_rescores_after_catalog_change,
    |anchor: &mut skill_issue_application::ports::SemanticAnchor| anchor.catalog_revision += 1
);
changed_anchor!(
    ack_rescores_after_privacy_policy_change,
    |anchor: &mut skill_issue_application::ports::SemanticAnchor| anchor.policy_revision += 1
);
changed_anchor!(
    ack_rescores_after_endpoint_change,
    |anchor: &mut skill_issue_application::ports::SemanticAnchor| anchor.endpoint_key =
        "old.endpoint".into()
);
changed_anchor!(
    ack_rescores_after_control_change,
    |anchor: &mut skill_issue_application::ports::SemanticAnchor| anchor.controls.ema_alpha_bps = 1
);
changed_anchor!(
    ack_rescores_after_unresolved_substantive_turn,
    |anchor: &mut skill_issue_application::ports::SemanticAnchor| anchor.unresolved_substantive =
        true
);

#[test]
fn repeated_topic_word_comes_before_earlier_single_word() -> Result<(), String> {
    // Arrange
    let h = PushHarness::new(1_000)?;
    let scope = scope_digest_for_bound(&h.sref);
    let request = skill_issue_application::push::PromptRequest {
        prompt: "database sql sql".into(),
        ..prompt_req(h.sref.clone(), "p1", "", 1_000)
    };
    let deps = PushDeps {
        store: &h.store,
        cache: &h.cache,
        scorer: &h.scorer,
        config: &h.cfg,
        clock: &h.clock,
    };
    h.store.session_route(&h.sref, 1, &[]);

    // Act
    let output = handle_user_prompt(&deps, &request);
    let topics = h.cache.topic_calls.borrow();

    // Assert
    assert_eq!(output, PushOutcome::Skipped(SkipReason::Empty));
    assert_eq!(
        *topics,
        [(scope.clone(), "sql".into()), (scope, "database".into())]
    );
    Ok(())
}

#[test]
fn covered_goal_reset_survives_an_empty_batch() -> Result<(), String> {
    // Arrange
    let h = PushHarness::new(1_000)?;
    let request = skill_issue_application::push::PromptRequest {
        reset_covered: true,
        ..prompt_req(h.sref.clone(), "p1", "ok", 1_000)
    };
    let deps = PushDeps {
        store: &h.store,
        cache: &h.cache,
        scorer: &h.scorer,
        config: &h.cfg,
        clock: &h.clock,
    };
    h.store.session_route(&h.sref, 1, &[]);

    // Act
    let output = handle_user_prompt(&deps, &request);
    let skipped = h.store.skipped_commits.borrow();

    // Assert
    assert_eq!(output, PushOutcome::Skipped(SkipReason::Empty));
    assert_eq!(skipped.len(), 1);
    assert!(skipped[0].invalidate_anchor);
    assert!(skipped[0].reset_pending);
    Ok(())
}

#[test]
fn explicit_reask_claims_an_acknowledgment_as_substantive_without_debounce() -> Result<(), String> {
    // Arrange
    let h = PushHarness::new(1_000)?;
    h.scorer
        .set_noul(vec![0], MockScorer::score_single(0, 8_500));

    // Act
    let output = h.send_reask("p1", "ok", 1_000);
    let claims = h.store.claim_owner_calls.borrow();

    // Assert
    assert!(matches!(output, PushOutcome::Recommended(_)));
    assert!(claims[0].substantive);
    assert_eq!(h.store.debounce_calls.borrow().len(), 0);
    Ok(())
}
