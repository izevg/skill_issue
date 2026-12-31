use super::*;
use serde_json::json;

#[test]
fn idempotency_key_requires_uuid_length_and_shape() {
    // Arrange
    let keys = [
        "693465ab-7043-40af-9c5b-000000000001",
        "693465ab-7043-40af-9c5b-00000000000",
        "693465ab-7043-40af-9c5b-00000000000g",
    ];

    // Act
    let valid = keys.map(valid_key);

    // Assert
    assert_eq!(valid, [true, false, false]);
}

#[test]
fn controls_require_a_nonblank_target_and_sqlite_compatible_generation() {
    // Arrange
    let max = i64::MAX as u64;
    let candidates = [
        ("session", 0),
        ("session", max),
        ("session", max + 1),
        (" ", 1),
    ];

    // Act
    let accepted = candidates.map(|(target, generation)| {
        validate_target(&[target], generation)
            .map_err(|error| error.envelope["error"]["code"].clone())
    });

    // Assert
    assert_eq!(
        accepted,
        [
            Err(json!("INVALID_ARGS")),
            Ok(()),
            Err(json!("INVALID_ARGS")),
            Err(json!("INVALID_ARGS"))
        ]
    );
}

#[test]
fn operations_can_take_an_available_lease_after_startup() -> Result<(), Failure> {
    // Arrange
    let temp = tempfile::tempdir()?;
    let runtime = Runtime::open(crate::runtime::test_local(temp.path()))?;
    let operations = Operations {
        principal: "waiting-dashboard".into(),
        lease: Some(lock_file(&temp.path().join("operations.lock"))?),
        owns_lease: false,
    };

    // Act
    let ready = lease_ready(&runtime, &operations)?;

    // Assert
    assert!(ready);
    Ok(())
}
