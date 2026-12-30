use std::path::PathBuf;
use std::time::Duration;

use aws_config::default_provider::credentials::DefaultCredentialsChain;
use aws_config::environment::region::EnvironmentVariableRegionProvider;
use aws_config::meta::region::RegionProviderChain;
use aws_config::profile::{ProfileFileCredentialsProvider, ProfileFileRegionProvider};
use aws_config::provider_config::ProviderConfig;
use aws_config::{BehaviorVersion, Region, SdkConfig, imds};
use aws_credential_types::provider::{ProvideCredentials as _, SharedCredentialsProvider, error::CredentialsError};
use aws_sdk_bedrockruntime::Client;
use aws_sdk_bedrockruntime::config::{Builder, StalledStreamProtectionConfig};
use aws_smithy_runtime_api::client::auth::AuthSchemeId;

use super::Target;

const CREDENTIALS_TIMEOUT: Duration = Duration::from_secs(60);
const IMDS_TIMEOUT: Duration = Duration::from_millis(500);
const API_KEY_ENV: &str = "AWS_BEARER_TOKEN_BEDROCK";
const NO_REGION: &str = "No AWS region is set. Choose a region in Settings, or set AWS_REGION or a region in ~/.aws/config.";

pub async fn connect(target: &Target) -> Result<(Client, String), String> {
    let region = region(target).await.ok_or(NO_REGION)?;
    let credentials = credentials(target, &region).await;
    match tokio::time::timeout(CREDENTIALS_TIMEOUT, credentials.provide_credentials()).await {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => {
            let api_key = std::env::var_os(API_KEY_ENV).is_some_and(|key| !key.is_empty());
            return Err(credentials_message(&error, target.profile.as_deref(), api_key));
        }
        Err(_) => return Err("Loading AWS credentials timed out.".into()),
    }
    let mut loader = aws_config::defaults(BehaviorVersion::latest()).region(region.clone()).credentials_provider(credentials);
    if let Some(profile) = &target.profile { loader = loader.profile_name(profile); }
    let config = loader.load().await;
    Ok((client(&config), region.to_string()))
}

pub fn client(config: &SdkConfig) -> Client {
    Client::from_conf(
        Builder::from(config)
            .auth_scheme_preference([AuthSchemeId::from("sigv4")])
            .stalled_stream_protection(StalledStreamProtectionConfig::disabled())
            .build(),
    )
}

async fn region(target: &Target) -> Option<Region> {
    if let Some(region) = &target.region { return Some(Region::new(region.clone())); }
    let mut profile = ProfileFileRegionProvider::builder();
    if let Some(name) = &target.profile { profile = profile.profile_name(name); }
    let profile = profile.build();
    let env = EnvironmentVariableRegionProvider::new();
    if target.profile.is_some() {
        RegionProviderChain::first_try(profile).or_else(env).region().await
    } else {
        RegionProviderChain::first_try(env).or_else(profile).region().await
    }
}

async fn credentials(target: &Target, region: &Region) -> SharedCredentialsProvider {
    if let Some(profile) = &target.profile {
        let config = ProviderConfig::without_region().with_region(Some(region.clone()));
        return SharedCredentialsProvider::new(ProfileFileCredentialsProvider::builder().configure(&config).profile_name(profile).build());
    }
    let imds = imds::Client::builder().max_attempts(1).connect_timeout(IMDS_TIMEOUT).read_timeout(IMDS_TIMEOUT).build();
    SharedCredentialsProvider::new(DefaultCredentialsChain::builder().region(region.clone()).imds_client(imds).build().await)
}

fn credentials_message(error: &CredentialsError, profile: Option<&str>, api_key: bool) -> String {
    let login = profile.map_or_else(|| "aws sso login".into(), |profile| format!("aws sso login --profile {profile}"));
    let source = profile.map_or_else(String::new, |profile| format!(" from the \"{profile}\" profile"));
    match error {
        CredentialsError::CredentialsNotLoaded(_) if api_key => format!(
            "Amazon Bedrock API keys ({API_KEY_ENV}) don't work with Nova Sonic. Set up AWS credentials with `aws configure` or `{login}`."
        ),
        CredentialsError::CredentialsNotLoaded(_) => format!(
            "No AWS credentials were found{source}. Run `aws configure` or `{login}`, or choose an AWS profile in Settings."
        ),
        CredentialsError::ProviderTimedOut(_) => "Loading AWS credentials timed out.".into(),
        CredentialsError::InvalidConfiguration(_) => format!("Couldn't use the AWS credentials{source}. Check ~/.aws/config and ~/.aws/credentials."),
        _ => format!("Couldn't load AWS credentials{source}. If you sign in with SSO, run `{login}` and try again."),
    }
}

fn aws_file(env: &str, name: &str) -> Option<PathBuf> {
    std::env::var_os(env).filter(|path| !path.is_empty()).map(PathBuf::from)
        .or_else(|| Some(crate::paths::home()?.join(".aws").join(name)))
}

pub fn profiles() -> Vec<String> {
    let read = |env, name| aws_file(env, name).and_then(|path| std::fs::read_to_string(path).ok()).unwrap_or_default();
    profile_names(&read("AWS_CONFIG_FILE", "config"), &read("AWS_SHARED_CREDENTIALS_FILE", "credentials"))
}

fn sections(body: &str) -> impl Iterator<Item = &str> {
    body.lines().filter_map(|line| Some(line.trim().strip_prefix('[')?.split_once(']')?.0.trim()))
}

fn profile_names(config: &str, credentials: &str) -> Vec<String> {
    let configured = sections(config).filter_map(|section| {
        if section == "default" { return Some(section); }
        let name = section.strip_prefix("profile")?;
        name.starts_with(char::is_whitespace).then(|| name.trim())
    });
    let mut names: Vec<String> = Vec::new();
    for name in configured.chain(sections(credentials)) {
        let name = name.trim_matches(['"', '\'']);
        if !name.is_empty() && !names.iter().any(|known| known == name) { names.push(name.to_owned()); }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_profiles_from_both_files_once() {
        let config = "[default]\nregion = us-east-1\n[profile work]\n[profile \"with space\"]\n[sso-session corp]\n[services local]\n[profiles]\n";
        let credentials = "[work]\naws_access_key_id = AKIDEXAMPLE\n [ legacy ] # note\n";
        assert_eq!(profile_names(config, credentials), ["default", "work", "with space", "legacy"]);
        assert!(profile_names("", "").is_empty());
    }

    #[test]
    fn credential_errors_are_actionable_and_hide_details() {
        let missing = CredentialsError::not_loaded_no_source();
        assert!(credentials_message(&missing, None, false).starts_with("No AWS credentials were found."));
        assert!(credentials_message(&missing, None, true).contains("API keys"));
        let failed = CredentialsError::provider_error("secret-value");
        let message = credentials_message(&failed, Some("work"), false);
        assert!(message.contains("aws sso login --profile work"));
        assert!(!message.contains("secret-value"));
        assert!(!credentials_message(&CredentialsError::invalid_configuration("secret-value"), None, false).contains("secret-value"));
    }

    #[test]
    fn explicit_region_wins() {
        let target = Target { region: Some("eu-north-1".into()), ..Target::default() };
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        assert_eq!(runtime.block_on(region(&target)), Some(Region::new("eu-north-1")));
    }
}
