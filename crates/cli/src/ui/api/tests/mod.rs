use super::*;

#[test]
fn api_preserves_command_failure_classes_as_http_statuses() {
    // Arrange
    let exits = [1, 2, 3, 4, 5, 6, 7, 8, 9];

    // Act
    let statuses =
        exits.map(|exit| failure_response(Failure::new(exit, "FIXTURE", "Fixture failure")).status);

    // Assert
    assert_eq!(statuses, [500, 400, 503, 404, 403, 422, 503, 503, 409]);
}
