//! Typed error definitions shared across `skill-issue-domain`.

use thiserror::Error;

/// Domain-level validation and invariant errors.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DomainError {
    /// Floating-point score was NaN or infinite.
    #[error("score must be finite")]
    NonFiniteScore,
    /// Decimal score lexeme was malformed.
    #[error("invalid decimal score lexeme: {0}")]
    InvalidDecimal(String),
    /// Rational denominator must be strictly positive.
    #[error("rational denominator must be positive")]
    InvalidDenominator,
    /// Activation threshold ordering invariant violated.
    #[error("invalid threshold configuration: {0}")]
    InvalidThresholds(&'static str),
    /// Breaker parameter invariant violated.
    #[error("invalid breaker parameters: {0}")]
    InvalidBreakerParams(&'static str),
    /// Project override attempted to loosen a global governor constraint.
    #[error("project configuration cannot loosen global constraint: {0}")]
    ConfigLoosening(&'static str),
    /// Duplicate key detected while planning a patch.
    #[error("duplicate patch key: {0}")]
    DuplicatePatchKey(String),
    /// Numeric overflow occurred during checked domain arithmetic.
    #[error("numeric overflow in {0}")]
    Overflow(&'static str),
    /// Required identifier or field was empty.
    #[error("required field must not be empty: {0}")]
    EmptyField(&'static str),
}
