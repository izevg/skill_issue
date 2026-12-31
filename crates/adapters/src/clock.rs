//! The operating system's wall clock.

use std::time::{SystemTime, UNIX_EPOCH};

use skill_issue_application::ports::ClockPort;

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl ClockPort for SystemClock {
    fn now_ms(&self) -> u64 {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(elapsed) => u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
            Err(_) => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wall_clock_uses_unix_epoch_milliseconds() -> Result<(), std::time::SystemTimeError> {
        // Arrange
        let lower = SystemTime::now().duration_since(UNIX_EPOCH)?;
        // Act
        let actual = SystemClock.now_ms();
        let upper = SystemTime::now().duration_since(UNIX_EPOCH)?;
        // Assert
        assert!((lower.as_millis()..=upper.as_millis()).contains(&u128::from(actual)));
        Ok(())
    }
}
