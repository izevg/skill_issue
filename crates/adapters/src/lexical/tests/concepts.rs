use super::*;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn matcher(rules: &str) -> TestResult<ConceptMatcher> {
    let lexicon: LexiconFile = serde_json::from_str(rules)?;
    Ok(compile_rules(lexicon.concepts)?)
}

#[test]
fn sentence_terminator_belongs_to_the_sentence_it_closes() -> TestResult {
    // Arrange
    let lexicon = matcher(
        r#"{"concepts":[{"id":"warning","weight_bps":100,
        "conditional":["alert"],"context_cues":["!"]}]}"#,
    )?;
    // Act
    let hits = lexicon.match_text("alert ! next");
    // Assert
    assert_eq!(
        hits,
        [ConceptHit {
            concept_id: "warning".into(),
            matched_term: "alert".into(),
            evidence_kind: ConceptEvidenceKind::Concept,
            weight_bps: 100,
        }]
    );
    Ok(())
}

#[test]
fn stem_provenance_deduplicates_synonyms_without_losing_other_concepts() -> TestResult {
    // Arrange
    let lexicon = matcher(
        r#"{"concepts":[
        {"id":"audit","weight_bps":100,"direct":["running","runs"]},
        {"id":"monitor","weight_bps":100,"direct":["run"]}]}"#,
    )?;
    // Act
    let ids = lexicon.concept_ids_for_stem("xstmenrun");
    // Assert
    assert_eq!(ids, ["audit", "monitor"]);
    Ok(())
}

#[test]
fn negative_cues_merge_overlaps_and_preserve_unrelated_raw_text() -> TestResult {
    // Arrange
    let lexicon = matcher(
        r#"{"concepts":[{"id":"one","weight_bps":100,
        "negative_cues":["skip builds","builds now","later"]}]}"#,
    )?;
    // Act
    let masked = lexicon.strip_negative_spans("KEEP skip builds now and later END");
    // Assert
    assert_eq!(masked, "KEEP   and   END");
    Ok(())
}

#[test]
fn phrase_expansion_keeps_only_multiword_terms_for_matched_concepts() -> TestResult {
    // Arrange
    let lexicon = matcher(
        r#"{"concepts":[
        {"id":"audit","weight_bps":100,"direct":["audit","review logs"]},
        {"id":"monitor","weight_bps":100,"direct":["watch costs"]}]}"#,
    )?;
    let hits = lexicon.match_text("audit");
    // Act
    let phrases = lexicon
        .phrases_for(&hits)
        .map(|(phrase, _)| phrase)
        .collect::<Vec<_>>();
    // Assert
    assert_eq!(phrases, ["review logs"]);
    Ok(())
}
