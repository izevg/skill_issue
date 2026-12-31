use super::*;

fn event(event_seq: u64, session_pk: Option<&str>) -> StateEvent {
    StateEvent {
        event_seq,
        session_pk: session_pk.map(str::to_owned),
        event_type: "change".into(),
        payload: json!({}),
        created_at_ms: 0,
    }
}

#[test]
fn feed_filter_keeps_global_events_and_events_for_the_selected_session() -> io::Result<()> {
    // Arrange
    let events = vec![
        event(1, None),
        event(2, Some("selected")),
        event(3, Some("other")),
    ];
    let mut output = Vec::new();

    // Act
    send_batch(&mut output, events, Some("selected"))?;
    let frames = String::from_utf8(output).map_err(io::Error::other)?;
    let ids: Vec<_> = frames
        .lines()
        .filter_map(|line| line.strip_prefix("id: "))
        .collect();

    // Assert
    assert_eq!(ids, ["1", "2"]);
    Ok(())
}
