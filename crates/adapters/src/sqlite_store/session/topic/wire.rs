use std::num::NonZeroU32;

use serde::{Deserialize, Serialize};
use skill_issue_application::ports::{SemanticAnchor, SemanticControls};
use skill_issue_domain::{
    activation::PolicyParams,
    governor::{InvocationConfig, InvocationProfile, PostLimit},
};

#[derive(Serialize, Deserialize)]
#[serde(remote = "PolicyParams")]
struct Policy {
    req_exit_bps: u16,
    req_enter_bps: u16,
    opt_exit_bps: u16,
    opt_enter_bps: u16,
    max_required: usize,
    max_optional: usize,
    max_recommendation_tokens: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "InvocationProfile", rename_all = "kebab-case")]
enum Profile {
    PullOnly,
    Adaptive,
    EveryTurn,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "PostLimit", rename_all = "snake_case")]
enum Cap {
    AtMost(NonZeroU32),
    Unlimited,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "InvocationConfig")]
struct Invocation {
    #[serde(with = "Profile")]
    profile: InvocationProfile,
    #[serde(with = "Cap")]
    max_posts_per_turn: PostLimit,
    #[serde(with = "Cap")]
    max_posts_per_minute: PostLimit,
    #[serde(with = "Cap")]
    max_posts_per_session: PostLimit,
    debounce_ms: u64,
    cache_ttl_ms: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "SemanticControls")]
struct Controls {
    #[serde(with = "Policy")]
    activation: PolicyParams,
    #[serde(with = "Invocation")]
    invocation: InvocationConfig,
    ema_alpha_bps: u16,
    shortlist_max: usize,
    state_max_chars: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "SemanticAnchor")]
struct AnchorData {
    generation: u64,
    catalog_revision: u64,
    policy_revision: u32,
    endpoint_key: String,
    #[serde(with = "Controls")]
    controls: SemanticControls,
    topic_hashes: Vec<String>,
    unresolved_substantive: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Anchor(#[serde(with = "AnchorData")] pub SemanticAnchor);
