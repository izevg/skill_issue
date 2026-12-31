use super::*;

fn request_code(raw: &str) -> Result<String, Value> {
    Request::read(raw.as_bytes())
        .map(|request| request.path)
        .map_err(|error| error.envelope["error"]["code"].clone())
}

#[test]
fn header_names_must_be_nonempty_http_tokens() {
    // Arrange
    let empty = "GET / HTTP/1.1\r\n: value\r\n\r\n";
    let invalid = "GET / HTTP/1.1\r\nBad Header: value\r\n\r\n";
    let valid = "GET / HTTP/1.1\r\nX-Header: value\r\n\r\n";

    // Act
    let paths = [empty, invalid, valid].map(request_code);

    // Assert
    assert_eq!(
        paths,
        [
            Err(json!("INVALID_ARGS")),
            Err(json!("INVALID_ARGS")),
            Ok("/".into())
        ]
    );
}

#[test]
fn header_limit_allows_a_complete_sixteen_kibibyte_head() -> Result<(), Failure> {
    // Arrange
    let padding = "x".repeat(16_384 - "GET / HTTP/1.1\r\nX: \r\n\r\n".len());
    let raw = format!("GET / HTTP/1.1\r\nX: {padding}\r\n\r\n");

    // Act
    let request = Request::read(raw.as_bytes())?;

    // Assert
    assert_eq!(request.header("x"), Some(padding.as_str()));
    Ok(())
}

fn body_code(method: &str, len: usize) -> Result<usize, Value> {
    let body = "x".repeat(len);
    let raw = format!("{method} / HTTP/1.1\r\nContent-Length: {len}\r\n\r\n{body}");
    Request::read(raw.as_bytes())
        .map(|request| request.body.len())
        .map_err(|error| error.envelope["error"]["code"].clone())
}

#[test]
fn body_limit_accepts_exactly_sixty_four_kibibytes() {
    // Arrange
    let cases = [("POST", 65_536), ("POST", 65_537), ("GET", 1)];

    // Act
    let sizes = cases.map(|(method, len)| body_code(method, len));

    // Assert
    assert_eq!(
        sizes,
        [
            Ok(65_536),
            Err(json!("INVALID_ARGS")),
            Err(json!("INVALID_ARGS"))
        ]
    );
}

#[test]
fn request_target_requires_a_local_path_without_fragment_or_backslash() {
    // Arrange
    let targets = ["x", "/x#fragment", "/x\\y", "//elsewhere", "/local"];

    // Act
    let paths = targets.map(|target| request_code(&format!("GET {target} HTTP/1.1\r\n\r\n")));

    // Assert
    let invalid = Err(json!("INVALID_ARGS"));
    assert_eq!(
        paths,
        [
            invalid.clone(),
            invalid.clone(),
            invalid.clone(),
            invalid,
            Ok("/local".into())
        ]
    );
}

#[test]
fn encoded_path_separators_and_dot_segments_are_rejected_after_decoding() {
    // Arrange
    let targets = ["/%2e%2e", "/part%2Fother", "/%6A"];

    // Act
    let paths = targets.map(|target| request_code(&format!("GET {target} HTTP/1.1\r\n\r\n")));

    // Assert
    assert_eq!(
        paths,
        [
            Err(json!("INVALID_ARGS")),
            Err(json!("INVALID_ARGS")),
            Ok("/j".into())
        ]
    );
}
