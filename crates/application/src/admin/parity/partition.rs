use std::{cmp::Ordering, collections::BTreeMap};

use crate::ApplicationError;

const SCALE: u128 = 1_000_000_000_000_000_000;

/// Exact fixed-point representation for fixture probabilities up to 18 decimal places.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Probability(u128);

impl Probability {
    /// Constructs a validated probability from basis points (`0..=10_000`).
    pub fn from_bps(bps: u16) -> Self {
        Self(u128::from(bps.min(10_000)) * (SCALE / 10_000))
    }

    pub fn parse(text: &str) -> Result<Self, ApplicationError> {
        let (mantissa, exp) = text.split_once(['e', 'E']).unwrap_or((text, "0"));
        let (integer, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let magnitude = format!("{integer}{fraction}")
            .parse::<u128>()
            .map_err(|_| invalid())?;
        let decimals = i32::try_from(fraction.len()).map_err(|_| invalid())?;
        let exponent = exp.parse::<i32>().map_err(|_| invalid())?;
        let power = 18_i32
            .checked_sub(decimals)
            .and_then(|base| base.checked_add(exponent))
            .ok_or_else(invalid)?;
        let value = match u32::try_from(power) {
            Ok(power) => 10_u128
                .checked_pow(power)
                .and_then(|scale| magnitude.checked_mul(scale)),
            Err(_) => {
                let divisor = 10_u128
                    .checked_pow(power.unsigned_abs())
                    .ok_or_else(invalid)?;
                magnitude
                    .is_multiple_of(divisor)
                    .then_some(magnitude / divisor)
            }
        };
        value
            .filter(|value| *value <= SCALE)
            .map(Self)
            .ok_or_else(invalid)
    }

    pub fn simplex(values: impl IntoIterator<Item = Self>) -> bool {
        let sum = values
            .into_iter()
            .map(|value| value.0)
            .fold(0_u128, u128::saturating_add);
        sum.abs_diff(SCALE) <= SCALE / 1000
    }
}

fn invalid() -> ApplicationError {
    ApplicationError::InvalidArgs("Invalid parity probability or thresholds".into())
}

#[derive(Clone, Copy, Debug)]
pub struct Score {
    numerator: u128,
    denominator: u128,
    vetoed: bool,
}

impl Score {
    pub fn noul(value: Probability) -> Self {
        Self {
            numerator: value.0,
            denominator: SCALE,
            vetoed: false,
        }
    }

    pub fn choice(value: Probability, none: Probability, thresholds: Thresholds) -> Self {
        Self {
            numerator: value.0,
            denominator: (value.0 + none.0).max(1),
            vetoed: none >= thresholds.none_max,
        }
    }

    pub fn probability(self) -> f64 {
        self.numerator as f64 / self.denominator as f64
    }

    /// Quantizes the experimental partition score for the runtime activation interface.
    pub fn activation_bps(self) -> Result<u16, ApplicationError> {
        if self.vetoed {
            return Ok(0);
        }
        let scale = |value| i128::try_from(value).map_err(|_| invalid());
        Ok(skill_issue_domain::activation::quantize_rational_bps(
            scale(self.numerator)?,
            scale(self.denominator)?,
        )?)
    }

    pub fn vetoed(self) -> bool {
        self.vetoed
    }

    fn compare(self, other: Self) -> Ordering {
        (self.numerator * other.denominator).cmp(&(other.numerator * self.denominator))
    }

    fn reaches(self, cutoff: Probability) -> bool {
        self.compare(Self::noul(cutoff)) != Ordering::Less
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Thresholds {
    required: Probability,
    optional: Probability,
    none_max: Probability,
    max_required: usize,
    max_optional: usize,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            required: Probability(SCALE * 65 / 100),
            optional: Probability(SCALE * 35 / 100),
            none_max: Probability(SCALE * 70 / 100),
            max_required: 3,
            max_optional: 3,
        }
    }
}

impl Thresholds {
    pub fn new(
        required: Probability,
        optional: Probability,
        none_max: Probability,
        caps: [usize; 2],
    ) -> Result<Self, ApplicationError> {
        if optional > required || caps.contains(&0) {
            return Err(invalid());
        }
        Ok(Self {
            required,
            optional,
            none_max,
            max_required: caps[0],
            max_optional: caps[1],
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Recommend,
    Abstain,
    Error,
}

impl Decision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recommend => "RECOMMEND",
            Self::Abstain => "ABSTAIN",
            Self::Error => "ERROR",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Partition {
    pub required: Vec<String>,
    pub optional: Vec<String>,
    pub top3: Vec<String>,
    pub classes: BTreeMap<String, u8>,
    pub decision: Decision,
}

pub fn classify(scores: &BTreeMap<String, Score>, thresholds: Thresholds) -> Partition {
    let mut ranked: Vec<_> = scores.iter().collect();
    ranked.sort_by(|(ka, a), (kb, b)| b.compare(**a).then_with(|| ka.cmp(kb)));
    let mut result = Partition {
        required: Vec::new(),
        optional: Vec::new(),
        top3: Vec::new(),
        classes: BTreeMap::new(),
        decision: Decision::Error,
    };
    for (key, score) in ranked {
        let class = result.add(key, *score, thresholds);
        result.classes.insert(key.clone(), class);
    }
    result.decision = match (scores.is_empty(), result.top3.is_empty()) {
        (true, _) => Decision::Error,
        (_, true) => Decision::Abstain,
        _ => Decision::Recommend,
    };
    result
}

impl Partition {
    fn add(&mut self, skill: &str, score: Score, thresholds: Thresholds) -> u8 {
        if score.vetoed() {
            return 0;
        }
        let class = if score.reaches(thresholds.required)
            && self.required.len() < thresholds.max_required
        {
            self.required.push(skill.into());
            2
        } else if score.reaches(thresholds.optional)
            && self.optional.len() < thresholds.max_optional
        {
            self.optional.push(skill.into());
            1
        } else {
            return 0;
        };
        if self.top3.len() < 3 {
            self.top3.push(skill.into());
        }
        class
    }
}
