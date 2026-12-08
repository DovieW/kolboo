//! Deepgram STT provider implementation.
//!
//! Supports both batch (pre-recorded) and real-time streaming transcription:
//!
//! **Batch** (HTTP POST):
//! - Endpoint: `POST /v1/listen`
//! - Audio: binary WAV body
//!
//! **Streaming** (WebSocket):
//! - Endpoint: `wss://api.deepgram.com/v1/listen`
//! - Audio: PCM 16-bit LE, mono at capture sample rate (`encoding=linear16`)
//! - Protocol: binary audio frames → JSON `Results` messages with `is_final`
//!   flag. Send `{"type": "Finalize"}` to flush, `{"type": "CloseStream"}`
//!   to close the session.
//!
//! Docs:
//! - <https://developers.deepgram.com/reference/speech-to-text/listen-streaming>
//! - <https://developers.deepgram.com/docs/finalize>
//! - <https://developers.deepgram.com/docs/close-stream>

mod realtime;

use super::http;
use super::language;
use super::streaming::StreamingSttSession;
use super::{AudioFormat, SttError, SttProvider};
use crate::request_log::RequestLogStore;
use crate::settings::ProxySettings;
use async_trait::async_trait;
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use reqwest::Url;
use serde_json::json;
use std::time::Duration;

/// Deepgram API provider for speech-to-text
pub struct DeepgramSttProvider {
    client: reqwest::Client,
    api_key: String,
    model: String,
    vocabulary: Vec<String>,
    language: Option<String>,
    detect_language: bool,
    api_base_url: String,
    request_log_store: Option<RequestLogStore>,
    proxy_settings: ProxySettings,
}

impl DeepgramSttProvider {
    const DEFAULT_DEEPGRAM_API_BASE_URL: &'static str = "https://api.deepgram.com";

    /// Build the Deepgram /v1/listen URL with required query parameters.
    ///
    /// We always enable `smart_format=true` for all Deepgram calls to improve
    /// readability (e.g., numerals/date formatting), and we keep `punctuate=true`
    /// enabled for clean transcripts.
    fn listen_url(&self) -> Result<Url, SttError> {
        let url = http::join_base_url(self.api_base_url_trimmed(), "/v1/listen");
        let mut url = Url::parse(&url)
            .map_err(|e| SttError::Config(format!("Invalid Deepgram base URL: {}", e)))?;

        url.query_pairs_mut()
            .append_pair("model", &self.model)
            .append_pair("smart_format", "true")
            .append_pair("punctuate", "true");

        if self.detect_language {
            url.query_pairs_mut().append_pair("detect_language", "true");
        } else if let Some(language) = self.language.as_deref() {
            url.query_pairs_mut().append_pair("language", language);
        }

        self.append_vocabulary(&mut url);
        Ok(url)
    }

    fn append_vocabulary(&self, url: &mut Url) {
        let param = if self.model == "nova-3" {
            "keyterm"
        } else {
            "keywords"
        };
        let mut pairs = url.query_pairs_mut();
        for word in &self.vocabulary {
            pairs.append_pair(param, word);
        }
    }

    /// Create a new Deepgram STT provider
    ///
    /// # Arguments
    /// * `api_key` - Deepgram API key
    /// * `model` - Model to use (e.g., "nova-2")
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(api_key: String, model: Option<String>, language: Option<String>) -> Self {
        let client = crate::network::build_plain_http_client_with_timeout(Duration::from_secs(60));
        let (language, detect_language) = Self::normalize_language(language);

        Self {
            client,
            api_key,
            model: model.unwrap_or_else(|| "nova-2".to_string()),
            vocabulary: Vec::new(),
            language,
            detect_language,
            api_base_url: Self::DEFAULT_DEEPGRAM_API_BASE_URL.to_string(),
            request_log_store: None,
            proxy_settings: ProxySettings::default(),
        }
    }

    /// Create a new provider with a custom HTTP client
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn with_client(
        client: reqwest::Client,
        api_key: String,
        model: Option<String>,
        language: Option<String>,
    ) -> Self {
        let (language, detect_language) = Self::normalize_language(language);
        Self {
            client,
            api_key,
            model: model.unwrap_or_else(|| "nova-2".to_string()),
            vocabulary: Vec::new(),
            language,
            detect_language,
            api_base_url: Self::DEFAULT_DEEPGRAM_API_BASE_URL.to_string(),
            request_log_store: None,
            proxy_settings: ProxySettings::default(),
        }
    }

