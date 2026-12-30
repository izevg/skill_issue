//! Activation policy, score quantization, hysteresis, ranking, and budget packing.

pub mod policy;
pub mod quantize;
pub mod ranking;

pub use policy::{
    ActivationResult, ActivationStatus, Candidate, PackReason, PackResult, PolicyParams,
    SESSION_START_SKILL_POLICY, ScoreProvenance, Tier, classify_with_hysteresis, ema_update_bps,
    evaluate_push, frame_tokens_ceil, render_compact_frame, render_full_frame,
};
pub use quantize::{MAX_BPS, quantize_json_decimal_bps, quantize_rational_bps, quantize_score_bps};
pub use ranking::{
    ScopedCandidateKey, compare_candidates, partition_and_pack, resolve_shadowing_winners,
    sort_candidates,
};
