use std::{
    collections::HashSet,
    fmt,
    fs::File,
    io::{BufRead, BufReader, Read},
    path::Path,
};

use serde::{
    Deserializer,
    de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor},
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::output::Failure;

#[cfg(test)]
mod tests;

const MAX_FIXTURE_BYTES: u64 = 64 * 1024 * 1024;

pub(super) fn load(path: &Path, schema: &str) -> Result<Vec<Value>, Failure> {
    let file = File::open(path)?;
    if file.metadata()?.len() > MAX_FIXTURE_BYTES {
        return Err(size_limit_error());
    }
    load_bounded(BufReader::new(file), MAX_FIXTURE_BYTES, schema)
}

fn load_bounded(input: impl BufRead, limit: u64, schema: &str) -> Result<Vec<Value>, Failure> {
    let schema = serde_json::from_str(schema)
        .map_err(|_| Failure::unavailable("Embedded fixture schema is invalid"))?;
    let validator = jsonschema::draft202012::new(&schema)
        .map_err(|_| Failure::unavailable("Embedded fixture schema cannot be compiled"))?;
    let mut bounded = input.take(limit);
    let records = bounded
        .by_ref()
        .lines()
        .enumerate()
        .map(|(index, line)| fixture(index, line?, &validator))
        .collect::<Result<Vec<_>, _>>();
    if bounded.limit() == 0 && !bounded.into_inner().fill_buf()?.is_empty() {
        return Err(size_limit_error());
    }
    let records = records?;
    if records.is_empty() {
        return Err(Failure::usage("Evaluation fixture is empty"));
    }
    Ok(records)
}

fn size_limit_error() -> Failure {
    Failure::usage("Evaluation fixture exceeds its size limit")
}

fn fixture(
    index: usize,
    line: String,
    validator: &jsonschema::Validator,
) -> Result<Value, Failure> {
    let bytes = line.as_bytes();
    let row = || Failure::usage(&format!("Invalid fixture at line {}", index + 1));
    let value = strict_value(bytes).map_err(|_| row())?;
    if let Err(error) = validator.validate(&value) {
        return Err(Failure::usage(&format!(
            "Fixture schema mismatch at line {} at {}",
            index + 1,
            error.instance_path()
        )));
    }
    Ok(value)
}

pub(super) fn strict_value(bytes: &[u8]) -> Result<Value, serde_json::Error> {
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    Unique.deserialize(&mut deserializer)?;
    deserializer.end()?;
    let value = serde_json::from_slice(bytes)?;
    if finite(&value) {
        Ok(value)
    } else {
        Err(de::Error::custom("Nonfinite number in fixture"))
    }
}

fn finite(value: &Value) -> bool {
    match value {
        Value::Number(number) => number.as_f64().is_some_and(f64::is_finite),
        Value::Array(items) => items.iter().all(finite),
        Value::Object(items) => items.values().all(finite),
        _ => true,
    }
}

struct Unique;

impl<'de> DeserializeSeed<'de> for Unique {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Unique {
    type Value = ();
    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value with unique object keys")
    }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
        let mut keys = HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !keys.insert(key) {
                return Err(de::Error::custom("duplicate JSON member"));
            }
            map.next_value_seed(Self)?;
        }
        Ok(())
    }
    fn visit_seq<S: SeqAccess<'de>>(self, mut list: S) -> Result<(), S::Error> {
        while list.next_element_seed(Self)?.is_some() {}
        Ok(())
    }
    fn visit_i64<E: de::Error>(self, _: i64) -> Result<(), E> {
        Ok(())
    }
    fn visit_u64<E: de::Error>(self, _: u64) -> Result<(), E> {
        Ok(())
    }
    fn visit_f64<E: de::Error>(self, _: f64) -> Result<(), E> {
        Ok(())
    }
    fn visit_str<E: de::Error>(self, _: &str) -> Result<(), E> {
        Ok(())
    }
    fn visit_bool<E: de::Error>(self, _: bool) -> Result<(), E> {
        Ok(())
    }
    fn visit_unit<E: de::Error>(self) -> Result<(), E> {
        Ok(())
    }
}

pub(super) fn hash(bytes: impl AsRef<[u8]>) -> String {
    let encoded: String = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("sha256:{encoded}")
}

pub(super) fn verify(bytes: impl AsRef<[u8]>, digest: &Value) -> Result<(), Failure> {
    if digest != &hash(bytes) {
        return Err(Failure::new(
            6,
            "FINGERPRINT_MISMATCH",
            "Evaluation fixture digest mismatch",
        ));
    }
    Ok(())
}

pub(super) fn field<'a>(value: &'a Value, name: &str) -> Result<&'a str, Failure> {
    value[name]
        .as_str()
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| Failure::usage("Fixture text field missing"))
}

pub(super) fn array<'a>(value: &'a Value, name: &str) -> Result<&'a [Value], Failure> {
    value[name]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| Failure::usage("Fixture array missing"))
}

pub(super) fn text<'a>(value: &'a Value, name: &str) -> Result<&'a str, Failure> {
    value[name]
        .as_str()
        .ok_or_else(|| Failure::usage("Fixture text field missing"))
}
