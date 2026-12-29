//! Exact IEEE-754 binary64, overflow-free rational, and strict RFC 8259 decimal quantization.

use crate::DomainError;

/// Maximum canonical basis-point value representing `1.0000`.
pub const MAX_BPS: u16 = 10_000;

/// Quantizes a finite IEEE-754 `f64` using its exact binary significand and exponent (`THM-RANK-04`).
///
/// Rejects NaN and infinity, normalizes `-0.0` to `0`, clamps `< 0.0 -> 0` and `> 1.0 -> 10_000`.
/// For example, `0.64995_f64` yields `6500` and `0.35005_f64` yields `3500`.
/// The exact decimal lexeme `"0.35005"` yields `3501`.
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
    let bits = score.to_bits();
    let exp_bits = i32::try_from((bits >> 52) & 0x7ff).unwrap_or(0);
    if exp_bits == 0 {
        // Subnormal values are < 2^-1022, far below 0.00005.
        return Ok(0);
    }
    let frac = bits & 0x000f_ffff_ffff_ffff;
    let mant = u128::from((1_u64 << 52) | frac);
    let shift = u32::try_from(1023 + 52 - exp_bits).unwrap_or(69);
    if shift >= 69 {
        return Ok(0);
    }
    let num = mant
        .saturating_mul(2 * u128::from(MAX_BPS))
        .saturating_add(1_u128 << shift);
    let den = 1_u128 << (shift + 1);
    let bps = (num / den).min(u128::from(MAX_BPS));
    u16::try_from(bps).map_err(|_| DomainError::Overflow("quantize_score_bps"))
}

fn add_scaled_mod(quot: &mut u128, rem: &mut u128, term: u128, den: u128) {
    if *rem >= den - term {
        *rem -= den - term;
        *quot += 1;
    } else {
        *rem += term;
    }
}

fn mul_bps_round_half_up(n: u128, d: u128) -> u128 {
    let mut quot = 0_u128;
    let mut rem = 0_u128;
    for bit in (0..14_u32).rev() {
        quot *= 2;
        let cur = rem;
        add_scaled_mod(&mut quot, &mut rem, cur, d);
        if ((u128::from(MAX_BPS) >> bit) & 1) == 1 {
            add_scaled_mod(&mut quot, &mut rem, n, d);
        }
    }
    if rem >= d - rem {
        quot += 1;
    }
    quot
}

/// Overflow-free half-up quantization of `num / den` (`den > 0`) for all `i128` inputs.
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
    let n = u128::try_from(num).map_err(|_| DomainError::Overflow("quantize_rational_bps"))?;
    let d = u128::try_from(den).map_err(|_| DomainError::Overflow("quantize_rational_bps"))?;
    let clamped = mul_bps_round_half_up(n, d).min(u128::from(MAX_BPS));
    u16::try_from(clamped).map_err(|_| DomainError::Overflow("quantize_rational_bps"))
}

struct DecimalParts {
    negative: bool,
    digits: Vec<u8>,
    exp10: i128,
}

fn validate_int_part(int_part: &str) -> bool {
    if int_part.is_empty() || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    !(int_part.len() > 1 && int_part.starts_with('0'))
}

fn parse_rfc8259_exponent<'a>(text: &'a str, full: &str) -> Result<(&'a str, i128), DomainError> {
    let Some(pos) = text.find(['e', 'E']) else {
        return Ok((text, 0));
    };
    let exp_raw = &text[pos + 1..];
    let digits = exp_raw
        .strip_prefix('+')
        .or_else(|| exp_raw.strip_prefix('-'))
        .unwrap_or(exp_raw);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(DomainError::InvalidDecimal(full.to_string()));
    }
    // A magnitude beyond i128 cannot be offset by the length of an addressable mantissa.
    let exp = exp_raw.parse::<i128>().unwrap_or_else(|_| {
        if exp_raw.starts_with('-') {
            i128::MIN
        } else {
            i128::MAX
        }
    });
    Ok((&text[..pos], exp))
}

fn parse_rfc8259_mantissa(mantissa: &str, full: &str) -> Result<(Vec<u8>, i128), DomainError> {
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((i, f)) if !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()) => (i, f),
        Some(_) => return Err(DomainError::InvalidDecimal(full.to_string())),
        None => (mantissa, ""),
    };
    if !validate_int_part(int_part) {
        return Err(DomainError::InvalidDecimal(full.to_string()));
    }
    let digits: Vec<u8> = int_part
        .bytes()
        .chain(frac_part.bytes())
        .map(|b| b - b'0')
        .collect();
    let frac_len = i128::try_from(frac_part.len())
        .map_err(|_| DomainError::InvalidDecimal(full.to_string()))?;
    Ok((digits, frac_len))
}

fn parse_json_decimal(lexeme: &str) -> Result<DecimalParts, DomainError> {
    if lexeme.is_empty() || lexeme.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(DomainError::InvalidDecimal(lexeme.to_string()));
    }
    let (negative, rest) = match lexeme.strip_prefix('-') {
        Some(s) => (true, s),
        None => (false, lexeme),
    };
    let (mantissa, explicit_exp) = parse_rfc8259_exponent(rest, lexeme)?;
    let (digits, frac_len) = parse_rfc8259_mantissa(mantissa, lexeme)?;
    let exp10 = explicit_exp.saturating_sub(frac_len);
    Ok(DecimalParts {
        negative,
        digits,
        exp10,
    })
}

/// Quantizes a strict RFC 8259 JSON number lexeme with exact half-away-from-zero rounding.
///
/// Rejects leading `+`, leading zeros (`01`), `.5`, `1.`, `1e`, and whitespace.
/// Rounds `"0.64995" -> 6500` and `"0.35005" -> 3501`.
pub fn quantize_json_decimal_bps(lexeme: &str) -> Result<u16, DomainError> {
    let parts = parse_json_decimal(lexeme)?;
    let Some(first_nz) = parts.digits.iter().position(|&d| d != 0) else {
        return Ok(0);
    };
    if parts.negative {
        return Ok(0);
    }
    let sig = &parts.digits[first_nz..];
    let sig_len = i128::try_from(sig.len()).unwrap_or(i128::MAX);
    let top_pos = parts.exp10.saturating_add(sig_len).saturating_add(3);
    if top_pos < -1 {
        return Ok(0);
    }
    if top_pos >= 5 {
        return Ok(MAX_BPS);
    }
    let mut acc: u32 = 0;
    for p in (0..=top_pos).rev() {
        let idx = usize::try_from(top_pos - p)
            .map_err(|_| DomainError::InvalidDecimal(lexeme.to_string()))?;
        acc = acc * 10 + u32::from(sig.get(idx).copied().unwrap_or(0));
    }
    let round_digit = usize::try_from(top_pos + 1)
        .map(|i| sig.get(i).copied().unwrap_or(0))
        .unwrap_or(0);
    let rounded = if round_digit >= 5 { acc + 1 } else { acc };
    let clamped = rounded.min(u32::from(MAX_BPS));
    u16::try_from(clamped).map_err(|_| DomainError::Overflow("quantize_json_decimal_bps"))
}
