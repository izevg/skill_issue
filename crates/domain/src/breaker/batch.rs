//! Multi-chunk batch aggregation and error precedence reducer (`systemone-protocol.md` §5).

/// Outcome of a single `noul` chunk or `choice` group request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchChunkOutcome {
    /// Chunk returned valid usable scores.
    Valid,
    /// Local privacy or transport-policy denial (priority 1).
    PolicyDenied,
    /// HTTP 401/403 authentication failure (priority 2).
    Auth,
    /// Network/timeout or transient HTTP 408/429/5xx failure (priority 3).
    TransportOrTransient,
    /// HTTP 400/404/405/415/422 unsupported primitive (priority 4).
    Unsupported,
    /// Parse error, invalid HTTP shape, empty usable map, or invalid choice sentinel (priority 5).
    BadChunk,
}

/// Deterministic batch-level reduction across all started chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchReduction {
    /// All started chunks succeeded.
    Complete,
    /// At least one chunk succeeded and strictly fewer than half failed.
    PartialBatch,
    /// Denied by privacy or transport policy (highest precedence).
    PolicyDenied,
    /// Auth failure (precedes transport/unsupported/bad chunks).
    Auth,
    /// Transport or transient HTTP failure.
    Transport,
    /// Unsupported primitive (retry full set with `choice` on `noul`).
    Unsupported,
    /// Half or more chunks failed with bad/empty shape.
    BadResponse,
}

fn error_rank(outcome: BatchChunkOutcome) -> Option<(u8, BatchReduction)> {
    match outcome {
        BatchChunkOutcome::PolicyDenied => Some((1, BatchReduction::PolicyDenied)),
        BatchChunkOutcome::Auth => Some((2, BatchReduction::Auth)),
        BatchChunkOutcome::TransportOrTransient => Some((3, BatchReduction::Transport)),
        BatchChunkOutcome::Unsupported => Some((4, BatchReduction::Unsupported)),
        BatchChunkOutcome::Valid | BatchChunkOutcome::BadChunk => None,
    }
}

fn update_fatal(best: &mut Option<(u8, BatchReduction)>, outcome: BatchChunkOutcome) {
    let Some((rank, red)) = error_rank(outcome) else {
        return;
    };
    if best.is_none_or(|(cur, _)| rank < cur) {
        *best = Some((rank, red));
    }
}

/// Reduces outcomes across all started chunks using strict `systemone-protocol.md` precedence.
pub fn reduce_batch_outcomes(outcomes: &[BatchChunkOutcome]) -> BatchReduction {
    if outcomes.is_empty() {
        return BatchReduction::BadResponse;
    }
    let mut best_fatal = None;
    let mut valid = 0_usize;
    let mut bad = 0_usize;
    for &outcome in outcomes {
        match outcome {
            BatchChunkOutcome::Valid => valid += 1,
            BatchChunkOutcome::BadChunk => bad += 1,
            other => update_fatal(&mut best_fatal, other),
        }
    }
    if let Some((_, fatal)) = best_fatal {
        return fatal;
    }
    if bad == 0 {
        BatchReduction::Complete
    } else if valid > 0 && bad * 2 < outcomes.len() {
        BatchReduction::PartialBatch
    } else {
        BatchReduction::BadResponse
    }
}
