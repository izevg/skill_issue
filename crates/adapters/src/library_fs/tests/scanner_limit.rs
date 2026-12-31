use super::*;

fn scanner_with_ancestors(anchor: &Node, count: u64) -> Scanner<'_> {
    Scanner {
        anchor,
        ancestors: (0..count)
            .map(|ino| ObjId {
                dev: anchor.id.dev.wrapping_add(1),
                ino,
            })
            .collect(),
    }
}

#[test]
fn recursive_scan_accepts_its_last_slot_and_rejects_further_descent()
-> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let dir = tempfile::tempdir()?;
    let node = Node::anchor(dir.path())?;
    let mut exact = scanner_with_ancestors(&node, 32);
    let mut above = scanner_with_ancestors(&node, 33);
    // Act
    let accepted = exact.enter(&node);
    let rejected = above.enter(&node);
    // Assert
    assert!(accepted.is_ok());
    assert!(matches!(
        rejected,
        Err(ApplicationError::ContainmentDenied {
            code: "DEPTH_EXCEEDED",
            ..
        })
    ));
    Ok(())
}
