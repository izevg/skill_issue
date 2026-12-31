//! Activation policy, score quantization, hysteresis, ranking, and budget packing.

pub mod policy;
pub mod quantize;
pub mod ranking;

pub use policy::{
    ActivationResult, ActivationStatus, Candidate, PackReason, PackResult, PolicyParams,
    SESSION_START_SKILL_POLICY, SESSION_TOKEN_FOOTER_EXTRA_BYTES, ScoreProvenance, Tier,
    classify_with_hysteresis, ema_update_bps, evaluate_push, evaluate_push_with_footer_bytes,
    frame_tokens_ceil, frame_tokens_ceil_with_extra, render_compact_frame,
    render_frame_with_session_token, render_full_frame, session_start_policy_with_token,
};
pub use quantize::{MAX_BPS, quantize_json_decimal_bps, quantize_rational_bps, quantize_score_bps};
pub use ranking::{
    ScopedCandidateKey, compare_candidates, partition_and_pack,
    partition_and_pack_with_footer_bytes, resolve_shadowing_winners, sort_candidates,
};
