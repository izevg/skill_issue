#![forbid(unsafe_code)]
//! Production infrastructure for the skill-issue driven ports.

pub mod clock;
pub mod config;
pub mod lexical;
pub mod library_fs;
pub mod scorer_cache;
pub mod sqlite_store;
pub mod systemone;
pub mod update;

mod files;

mod digest {
    use sha2::{Digest, Sha256};

    pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
        let digest: [u8; 32] = Sha256::digest(bytes).into();
        hex(&digest)
    }

    pub(crate) fn hex(bytes: &[u8]) -> String {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        bytes
            .iter()
            .flat_map(|byte| {
                [
                    DIGITS[usize::from(byte >> 4)],
                    DIGITS[usize::from(byte & 15)],
                ]
            })
            .map(char::from)
            .collect()
    }
}
