//! Exact integer basis-point quantization (`THM-RANK-02`, `THM-RANK-04`).

use crate::DomainError;

/// Maximum canonical basis-point value representing `1.0000`.
pub const MAX_BPS: u16 = 10_000;

/// Quantizes a finite floating-point score in `[0.0, 1.0]` into integer basis points `[0..=10_000]`.
///
/// Rejects NaN and infinity, normalizes `-0.0` to `0`, clamps `< 0.0 -> 0` and `> 1.0 -> 10_000`,
/// and rounds half-away-from-zero (`0.35005 -> 3501`, `0.64995 -> 6500`).
pub fn quantize_score_bps(score: f64) -> Result<u16, DomainError> {
    if !score.is_finite() {
        return Err(DomainError::NonFiniteScore);
    }
    if score <= 0.0 {
        return Ok(0);
    }
    if score >= 1.0 {
        return Ok(MAX_BPS);
    }
    let formatted = format!("{score}");
    quantize_decimal_bps(&formatted)
}

/// Quantizes an exact rational `num / den` (`den > 0`) into `[0..=10_000]` half-up.
pub fn quantize_rational_bps(num: i128, den: i128) -> Result<u16, DomainError> {
    if den <= 0 {
        return Err(DomainError::InvalidDenominator);
    }
    if num <= 0 {
        return Ok(0);
    }
    if num >= den {
        return Ok(MAX_BPS);
    }
    let scaled = num
        .checked_mul(2 * i128::from(MAX_BPS))
        .and_then(|v| v.checked_add(den))
        .ok_or(DomainError::Overflow("quantize_rational_bps"))?;
    let bps = scaled / (2 * den);
    u16::try_from(bps).map_err(|_| DomainError::Overflow("quantize_rational_bps"))
}

struct DecimalParts {
    negative: bool,
    digits: Vec<u8>,
    exp10: i32,
}

fn parse_decimal_parts(lexeme: &str) -> Result<DecimalParts, DomainError> {
    let trimmed = lexeme.trim();
    if trimmed.is_empty() {
        return Err(DomainError::InvalidDecimal(lexeme.to_string()));
    }
    let (negative, rest) = if let Some(s) = trimmed.strip_prefix('-') {
        (true, s)
    } else if let Some(s) = trimmed.strip_prefix('+') {
        (false, s)
    } else {
        (false, trimmed)
    };
    let (mantissa, explicit_exp) = split_exponent(rest, lexeme)?;
    let (digits, frac_len) = parse_mantissa(mantissa, lexeme)?;
    let exp10 = explicit_exp
        .checked_sub(frac_len)
        .ok_or_else(|| DomainError::InvalidDecimal(lexeme.to_string()))?;
    Ok(DecimalParts {
        negative,
        digits,
        exp10,
    })
}

fn split_exponent<'a>(text: &'a str, full: &str) -> Result<(&'a str, i32), DomainError> {
    let Some(pos) = text.find(['e', 'E']) else {
        return Ok((text, 0));
    };
    let exp_str = &text[pos + 1..];
    let exp = exp_str
        .parse::<i32>()
        .map_err(|_| DomainError::InvalidDecimal(full.to_string()))?;
    Ok((&text[..pos], exp))
}

fn parse_mantissa(mantissa: &str, full: &str) -> Result<(Vec<u8>, i32), DomainError> {
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((i, f)) if !f.contains('.') => (i, f),
        Some(_) => return Err(DomainError::InvalidDecimal(full.to_string())),
        None => (mantissa, ""),
    };
    if int_part.is_empty() && frac_part.is_empty() {
        return Err(DomainError::InvalidDecimal(full.to_string()));
    }
    let mut digits = Vec::with_capacity(int_part.len() + frac_part.len());
    for b in int_part.bytes().chain(frac_part.bytes()) {
        if !b.is_ascii_digit() {
            return Err(DomainError::InvalidDecimal(full.to_string()));
        }
        digits.push(b - b'0');
    }
    let frac_len = i32::try_from(frac_part.len())
        .map_err(|_| DomainError::InvalidDecimal(full.to_string()))?;
    Ok((digits, frac_len))
}

/// Quantizes an exact JSON decimal lexeme without intermediate binary float rounding.
///
/// Rounds half-away-from-zero (`0.35005 -> 3501`, `0.350049999 -> 3500`).
pub fn quantize_decimal_bps(lexeme: &str) -> Result<u16, DomainError> {
    let parts = parse_decimal_parts(lexeme)?;
    let Some(first_nz) = parts.digits.iter().position(|&d| d != 0) else {
        return Ok(0);
    };
    if parts.negative {
        return Ok(0);
    }
    let sig = &parts.digits[first_nz..];
    // Position (in base-10 powers relative to 10^-4) of the leading significant digit.
    let len_i32 = i32::try_from(sig.len()).unwrap_or(i32::MAX);
    let top_pos = parts.exp10.saturating_add(len_i32).saturating_add(3);
    if top_pos < -1 {
        return Ok(0);
    }
    if top_pos >= 5 {
        return Ok(MAX_BPS);
    }
    let mut acc: u32 = 0;
    for p in (0..=top_pos).rev() {
        let idx_i32 = top_pos - p;
        let idx = usize::try_from(idx_i32)
            .map_err(|_| DomainError::InvalidDecimal(lexeme.to_string()))?;
        let digit = sig.get(idx).copied().unwrap_or(0);
        acc = acc * 10 + u32::from(digit);
    }
    let round_digit = usize::try_from(top_pos + 1)
        .map(|i| sig.get(i).copied().unwrap_or(0))
        .unwrap_or(0);
    let rounded = if round_digit >= 5 { acc + 1 } else { acc };
    let clamped = rounded.min(u32::from(MAX_BPS));
    u16::try_from(clamped).map_err(|_| DomainError::Overflow("quantize_decimal_bps"))
}
