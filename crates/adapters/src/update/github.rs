use std::time::Duration;

use serde::Deserialize;
use skill_issue_application::ApplicationError;
use skill_issue_domain::update::{CHECKSUMS_ASSET, REPOSITORY, Target, Version};
use ureq::Agent;

use super::failed;
use crate::systemone::platform_tls;

const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 128 * 1024 * 1024;

pub(super) struct Releases {
    agent: Agent,
    latest: String,
    downloads: String,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
}

impl Releases {
    pub(super) fn official(version: Version) -> Self {
        Self::new(
            format!("https://api.github.com/repos/{REPOSITORY}/releases/latest"),
            format!("https://github.com/{REPOSITORY}/releases/download"),
            version,
            true,
        )
    }

    #[cfg(any(test, debug_assertions))]
    pub(super) fn local(base: &str, version: Version) -> Result<Self, ApplicationError> {
        let uri = base.parse::<ureq::http::Uri>().map_err(failed)?;
        if uri.scheme_str() != Some("http")
            || uri.query().is_some()
            || !uri.host().is_some_and(crate::systemone::literal_loopback)
        {
            return Err(failed(
                "Update test endpoint must be a literal HTTP loopback origin",
            ));
        }
        let base = base.trim_end_matches('/');
        Ok(Self::new(
            format!("{base}/latest"),
            format!("{base}/download"),
            version,
            false,
        ))
    }

    fn new(latest: String, downloads: String, version: Version, https_only: bool) -> Self {
        let agent = Agent::config_builder()
            .https_only(https_only)
            .max_redirects(if https_only { 5 } else { 0 })
            .proxy(https_only.then(ureq::Proxy::try_from_env).flatten())
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_global(Some(Duration::from_secs(60)))
            .timeout_per_read(Some(Duration::from_secs(60)))
            .user_agent(format!("skill-issue/{version}"))
            .tls_config(platform_tls())
            .build()
            .new_agent();
        Self {
            agent,
            latest,
            downloads,
        }
    }

    fn get(&self, url: &str, accept: &str, limit: u64) -> Result<Vec<u8>, ApplicationError> {
        let mut response = self
            .agent
            .get(url)
            .header("Accept", accept)
            .call()
            .map_err(failed)?;
        if !response.status().is_success() {
            return Err(failed(format!(
                "Release server returned HTTP {}",
                response.status().as_u16()
            )));
        }
        response
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(failed)
    }

    pub(super) fn latest(&self) -> Result<Version, ApplicationError> {
        let body = self.get(
            &self.latest,
            "application/vnd.github+json",
            MAX_MANIFEST_BYTES,
        )?;
        let release = serde_json::from_slice::<Release>(&body).map_err(failed)?;
        if release.draft || release.prerelease {
            return Err(failed("Latest release is a draft or prerelease"));
        }
        let Some(version) = release.tag_name.strip_prefix('v') else {
            return Err(failed("Release tag must start with v"));
        };
        let parsed = Version::parse(version).map_err(failed)?;
        if parsed.to_string() != version {
            return Err(failed("Release tag must be a canonical stable version"));
        }
        Ok(parsed)
    }

    fn asset(
        &self,
        version: &Version,
        name: &str,
        limit: u64,
    ) -> Result<Vec<u8>, ApplicationError> {
        let url = format!("{}/v{version}/{name}", self.downloads);
        self.get(&url, "application/octet-stream", limit)
    }

    pub(super) fn checksums(&self, version: &Version) -> Result<String, ApplicationError> {
        String::from_utf8(self.asset(version, CHECKSUMS_ASSET, MAX_MANIFEST_BYTES)?).map_err(failed)
    }

    pub(super) fn archive(
        &self,
        version: &Version,
        target: Target,
    ) -> Result<Vec<u8>, ApplicationError> {
        self.asset(version, &target.archive_name(version), MAX_ARCHIVE_BYTES)
    }
}
