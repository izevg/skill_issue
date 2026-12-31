use super::{AuditSkillInput, CollisionRelation, detect_scope_collisions, skill_input};
use skill_issue_domain::governance::{DomainInferenceInput, infer_advisory_domain};

fn overlap_pair(shared: usize, union: usize, domains: [Option<&str>; 2]) -> [AuditSkillInput; 2] {
    let terms = (0..union).map(|i| format!("term{i}")).collect::<Vec<_>>();
    let a = skill_input("left", &terms[..shared].join(" "), &[], domains[0], &[]);
    let b = skill_input("right", &terms.join(" "), &[], domains[1], &[]);
    [
        AuditSkillInput {
            name: "skill".into(),
            ..a
        },
        AuditSkillInput {
            name: "skill".into(),
            ..b
        },
    ]
}

fn pair_summary(pair: [AuditSkillInput; 2]) -> Vec<(CollisionRelation, u16)> {
    detect_scope_collisions(&pair)
        .into_iter()
        .map(|c| (c.relation, c.overlap_bps))
        .collect()
}

#[test]
fn overlap_rounds_to_nearest_basis_point() {
    // Arrange
    let mut pair = overlap_pair(4, 6, [None; 2]);
    let keywords = vec!["term0".into(), "term1".into()];
    pair[0].keywords = keywords.clone();
    pair[1].keywords = keywords;

    // Act
    let collisions = pair_summary(pair);

    // Assert
    assert_eq!(collisions, vec![(CollisionRelation::Alternative, 6667)]);
}

#[test]
fn lexical_collision_requires_both_shared_term_count_and_overlap() {
    // Arrange
    let fixtures = [(2, 3), (3, 13), (3, 12)];

    // Act
    let collisions =
        fixtures.map(|(shared, union)| pair_summary(overlap_pair(shared, union, [None; 2])));

    // Assert
    assert_eq!(
        collisions,
        [vec![], vec![], vec![(CollisionRelation::Complement, 2500)]]
    );
}

#[test]
fn known_matching_domains_lower_the_alternative_overlap_threshold() {
    // Arrange
    use CollisionRelation::{Alternative, Complement};
    let cases = [
        (3, 10, [Some("backend"); 2]),
        (3, 10, [None; 2]),
        (3, 12, [Some("backend"); 2]),
        (9, 20, [None; 2]),
        (8, 20, [None; 2]),
    ];

    // Act
    let collisions =
        cases.map(|(shared, union, domains)| pair_summary(overlap_pair(shared, union, domains)));

    // Assert
    assert_eq!(
        collisions,
        [
            vec![(Alternative, 3000)],
            vec![(Complement, 3000)],
            vec![(Complement, 2500)],
            vec![(Alternative, 4500)],
            vec![(Complement, 4000)],
        ]
    );
}

#[test]
fn distinct_domains_require_at_least_sixty_five_percent_overlap_to_be_alternatives() {
    // Arrange
    let domains = [Some("backend"), Some("devops")];

    // Act
    let collisions = [12, 13, 14].map(|shared| pair_summary(overlap_pair(shared, 20, domains)));

    // Assert
    assert_eq!(
        collisions,
        [
            vec![(CollisionRelation::Complement, 6000)],
            vec![(CollisionRelation::Alternative, 6500)],
            vec![(CollisionRelation::Alternative, 7000)],
        ]
    );
}

#[test]
fn one_sided_conflict_reports_the_pair_without_lexical_overlap() {
    // Arrange
    let compare = |side: usize| {
        let mut pair = overlap_pair(0, 10, [None; 2]);
        pair[side].conflicts_with = vec![pair[1 - side].skill_id.clone()];
        pair_summary(pair)
    };

    // Act
    let collisions = [0, 1].map(compare);

    // Assert
    assert_eq!(
        collisions,
        [
            vec![(CollisionRelation::Alternative, 0)],
            vec![(CollisionRelation::Alternative, 0)],
        ]
    );
}

#[test]
fn unrelated_conflict_declarations_do_not_flag_an_unrelated_pair() {
    // Arrange
    let [mut a, mut b] = overlap_pair(0, 10, [None; 2]);
    a.conflicts_with.push("other".into());
    b.conflicts_with.push("third".into());

    // Act
    let collisions = pair_summary([a, b]);

    // Assert
    assert_eq!(collisions, vec![]);
}

#[test]
fn direct_prerequisite_in_either_direction_marks_overlapping_skills_complementary() {
    // Arrange
    let compare = |side: usize, target: &str| {
        let mut pair = overlap_pair(4, 4, [None; 2]);
        pair[side].requires = vec![target.into()];
        pair_summary(pair)
    };

    // Act
    let collisions = [(0, "right"), (1, "left"), (0, "other"), (1, "other")]
        .map(|(side, target)| compare(side, target));

    // Assert
    assert_eq!(
        collisions,
        [
            vec![(CollisionRelation::Complement, 10_000)],
            vec![(CollisionRelation::Complement, 10_000)],
            vec![(CollisionRelation::Alternative, 10_000)],
            vec![(CollisionRelation::Alternative, 10_000)],
        ]
    );
}

#[test]
fn every_unordered_pair_is_reported_once_without_self_collisions() {
    // Arrange
    let names = ["gamma", "alpha", "beta"];
    let skills =
        names.map(|id| skill_input(id, "schema foreign keys", &["schema", "keys"], None, &[]));

    // Act
    let pairs = detect_scope_collisions(&skills)
        .into_iter()
        .map(|c| (c.skill_a, c.skill_b))
        .collect::<Vec<_>>();

    // Assert
    assert_eq!(
        pairs,
        vec![
            ("alpha".into(), "beta".into()),
            ("alpha".into(), "gamma".into()),
            ("beta".into(), "gamma".into()),
        ]
    );
}

#[test]
fn relation_labels_match_the_wire_contract() {
    // Arrange
    let relations = [
        CollisionRelation::Alternative,
        CollisionRelation::Complement,
    ];

    // Act
    let labels = relations.map(|relation| relation.as_str());

    // Assert
    assert_eq!(labels, ["alternative", "complement"]);
}

#[test]
fn the_skill_directory_itself_does_not_supply_a_parent_domain() {
    // Arrange
    let input = DomainInferenceInput {
        rel_path: "skills/backend/SKILL.md",
        skill_id: "custom-module",
        description: "",
        keywords: &[],
        tags: &[],
    };

    // Act
    let domain = infer_advisory_domain(&input);

    // Assert
    assert_eq!(domain, None);
}

#[test]
fn cue_inference_prefers_stronger_evidence_then_earlier_domain_on_ties() {
    // Arrange
    let infer = |description| {
        infer_advisory_domain(&DomainInferenceInput {
            rel_path: "skills/custom-module/SKILL.md",
            skill_id: "custom-module",
            description,
            keywords: &[],
            tags: &[],
        })
    };

    // Act
    let domains = ["css html sqlite grpc", "css html sqlite grpc database"].map(infer);

    // Assert
    assert_eq!(domains, [Some("frontend".into()), Some("backend".into())]);
}
