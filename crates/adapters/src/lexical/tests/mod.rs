use super::*;

#[test]
fn stemming_skips_stopwords_protected_literals_and_non_en_ru_words() {
    // Arrange
    let input = "the (running), über ελληνικά --check folder/name x.rs trailing` `leading";
    // Act
    let stems = stem_natural_tokens(input, 16);
    // Assert
    assert_eq!(stems, ["xstmenrun"]);
}

#[test]
fn body_only_concepts_are_indexed_without_promoting_body_duplicates() -> Result<(), ApplicationError>
{
    // Arrange
    let analyzer = Phase2LexicalAnalyzer::try_new()?;
    let fields = DocumentTextFields {
        name: "postgresql",
        description: "",
        keywords: "",
        headings: "",
        body: "postgresql kubernetes",
    };
    let primary = analyzer
        .analyze_query("postgresql", RetrievalArmConfig::all())
        .concept_hits;
    let body = analyzer
        .analyze_query("kubernetes", RetrievalArmConfig::all())
        .concept_hits;
    let expected = primary
        .iter()
        .map(ConceptHit::fts_primary_token)
        .chain(body.iter().map(ConceptHit::fts_body_token))
        .collect::<BTreeSet<_>>();
    // Act
    let actual = analyzer.analyze_document(&fields);
    let concepts = actual
        .concept_hits
        .iter()
        .map(|hit| (hit.concept_id.as_str(), hit.matched_term.as_str()))
        .collect::<Vec<_>>();
    let indexed = actual
        .encoded_analysis_text
        .split_whitespace()
        .filter(|token| {
            expected.contains(*token)
                || primary.iter().any(|hit| hit.fts_body_token() == *token)
                || body.iter().any(|hit| hit.fts_primary_token() == *token)
        })
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    // Assert
    assert_eq!(expected.len(), 2);
    assert_eq!(indexed, expected);
    assert_eq!(
        concepts,
        [("database", "postgresql"), ("kubernetes", "kubernetes")]
    );
    Ok(())
}

#[test]
fn debug_output_identifies_the_analyzer_and_its_active_profile() -> Result<(), ApplicationError> {
    // Arrange
    let analyzer = Phase2LexicalAnalyzer::try_new()?;
    let profile = AnalyzerProfile::pinned(RetrievalArmConfig::default());
    // Act
    let description = format!("{analyzer:?}");
    // Assert
    assert_eq!(
        description,
        format!("Phase2LexicalAnalyzer {{ profile: {profile:?} }}")
    );
    Ok(())
}
