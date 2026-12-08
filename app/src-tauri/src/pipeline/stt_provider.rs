//! STT provider construction and configuration.
//!
//! This module provides utilities for creating and configuring STT providers
//! based on pipeline configuration.

use crate::pipeline::PipelineError;
use crate::request_log::RequestLogStore;
use crate::settings::ProxySettings;
use crate::stt::SttProvider;
use reqwest::Client;
use std::sync::Arc;
use std::time::Duration;

use super::stt_cloud_adapters;

// STT requests can legitimately take a while (slow networks, provider backlog, long audio).
// We intentionally keep the reqwest client timeout very generous so the *user-configured*
// Tokio timeout in `stt_flow` is the effective source of truth.
const STT_HTTP_CLIENT_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Parameters needed to create an STT provider.
pub(crate) struct SttProviderParams {
    pub provider_id: String,
    pub model: Option<String>,
    pub language: Option<String>,
    pub api_key: String,
    pub proxy_settings: ProxySettings,
    pub managed_gateway_url: Option<String>,
    pub transcription_prompt: Option<String>,
    pub request_log_store: Option<RequestLogStore>,
}

/// Create an HTTP client configured for STT requests.
pub(crate) fn build_stt_client(proxy_settings: &ProxySettings) -> Result<Client, PipelineError> {
    crate::network::build_http_client_with_timeout(proxy_settings, STT_HTTP_CLIENT_TIMEOUT)
        .map_err(|e| PipelineError::Config(format!("Failed to create HTTP client: {}", e)))
}

/// Create an STT provider based on the provider ID and parameters.
///
/// Note: This does NOT handle local-whisper or whisper-server. Local-provider
/// lifecycle/readiness decisions live in `pipeline::local_provider_lifecycle`,
/// and provider-specific construction remains in STT provider resolution.
pub(crate) fn create_cloud_stt_provider(
    client: Client,
    params: SttProviderParams,
) -> Result<Arc<dyn SttProvider>, PipelineError> {
    create_cloud_stt_provider_with_vocabulary(client, params, Vec::new())
}

pub(super) fn create_cloud_stt_provider_with_vocabulary(
    client: Client,
    params: SttProviderParams,
    vocabulary: Vec<String>,
) -> Result<Arc<dyn SttProvider>, PipelineError> {
    let SttProviderParams {
        provider_id,
        model,
        language,
        api_key,
        proxy_settings,
        managed_gateway_url,
        transcription_prompt,
        request_log_store,
    } = params;

    if api_key.trim().is_empty() {
        return Err(PipelineError::Config(format!(
            "Could not load a usable API key for STT provider '{}'. Check provider settings and your system wallet",
            provider_id
        )));
    }

    let managed_gateway_url = managed_gateway_url
        .map(|url| url.trim().to_string())
        .filter(|url| !url.is_empty());

    if provider_id == "ivritai" {
        let gateway = managed_gateway_url.ok_or_else(|| {
            PipelineError::Config("ivritAI requires an explicit Kolboo Managed connection".into())
        })?;
        if model.as_deref() != Some(crate::stt::ivritai::MODEL) {
            return Err(PipelineError::Config("Unsupported ivritAI model".into()));
        }
        return Ok(Arc::new(crate::stt::ivritai::IvritAiSttProvider {
            client,
            gateway,
            token: api_key,
            prompt: transcription_prompt,
        }));
    }

    let adapter = stt_cloud_adapters::adapter_for(provider_id.as_str())
        .ok_or_else(|| PipelineError::Config(format!("Unknown STT provider: {}", provider_id)))?;

    let provider: Arc<dyn SttProvider> =
        adapter.build(stt_cloud_adapters::CloudSttProviderBuildContext {
            client: if provider_id == "yiddishlabs" {
                crate::network::build_custom_provider_client(&proxy_settings)
                    .map_err(PipelineError::Config)?
            } else {
                client
            },
            model,
            language,
            api_key,
            proxy_settings,
            managed_gateway_url,
            transcription_prompt,
            vocabulary,
            request_log_store,
        });

    Ok(provider)
}

/// Get the default timeout for a given STT provider.
#[allow(dead_code)]
pub(super) fn default_timeout_for_provider(provider_id: &str) -> Duration {
    match provider_id {
        "openai" | "fireworks" | "assemblyai" => Duration::from_secs(120),
        "aquavoice" | "groq" | "elevenlabs" | "deepgram" => Duration::from_secs(60),
        _ => Duration::from_secs(60),
    }
}
