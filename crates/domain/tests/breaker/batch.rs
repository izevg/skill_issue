use skill_issue_domain::breaker::{BatchChunkOutcome::*, BatchReduction, reduce_batch_outcomes};

macro_rules! batch_case {
    ($name:ident, $chunks:expr, $expected:ident) => {
        #[test]
        fn $name() {
            // Arrange
            let chunks = $chunks;

            // Act
            let actual = reduce_batch_outcomes(&chunks);

            // Assert
            assert_eq!(actual, BatchReduction::$expected);
        }
    };
}

batch_case!(all_valid_chunks_complete, [Valid, Valid], Complete);
batch_case!(
    one_bad_chunk_in_three_is_partial,
    [BadChunk, Valid, Valid],
    PartialBatch
);
batch_case!(
    half_bad_chunks_are_a_bad_response,
    [BadChunk, BadChunk, BadChunk, Valid, Valid, Valid],
    BadResponse
);
batch_case!(
    all_bad_chunks_are_a_bad_response,
    [BadChunk, BadChunk],
    BadResponse
);
