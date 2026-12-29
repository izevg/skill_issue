use super::*;

macro_rules! invalid_endpoint {
    ($name:ident, $url:expr) => {
        #[test]
        fn $name() {
            let result = SystemOneEndpointConfig::validate_new($url, "model-v1", None);

            assert!(matches!(
                result,
                Err(ApplicationError::ScorerConfigInvalid(_))
            ));
        }
    };
}

invalid_endpoint!(
    rejects_dns_label_starting_with_hyphen,
    "https://-bad.example"
);
invalid_endpoint!(rejects_underscore_in_dns_label, "https://bad_host.example");
invalid_endpoint!(rejects_out_of_range_ipv4_octet, "https://999.1.1.1");
invalid_endpoint!(rejects_ambiguous_hex_ipv4, "https://127.0.0.0x1");
invalid_endpoint!(rejects_garbage_after_ipv6, "https://[::1]junk");
invalid_endpoint!(
    rejects_host_over_dns_length_limit,
    &format!("https://{}", vec!["a".repeat(51); 5].join("."))
);

macro_rules! valid_endpoint {
    ($name:ident, $authority:literal) => {
        #[test]
        fn $name() -> Result<(), String> {
            let result = SystemOneEndpointConfig::validate_new(
                concat!("https://", $authority),
                "model-v1",
                None,
            )
            .map_err(|error| error.to_string())?;

            assert_eq!(result.request_url(), concat!("https://", $authority));
            Ok(())
        }
    };
}

valid_endpoint!(accepts_ipv4_on_nondefault_port, "127.0.0.1:8080");
valid_endpoint!(accepts_dns_label_ending_with_empty_hex_prefix, "example.0x");
valid_endpoint!(accepts_nonhex_dns_label_after_hex_prefix, "example.0xnext");

#[test]
fn endpoint_preserves_exact_configured_path_without_appending_suffix() -> Result<(), String> {
    let decisions = SystemOneEndpointConfig::validate_new(
        "https://scorer.example.com/api/v1/decisions/",
        "systemone-2026-10",
        None,
    )
    .map_err(|error| error.to_string())?;
    let systemone = SystemOneEndpointConfig::validate_new(
        "https://scorer.example.com/v1/systemone",
        "systemone-2026-10",
        None,
    )
    .map_err(|error| error.to_string())?;

    assert_eq!(
        decisions.request_url(),
        "https://scorer.example.com/api/v1/decisions"
    );
    assert_eq!(
        systemone.request_url(),
        "https://scorer.example.com/v1/systemone"
    );
    Ok(())
}
