mod gates;
mod metrics;
mod partition;

fn close(actual: Option<f64>, expected: f64) {
    assert!(
        actual.is_some_and(|value| (value - expected).abs() <= 1e-9),
        "{actual:?} != {expected}"
    );
}
