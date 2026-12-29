use skill_issue_application::ApplicationError;
use skill_issue_application::admin::check_eval_budget_preflight;
use skill_issue_domain::governor::PostLimit;

use crate::fixtures::nonzero;

#[test]
fn online_eval_preflight_fails_fast_when_cap_insufficient() {
    let res = check_eval_budget_preflight(PostLimit::AtMost(nonzero(3)), 2, 10);

    assert!(matches!(
        res,
        Err(ApplicationError::ScorerUnavailable { reason, .. }) if reason == "invocation_budget"
    ));
}

#[test]
fn online_eval_preflight_passes_when_cap_covers_worst_case() {
    let res = check_eval_budget_preflight(PostLimit::AtMost(nonzero(12)), 2, 64);

    assert_eq!(res, Ok(12));
}
