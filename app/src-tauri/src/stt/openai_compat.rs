//! Shared helpers for OpenAI-compatible transcription endpoints.
//!
//! Several STT providers accept Whisper-style multipart form uploads using the
//! same shape:
//! - multipart/form-data
//! - fields: `file` (audio/wav) + `model` + optional `prompt`

use super::SttError;
use crate::request_log::RequestLogStore;
use reqwest::multipart;
use serde_json::{json, Value as JsonValue};

/// Explicit Managed selections carry provider identity as well as raw model ID.
/// BYOK/custom endpoints never receive this Kolboo-only routing header.
pub(super) fn with_managed_selection(
    request: reqwest::RequestBuilder,
    provider: Option<&str>,
) -> reqwest::RequestBuilder {
    match provider {
        Some(provider) => request.header("x-kolboo-model-provider", provider),
        None => request,
    }
}

pub(super) fn normalize_optional_text(s: Option<&str>) -> Option<String> {
    let s = s.map(str::trim).filter(|v| !v.is_empty())?;
    Some(s.to_string())
}

pub(super) fn wav_transcription_form(
    audio: &[u8],
    model: &str,
    prompt: Option<&str>,
    language: Option<&str>,
    vocabulary: &[String],
) -> Result<multipart::Form, SttError> {
    let part = multipart::Part::bytes(audio.to_vec())
        .file_name("audio.wav")
        .mime_str("audio/wav")
        .map_err(|e| SttError::Audio(format!("Failed to create multipart: {}", e)))?;

    let mut form = multipart::Form::new()
        .part("file", part)
        .text("model", model.to_string());

    if let Some(prompt) = normalize_optional_text(prompt) {
        form = form.text("prompt", prompt);
    }

    if let Some(language) = normalize_optional_text(language) {
        // GPT Transcribe's multipart API uses a repeated array field, unlike
        // older Whisper-compatible models. Custom OpenAI-compatible endpoints
        // selecting this exact model ID use the same documented contract.
        let field = if model == "gpt-transcribe" {
            "languages[]"
        } else {
            "language"
        };
        form = form.text(field, language);
    }

    for term in vocabulary {
        form = form.text("keywords[]", term.clone());
    }
    Ok(form)
}

// This is a shared helper used by multiple providers; keeping parameters explicit makes
// the call sites easier to read.
#[allow(clippy::too_many_arguments)]
pub(super) async fn transcribe_wav_multipart_openai_compat<BuildRequest, MapNetworkError>(
    client: &reqwest::Client,
    provider: &'static str,
    api_error_label: &'static str,
    endpoint: &str,
    audio: &[u8],
    model: &str,
    prompt: Option<&str>,
    language: Option<&str>,
    vocabulary: &[String],
    request_log_store: Option<&RequestLogStore>,
    build_request: BuildRequest,
    map_network_error: MapNetworkError,
) -> Result<String, SttError>
where
    BuildRequest: FnOnce(reqwest::RequestBuilder) -> reqwest::RequestBuilder,
    MapNetworkError: FnOnce(reqwest::Error) -> SttError,
{
    if let Some(store) = request_log_store {
        let mut request_json = json!({
            "provider": provider,
            "endpoint": endpoint,
            "content_type": "multipart/form-data",
            "fields": {
                "model": model,
                "prompt": prompt,
                "language": language,
            },
            "file": {
                "name": "audio.wav",
                "mime": "audio/wav",
                "bytes": audio.len(),
                "data": "<binary audio omitted>",
            }
        });

        if model == "gpt-transcribe" {
            let fields = request_json["fields"]
                .as_object_mut()
                .expect("request fields object");
            fields.remove("language");
            fields.insert(
                "languages".to_string(),
                match language {
                    Some(value) => json!([value]),
                    None => JsonValue::Null,
                },
            );
        }

        store.with_current(|log| {
            log.stt_request_json = Some(request_json);
        });
    }

    let form = wav_transcription_form(audio, model, prompt, language, vocabulary)?;

    let response = crate::http::with_cloudflare_access_headers_if_target(
        build_request(client.post(endpoint)),
        endpoint,
    )
    .multipart(form)
    .send()
    .await
    .map_err(|e| {
        if e.is_timeout() {
            SttError::Timeout
        } else {
            map_network_error(e)
        }
    })?;

    if !response.status().is_success() {
        let status = response.status();
        if provider == "ivritai" {
            return Err(SttError::Api(format!(
                "ivritAI could not transcribe this recording ({}).",
                status
            )));
        }
        if !vocabulary.is_empty() {
            return Err(SttError::Api(format!("{api_error_label} ({status})")));
        }
        let error_text = response
            .text()
            .await
            .unwrap_or_else(|_| "Unknown error".to_string());
        return Err(SttError::Api(format!(
            "{} ({}): {}",
            api_error_label, status, error_text
        )));
    }

    let result: serde_json::Value = response.json().await?;

    if let Some(store) = request_log_store {
        let result_for_log = result.clone();
        store.with_current(|log| {
            log.set_stt_response(result_for_log);
        });
    }

    Ok(result
        .get("text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_optional_text_trims_and_filters_empty() {
        assert_eq!(normalize_optional_text(None), None);
        assert_eq!(normalize_optional_text(Some("")), None);
        assert_eq!(normalize_optional_text(Some("   ")), None);
        assert_eq!(
            normalize_optional_text(Some("  hi  ")),
            Some("hi".to_string())
        );
    }
}
