use std::env::VarError;

use skill_issue_application::{ApplicationError, ports::SystemOneEndpointConfig};

const URL: &str = "SYSTEMONE_MODEL_URL";
const PIN: &str = "SYSTEMONE_MODEL_PIN";
const API_KEY: &str = "SYSTEMONE_API_KEY";

pub(super) fn load(
    read_env: impl Fn(&str) -> Result<String, VarError>,
) -> Result<SystemOneEndpointConfig, ApplicationError> {
    let url = read_env(URL).map_err(|_| {
        ApplicationError::ScorerConfigInvalid(format!("{URL} must be set to a valid UTF-8 value"))
    })?;
    let pin = read_env(PIN).unwrap_or_default();
    let key = match read_env(API_KEY) {
        Ok(key) => Some(key),
        Err(VarError::NotPresent) => None,
        Err(VarError::NotUnicode(_)) => {
            return Err(ApplicationError::ScorerConfigInvalid(format!(
                "{API_KEY} must be UTF-8"
            )));
        }
    };
    SystemOneEndpointConfig::validate_new(&url, &pin, key.as_deref())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn configured<const N: usize>(
        pairs: [(&str, &str); N],
    ) -> Result<SystemOneEndpointConfig, ApplicationError> {
        let environment = BTreeMap::from(pairs);
        load(|name| {
            environment
                .get(name)
                .map(|value| (*value).to_owned())
                .ok_or(VarError::NotPresent)
        })
    }

    #[test]
    fn endpoint_url_is_required() {
        // Arrange
        let environment = [(PIN, "judge@1.2.3")];
        // Act
        let result = configured(environment);
        // Assert
        assert!(matches!(
            result,
            Err(ApplicationError::ScorerConfigInvalid(_))
        ));
    }

    #[test]
    fn model_pin_is_required() {
        // Arrange
        let environment = [(URL, "https://scorer.example.org")];
        // Act
        let result = configured(environment);
        // Assert
        assert!(matches!(
            result,
            Err(ApplicationError::ScorerModelPinMissing(_))
        ));
    }
}