    /// Override the API base URL (defaults to https://api.deepgram.com).
    ///
    /// This is primarily intended for deterministic contract tests (e.g., Wiremock).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn with_api_base_url(mut self, base_url: String) -> Self {
        self.api_base_url = base_url;
        self
    }

    fn api_base_url_trimmed(&self) -> &str {
        http::trim_base_url(&self.api_base_url)
    }

    pub(crate) fn with_vocabulary(mut self, vocabulary: Vec<String>) -> Self {
        self.vocabulary = vocabulary;
        self
    }

    pub fn with_request_log_store(mut self, store: Option<RequestLogStore>) -> Self {
        self.request_log_store = store;
        self
    }

    pub fn with_proxy_settings(mut self, proxy_settings: ProxySettings) -> Self {
        self.proxy_settings = proxy_settings;
        self
    }

    fn normalize_language(language: Option<String>) -> (Option<String>, bool) {
        language::normalize_language_with_detection(language)
    }

    /// Start a concurrent streaming STT session.
    async fn start_streaming_session(
        &self,
        sample_rate: u32,
    ) -> Result<StreamingSttSession, SttError> {
        realtime::start_streaming_session(self, sample_rate).await
    }
}

#[async_trait]
impl SttProvider for DeepgramSttProvider {
    async fn transcribe(&self, audio: &[u8], _format: &AudioFormat) -> Result<String, SttError> {
        if let Some(store) = &self.request_log_store {
            let url = self.listen_url()?;
            let request_json = json!({
                "provider": "deepgram",
                "endpoint": url.as_str().split('?').next(),
                "headers": {
                    "content-type": "audio/wav",
                    // Authorization intentionally omitted.
                },
                "body": {
                    "bytes": audio.len(),
                    "data": "<binary audio omitted>",
                }
            });

            store.with_current(|log| {
                log.stt_request_json = Some(request_json);
            });
        }

        let mut headers = HeaderMap::new();
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Token {}", self.api_key))
                .map_err(|e| SttError::Config(format!("Invalid API key format: {}", e)))?,
        );
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("audio/wav"));

        let url = self.listen_url()?;

        let response = crate::http::with_cloudflare_access_headers_if_target(
            self.client.post(url.clone()).headers(headers),
            url.as_str(),
        )
        .body(audio.to_vec())
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                SttError::Timeout
            } else {
                SttError::Network(e.without_url())
            }
        })?;

        if !response.status().is_success() {
            let status = response.status();
            if !self.vocabulary.is_empty() {
                return Err(SttError::Api(format!(
                    "Deepgram transcription error ({status})"
                )));
            }
            let error_text = response
                .text()
                .await
                .unwrap_or_else(|_| "Unknown error".to_string());
            return Err(SttError::Api(format!(
                "Deepgram API error ({}): {}",
                status, error_text
            )));
        }

        let result: serde_json::Value = response
            .json()
            .await
            .map_err(|error| SttError::Network(error.without_url()))?;

        if let Some(store) = &self.request_log_store {
            let result_for_log = result.clone();
            store.with_current(|log| {
                log.set_stt_response(result_for_log);
            });
        }

        // Deepgram response structure:
        // { "results": { "channels": [{ "alternatives": [{ "transcript": "..." }] }] } }
        let text = result["results"]["channels"]
            .get(0)
            .and_then(|ch| ch["alternatives"].get(0))
            .and_then(|alt| alt["transcript"].as_str())
            .unwrap_or("")
            .to_string();

        Ok(text)
    }

    fn name(&self) -> &'static str {
        "deepgram"
    }

    fn supports_streaming(&self) -> bool {
        !self.detect_language
            || matches!(self.model.as_str(), "nova-2" | "nova-3" | "nova-3-medical")
    }

    async fn start_streaming(&self, sample_rate: u32) -> Result<StreamingSttSession, SttError> {
        self.start_streaming_session(sample_rate).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_provider_creation() {
        let provider = DeepgramSttProvider::new("test-key".to_string(), None, None);
        assert_eq!(provider.name(), "deepgram");
        assert_eq!(provider.model, "nova-2");
    }

    #[test]
    fn test_provider_with_custom_model() {
        let provider = DeepgramSttProvider::new(
            "test-key".to_string(),
            Some("nova-2-general".to_string()),
            None,
        );
        assert_eq!(provider.model, "nova-2-general");
    }

    #[test]
    fn test_supports_streaming() {
        let provider = DeepgramSttProvider::new("test-key".to_string(), None, None);
        assert!(provider.supports_streaming());
    }
}
