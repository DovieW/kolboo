//! Integration tests for STT providers.
//!
//! These tests verify that STT providers can be created and configured correctly.
//! Note: Actual API calls require API keys - run with `cargo test -- --ignored`
//! when you have `GROQ_API_KEY`, `OPENAI_API_KEY`, or `DEEPGRAM_API_KEY` set.

use crate::stt::{
    is_retryable_error, AquavoiceSttProvider, AssemblyAiSttProvider, AudioEncoding, AudioFormat,
    DeepgramSttProvider, ElevenLabsSttProvider, FireworksSttProvider, GroqSttProvider,
    OpenAiSttProvider, SpeechmaticsSttProvider, SttError, SttProvider, WhisperServerSttProvider,
};

use serde_json::json;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

// Imported files and meeting chunks must preserve the ordinary adapter's
// request contract. They neither create Standard-job receipts nor allow a BYOK
// provider to become Managed merely because a refreshed token is available.
async fn transcribe_uploaded<P: SttProvider>(
    provider: &P,
    audio: &[u8],
    format: &AudioFormat,
) -> Result<String, SttError> {
    assert!(provider
        .with_renewed_managed_token("must-not-promote-byok")
        .is_none());
    let directory = tempfile::tempdir().unwrap();
    let context = crate::stt::SttUploadContext {
        purpose: crate::stt::UploadPurpose::File,
        chunk_offset: 0,
        checkpoint_path: directory.path().join("unused-job-receipt"),
    };
    let result = provider.transcribe_upload(audio, format, &context).await?;
    assert!(!context.checkpoint_path.exists());
    Ok(result.text)
}

#[test]
fn test_groq_provider_implements_trait() {
    let provider = GroqSttProvider::new("test_key".to_string(), None, None, None);
    assert_eq!(provider.name(), "groq");
}

#[test]
fn test_openai_provider_implements_trait() {
    let provider = OpenAiSttProvider::new("test_key".to_string(), None, None, None);
    assert_eq!(provider.name(), "openai");
}

#[test]
fn test_deepgram_provider_implements_trait() {
    let provider = DeepgramSttProvider::new("test_key".to_string(), None, None);
    assert_eq!(provider.name(), "deepgram");
}

#[test]
fn test_speechmatics_provider_implements_trait() {
    let provider = SpeechmaticsSttProvider::new("test_key".to_string(), None, None);
    assert_eq!(provider.name(), "speechmatics");
}

#[test]
fn test_groq_provider_with_custom_model() {
    let provider = GroqSttProvider::new(
        "test_key".to_string(),
        Some("distil-whisper-large-v3-en".to_string()),
        None,
        None,
    );
    assert_eq!(provider.name(), "groq");
}

#[test]
fn test_openai_provider_with_custom_model() {
    let provider = OpenAiSttProvider::new(
        "test_key".to_string(),
        Some("whisper-1".to_string()),
        None,
        None,
    );
    assert_eq!(provider.name(), "openai");
}

#[test]
fn test_deepgram_provider_with_custom_model() {
    let provider =
        DeepgramSttProvider::new("test_key".to_string(), Some("nova-2".to_string()), None);
    assert_eq!(provider.name(), "deepgram");
}

#[test]
fn provider_error_classification_preserves_retryable_status_semantics() {
    assert!(is_retryable_error(&SttError::Api(
        "Groq API error 429: rate limit".to_string()
    )));
    assert!(is_retryable_error(&SttError::Api(
        "Deepgram API error 503: upstream unavailable".to_string()
    )));
    assert!(!is_retryable_error(&SttError::Api(
        "OpenAI API error 401: unauthorized".to_string()
    )));
    assert!(!is_retryable_error(&SttError::Config(
        "missing provider API key".to_string()
    )));
}

/// Integration test for Groq STT provider.
/// Only runs if GROQ_API_KEY is set.
#[tokio::test]
#[ignore] // Run with `cargo test -- --ignored` when you have API keys
async fn test_groq_transcription_integration() {
    let api_key = match std::env::var("GROQ_API_KEY") {
        Ok(key) if !key.is_empty() => key,
        _ => {
            eprintln!("Skipping Groq integration test: GROQ_API_KEY not set");
            return;
        }
    };
    let provider = GroqSttProvider::new(api_key, None, None, None);
    let wav_data = create_test_wav_silence(1.0); // 1 second of silence
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };

    let result = provider.transcribe(&wav_data, &format).await;

    // Should succeed (may return empty string for silence)
    assert!(result.is_ok(), "Groq transcription failed: {:?}", result);
}

/// Integration test for OpenAI STT provider.
/// Only runs if OPENAI_API_KEY is set.
#[tokio::test]
#[ignore]
async fn test_openai_transcription_integration() {
    let api_key = match std::env::var("OPENAI_API_KEY") {
        Ok(key) if !key.is_empty() => key,
        _ => {
            eprintln!("Skipping OpenAI integration test: OPENAI_API_KEY not set");
            return;
        }
    };

    let provider = OpenAiSttProvider::new(api_key, None, None, None);
    let wav_data = create_test_wav_silence(1.0);
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };

    let result = provider.transcribe(&wav_data, &format).await;
    assert!(result.is_ok(), "OpenAI transcription failed: {:?}", result);
}

/// Integration test for Deepgram STT provider.
/// Only runs if DEEPGRAM_API_KEY is set.
#[tokio::test]
#[ignore]
async fn test_deepgram_transcription_integration() {
    let api_key = match std::env::var("DEEPGRAM_API_KEY") {
        Ok(key) if !key.is_empty() => key,
        _ => {
            eprintln!("Skipping Deepgram integration test: DEEPGRAM_API_KEY not set");
            return;
        }
    };

    let provider = DeepgramSttProvider::new(api_key, None, None);
    let wav_data = create_test_wav_silence(1.0);
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };

    let result = provider.transcribe(&wav_data, &format).await;
    assert!(
        result.is_ok(),
        "Deepgram transcription failed: {:?}",
        result
    );
}

/// Creates a minimal WAV file with silence for testing.
fn create_test_wav_silence(duration_secs: f32) -> Vec<u8> {
    use std::io::Write;

    let sample_rate: u32 = 16000;
    let channels: u16 = 1;
    let bits_per_sample: u16 = 16;
    let num_samples = (sample_rate as f32 * duration_secs) as u32;
    let byte_rate = sample_rate * channels as u32 * bits_per_sample as u32 / 8;
    let block_align = channels * bits_per_sample / 8;
    let data_size = num_samples * channels as u32 * bits_per_sample as u32 / 8;
    let file_size = 36 + data_size;

    let mut buffer = Vec::with_capacity(44 + data_size as usize);

    // RIFF header
    buffer.write_all(b"RIFF").unwrap();
    buffer.write_all(&file_size.to_le_bytes()).unwrap();
    buffer.write_all(b"WAVE").unwrap();

    // fmt chunk
    buffer.write_all(b"fmt ").unwrap();
    buffer.write_all(&16u32.to_le_bytes()).unwrap(); // chunk size
    buffer.write_all(&1u16.to_le_bytes()).unwrap(); // PCM format
    buffer.write_all(&channels.to_le_bytes()).unwrap();
    buffer.write_all(&sample_rate.to_le_bytes()).unwrap();
    buffer.write_all(&byte_rate.to_le_bytes()).unwrap();
    buffer.write_all(&block_align.to_le_bytes()).unwrap();
    buffer.write_all(&bits_per_sample.to_le_bytes()).unwrap();

    // data chunk
    buffer.write_all(b"data").unwrap();
    buffer.write_all(&data_size.to_le_bytes()).unwrap();

    // Silence (zeros)
    buffer.resize(44 + data_size as usize, 0);

    buffer
}

#[tokio::test]
async fn test_deepgram_transcribe_sends_expected_request() {
    let mock_server = MockServer::start().await;
    let store = crate::request_log::RequestLogStore::new();
    store.start_request("deepgram".into(), None);

    let guard = Mock::given(method("POST"))
        .and(path("/v1/listen"))
        .and(query_param("model", "nova-2"))
        .and(query_param("smart_format", "true"))
        .and(query_param("punctuate", "true"))
        .and(header("authorization", "Token test_key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": {
                "channels": [{
                    "detected_language": "he",
                    "alternatives": [{
                        "transcript": "hello deepgram"
                    }]
                }]
            }
        })))
        .expect(1)
        .mount_as_scoped(&mock_server)
        .await;

    let provider = DeepgramSttProvider::with_client(
        reqwest::Client::new(),
        "test_key".to_string(),
        None,
        None,
    )
    .with_api_base_url(mock_server.uri())
    .with_request_log_store(Some(store.clone()));

    let wav_data = create_test_wav_silence(0.1);
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };

    let provider = provider.with_vocabulary(vec!["Example Name".into()]);
    let result = transcribe_uploaded(&provider, &wav_data, &format).await;
    assert_eq!(result.unwrap(), "hello deepgram");
    assert!(!store.get_logs(None)[0]
        .stt_request_json
        .as_ref()
        .unwrap()
        .to_string()
        .contains("Example"));
    assert_eq!(store.get_logs(None)[0].stt_detected_languages, ["he"]);

    let received = guard.received_requests().await;
    assert_eq!(received.len(), 1);

    let req = &received[0];
    assert!(req
        .url
        .query_pairs()
        .any(|(key, value)| key == "keywords" && value == "Example Name"));
    let content_type = req
        .headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(content_type, "audio/wav");
}

#[tokio::test]
async fn test_deepgram_non_success_is_surface_as_api_error() {
    let mock_server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/v1/listen"))
        .respond_with(ResponseTemplate::new(503).set_body_string("nope"))
        .expect(1)
        .mount(&mock_server)
        .await;

    let provider = DeepgramSttProvider::with_client(
        reqwest::Client::new(),
        "test_key".to_string(),
        None,
        None,
    )
    .with_api_base_url(mock_server.uri());

    let wav_data = create_test_wav_silence(0.1);
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };

    let err = provider
        .transcribe(&wav_data, &format)
        .await
        .expect_err("expected error");

    match err {
        SttError::Api(msg) => {
            assert!(msg.contains("503"), "expected status in message: {msg}");
            assert!(msg.contains("nope"), "expected body in message: {msg}");
        }
        other => panic!("expected SttError::Api, got: {other:?}"),
    }
}

#[tokio::test]
async fn test_assemblyai_transcribe_sends_expected_requests() {
    for (model, with_logs) in [
        (None, false),
        (None, true),
        (Some("universal-3-5-pro"), true),
        (Some("universal-2"), true),
    ] {
        let mock_server = MockServer::start().await;
        let store = crate::request_log::RequestLogStore::new();
        store.start_request("assemblyai".into(), model.map(str::to_owned));
        let upload_url = format!("{}/upload/abc", mock_server.uri());

        let upload_guard = Mock::given(method("POST"))
            .and(path("/v2/upload"))
            .and(header("authorization", "test_key"))
            .and(header("content-type", "application/octet-stream"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "upload_url": upload_url
            })))
            .expect(1)
            .mount_as_scoped(&mock_server)
            .await;

        let submit_guard = Mock::given(method("POST"))
            .and(path("/v2/transcript"))
            .and(header("authorization", "test_key"))
            .and(header("content-type", "application/json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "transcript_123"
            })))
            .expect(1)
            .mount_as_scoped(&mock_server)
            .await;

        let get_guard = Mock::given(method("GET"))
            .and(path("/v2/transcript/transcript_123"))
            .and(header("authorization", "test_key"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "status": "completed",
                "language_code": "yi",
                "text": "hello assemblyai"
            })))
            .expect(1)
            .mount_as_scoped(&mock_server)
            .await;

        let provider = AssemblyAiSttProvider::with_client(
            reqwest::Client::new(),
            "test_key".to_string(),
            model.map(str::to_string),
            None,
        )
        .with_api_base_url(mock_server.uri())
        .with_request_log_store(with_logs.then(|| store.clone()))
        .with_vocabulary(
            model
                .map(|_| vec!["Example Name".into()])
                .unwrap_or_default(),
        );

        let wav_data = create_test_wav_silence(0.1);
        let format = AudioFormat {
            sample_rate: 16000,
            channels: 1,
            encoding: AudioEncoding::Wav,
        };

        let result = transcribe_uploaded(&provider, &wav_data, &format).await;
        assert_eq!(result.unwrap(), "hello assemblyai");
        assert_eq!(
            store.get_logs(None)[0].stt_detected_languages,
            if with_logs {
                vec!["yi".to_owned()]
            } else {
                Vec::new()
            }
        );

        let upload_received = upload_guard.received_requests().await;
        assert_eq!(upload_received.len(), 1);

        let upload_req = &upload_received[0];
        let content_type = upload_req
            .headers
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert_eq!(content_type, "application/octet-stream");
        assert_eq!(upload_req.body.len(), wav_data.len());

        let submit_received = submit_guard.received_requests().await;
        assert_eq!(submit_received.len(), 1);

        let submit_body: serde_json::Value =
            serde_json::from_slice(&submit_received[0].body).expect("valid JSON body");
        assert_eq!(
            submit_body["audio_url"].as_str(),
            Some(format!("{}/upload/abc", mock_server.uri()).as_str())
        );
        assert_eq!(
            submit_body["speech_models"].get(0).and_then(|v| v.as_str()),
            Some(model.unwrap_or("universal"))
        );
        assert_eq!(submit_body["punctuate"].as_bool(), Some(true));
        assert_eq!(submit_body["format_text"].as_bool(), Some(true));
        assert_eq!(
            submit_body["keyterms_prompt"],
            json!(model.map(|_| vec!["Example Name"]))
        );

        let get_received = get_guard.received_requests().await;
        assert_eq!(get_received.len(), 1);
    }
}

#[tokio::test]
async fn test_assemblyai_upload_non_success_is_surface_as_api_error() {
    let mock_server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/v2/upload"))
        .respond_with(ResponseTemplate::new(502).set_body_string("nope"))
        .expect(1)
        .mount(&mock_server)
        .await;

    let provider = AssemblyAiSttProvider::with_client(
        reqwest::Client::new(),
        "test_key".to_string(),
        None,
        None,
    )
    .with_api_base_url(mock_server.uri());

    let wav_data = create_test_wav_silence(0.1);
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };

    let err = provider
        .transcribe(&wav_data, &format)
        .await
        .expect_err("expected error");

    match err {
        SttError::Api(msg) => {
            assert!(msg.contains("502"), "expected status in message: {msg}");
            assert!(msg.contains("nope"), "expected body in message: {msg}");
        }
        other => panic!("expected SttError::Api, got: {other:?}"),
    }
}

#[tokio::test]
async fn test_groq_transcribe_sends_expected_request() {
    let mock_server = MockServer::start().await;

    let guard = Mock::given(method("POST"))
        .and(path("/openai/v1/audio/transcriptions"))
        .and(header("authorization", "Bearer test_key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "text": "hello groq"
        })))
        .expect(1)
        .mount_as_scoped(&mock_server)
        .await;

    let provider = GroqSttProvider::with_client(
        reqwest::Client::new(),
        "test_key".to_string(),
        Some("whisper-large-v3-turbo".to_string()),
        None,
        Some("hello prompt".to_string()),
    )
    .with_api_base_url(mock_server.uri());

    let wav_data = create_test_wav_silence(0.1);
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };

    let result = transcribe_uploaded(&provider, &wav_data, &format).await;
    assert_eq!(result.unwrap(), "hello groq");

    let received = guard.received_requests().await;
    assert_eq!(received.len(), 1);

    let req = &received[0];
    let content_type = req
        .headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        content_type.contains("multipart/form-data"),
        "expected multipart/form-data, got: {content_type}"
    );

    let body = String::from_utf8_lossy(&req.body);
    assert!(body.contains("name=\"model\""));
    assert!(body.contains("whisper-large-v3-turbo"));
    assert!(body.contains("name=\"prompt\""));
    assert!(body.contains("hello prompt"));
    assert!(body.contains("filename=\"audio.wav\""));
}

#[tokio::test]
async fn test_groq_non_success_is_surface_as_api_error() {
    let mock_server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/openai/v1/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(429).set_body_string("nope"))
        .expect(1)
        .mount(&mock_server)
        .await;

    let provider = GroqSttProvider::with_client(
        reqwest::Client::new(),
        "test_key".to_string(),
        None,
        None,
        None,
    )
    .with_api_base_url(mock_server.uri());

    let wav_data = create_test_wav_silence(0.1);
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };

    let err = provider
        .transcribe(&wav_data, &format)
        .await
        .expect_err("expected error");

    match err {
        SttError::Api(msg) => {
            assert!(msg.contains("429"), "expected status in message: {msg}");
            assert!(msg.contains("nope"), "expected body in message: {msg}");
        }
        other => panic!("expected SttError::Api, got: {other:?}"),
    }
}

#[tokio::test]
async fn test_fireworks_transcribe_sends_expected_request() {
    let mock_server = MockServer::start().await;

    let guard = Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .and(header("authorization", "test_key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "text": "hello fireworks"
        })))
        .expect(1)
        .mount_as_scoped(&mock_server)
        .await;

    let provider = FireworksSttProvider::with_client(
        reqwest::Client::new(),
        "test_key".to_string(),
        Some("whisper-v3-turbo".to_string()),
        None,
        Some("hello prompt".to_string()),
    )
    .with_api_base_url(mock_server.uri());

    let wav_data = create_test_wav_silence(0.1);
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };

    let result = transcribe_uploaded(&provider, &wav_data, &format).await;
    assert_eq!(result.unwrap(), "hello fireworks");

    let received = guard.received_requests().await;
    assert_eq!(received.len(), 1);

    let req = &received[0];
    let content_type = req
        .headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        content_type.contains("multipart/form-data"),
        "expected multipart/form-data, got: {content_type}"
    );

    let body = String::from_utf8_lossy(&req.body);
    assert!(body.contains("name=\"model\""));
    assert!(body.contains("whisper-v3-turbo"));
    assert!(body.contains("name=\"prompt\""));
    assert!(body.contains("hello prompt"));
    assert!(body.contains("filename=\"audio.wav\""));
}

#[tokio::test]
async fn test_fireworks_non_success_is_surface_as_api_error() {
    let mock_server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("nope"))
        .expect(1)
        .mount(&mock_server)
        .await;

    let provider = FireworksSttProvider::with_client(
        reqwest::Client::new(),
        "test_key".to_string(),
        None,
        None,
        None,
    )
    .with_api_base_url(mock_server.uri());

    let wav_data = create_test_wav_silence(0.1);
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };

    let err = provider
        .transcribe(&wav_data, &format)
        .await
        .expect_err("expected error");

    match err {
        SttError::Api(msg) => {
            assert!(msg.contains("500"), "expected status in message: {msg}");
            assert!(msg.contains("nope"), "expected body in message: {msg}");
        }
        other => panic!("expected SttError::Api, got: {other:?}"),
    }
}

#[tokio::test]
async fn test_aquavoice_transcribe_sends_expected_request() {
    let mock_server = MockServer::start().await;

    let guard = Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .and(header("authorization", "Bearer test_key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "text": "hello aquavoice"
        })))
        .expect(1)
        .mount_as_scoped(&mock_server)
        .await;

    let provider = AquavoiceSttProvider::with_client(
        reqwest::Client::new(),
        "test_key".to_string(),
        None,
        None,
        Some("hello prompt".to_string()),
    )
    .with_api_base_url(format!("{}/v1", mock_server.uri()));

    let wav_data = create_test_wav_silence(0.1);
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };

    let result = transcribe_uploaded(&provider, &wav_data, &format).await;
    assert_eq!(result.unwrap(), "hello aquavoice");

    let received = guard.received_requests().await;
    assert_eq!(received.len(), 1);

    let req = &received[0];
    let content_type = req
        .headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        content_type.contains("multipart/form-data"),
        "expected multipart/form-data, got: {content_type}"
    );

    let body = String::from_utf8_lossy(&req.body);
    assert!(body.contains("name=\"model\""));
    assert!(body.contains("avalon-v1.5"));
    assert!(body.contains("name=\"prompt\""));
    assert!(body.contains("hello prompt"));
    assert!(body.contains("filename=\"audio.wav\""));
}

#[tokio::test]
async fn test_aquavoice_non_success_is_surface_as_api_error() {
    let mock_server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(403).set_body_string("nope"))
        .expect(1)
        .mount(&mock_server)
        .await;

    let provider = AquavoiceSttProvider::with_client(
        reqwest::Client::new(),
        "test_key".to_string(),
        None,
        None,
        None,
    )
    .with_api_base_url(format!("{}/v1", mock_server.uri()));

    let wav_data = create_test_wav_silence(0.1);
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };

    let err = provider
        .transcribe(&wav_data, &format)
        .await
        .expect_err("expected error");

    match err {
        SttError::Api(msg) => {
            assert!(msg.contains("403"), "expected status in message: {msg}");
            assert!(msg.contains("nope"), "expected body in message: {msg}");
        }
        other => panic!("expected SttError::Api, got: {other:?}"),
    }
}

#[tokio::test]
async fn test_elevenlabs_transcribe_sends_expected_multipart() {
    let mock_server = MockServer::start().await;
    let store = crate::request_log::RequestLogStore::new();
    store.start_request("elevenlabs".into(), None);

    let guard = Mock::given(method("POST"))
        .and(path("/v1/speech-to-text"))
        .and(header("xi-api-key", "test_key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "text": "hello elevenlabs"
            , "language_code": "yi"
        })))
        .expect(1)
        .mount_as_scoped(&mock_server)
        .await;

    let provider = ElevenLabsSttProvider::with_client(
        reqwest::Client::new(),
        "test_key".to_string(),
        // Use a legacy model so the provider stays on the batch multipart endpoint.
        Some("scribe_v1".to_string()),
        None,
    )
    .with_api_base_url(mock_server.uri())
    .with_request_log_store(Some(store.clone()));

    let wav_data = create_test_wav_silence(0.1);
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };

    let result = transcribe_uploaded(&provider, &wav_data, &format).await;
    assert_eq!(result.unwrap(), "hello elevenlabs");
    assert_eq!(store.get_logs(None)[0].stt_detected_languages, ["yi"]);

    let received = guard.received_requests().await;
    assert_eq!(received.len(), 1);

    let req = &received[0];
    let content_type = req
        .headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        content_type.contains("multipart/form-data"),
        "expected multipart/form-data, got: {content_type}"
    );

    let body = String::from_utf8_lossy(&req.body);
    assert!(body.contains("name=\"model_id\""));
    assert!(body.contains("scribe_v1"));
    assert!(body.contains("name=\"file\""));
    assert!(body.contains("filename=\"audio.wav\""));
    assert!(body.contains("Content-Type: audio/wav"));
}

#[tokio::test]
#[allow(clippy::result_large_err)]
// The websocket test server's handshake callback uses tungstenite's required
// response type directly; boxing it would add noise to the fixture without
// improving the behavior under test.
async fn test_elevenlabs_scribe_v2_uses_realtime_ws_and_commits_final_transcript() {
    use futures_util::{SinkExt, StreamExt};
    use serde_json::Value as JsonValue;
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::{accept_hdr_async, WebSocketStream};

    #[derive(Debug, Default)]
    struct Capture {
        uri: Option<String>,
        api_key: Option<String>,
        received: Vec<JsonValue>,
    }

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ws listener");
    let addr = listener.local_addr().expect("local addr");

    let capture: Arc<Mutex<Capture>> = Arc::new(Mutex::new(Capture::default()));
    let capture_for_server = capture.clone();

    let server_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");

        let capture_for_hdr = capture_for_server.clone();
        let ws: WebSocketStream<_> =
            accept_hdr_async(stream, move |req: &Request, resp: Response| {
                let mut cap = capture_for_hdr.lock().expect("capture lock");
                cap.uri = Some(req.uri().to_string());
                cap.api_key = req
                    .headers()
                    .get("xi-api-key")
                    .and_then(|v| v.to_str().ok())
                    .map(|s| s.to_string());
                Ok(resp)
            })
            .await
            .expect("ws accept");

        let (mut write, mut read) = ws.split();

        // Optional, but makes the interaction look like the real API.
        let session_started = json!({
            "message_type": "session_started",
            "session_id": "test",
            "config": {
                "model_id": "scribe_v2_realtime"
            }
        });
        write
            .send(Message::Text(session_started.to_string().into()))
            .await
            .expect("send session_started");

        // Read audio chunk messages until we see a commit.
        let mut saw_commit = false;
        while let Some(msg) = read.next().await {
            let msg = msg.expect("ws msg ok");
            if let Message::Text(t) = msg {
                let v: JsonValue = serde_json::from_str(&t).expect("valid json");
                {
                    let mut cap = capture_for_server.lock().expect("capture lock");
                    cap.received.push(v.clone());
                }

                if v.get("message_type").and_then(|m| m.as_str()) == Some("input_audio_chunk")
                    && v.get("commit").and_then(|c| c.as_bool()) == Some(true)
                {
                    saw_commit = true;
                    break;
                }
            }
        }

        assert!(saw_commit, "expected a committed final chunk");

        let committed = json!({
            "message_type": "committed_transcript",
            "text": "hello realtime"
        });
        write
            .send(Message::Text(committed.to_string().into()))
            .await
            .expect("send committed_transcript");

        let _ = write.send(Message::Close(None)).await;
    });

    let provider = ElevenLabsSttProvider::with_client(
        reqwest::Client::new(),
        "test_key".to_string(),
        Some("scribe_v2".to_string()),
        Some("en".to_string()),
    )
    .with_api_base_url(format!("http://{}", addr))
    .with_vocabulary(vec!["Example Name".into()]);

    let wav_data = create_test_wav_silence(0.2);
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };

    let result = provider
        .transcribe(&wav_data, &format)
        .await
        .expect("transcribe");
    assert_eq!(result, "hello realtime");

    server_task.await.expect("server task");

    let cap = capture.lock().expect("capture lock");
    assert_eq!(cap.api_key.as_deref(), Some("test_key"));
    let uri = cap.uri.as_deref().unwrap_or("");
    assert!(uri.contains("keyterms=Example+Name"));
    assert!(
        uri.contains("/v1/speech-to-text/realtime"),
        "expected realtime path in uri, got: {uri}"
    );
    assert!(
        uri.contains("model_id=scribe_v2_realtime"),
        "expected mapped model_id in uri, got: {uri}"
    );
    assert!(
        uri.contains("commit_strategy=manual"),
        "expected commit_strategy in uri, got: {uri}"
    );
    assert!(
        uri.contains("audio_format=pcm_16000"),
        "expected audio_format in uri, got: {uri}"
    );

    assert!(
        cap.received
            .iter()
            .any(|v| v.get("message_type").and_then(|m| m.as_str()) == Some("input_audio_chunk")),
        "expected at least one input_audio_chunk message"
    );
}

#[tokio::test]
async fn test_elevenlabs_non_success_is_surface_as_api_error() {
    let mock_server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/v1/speech-to-text"))
        .respond_with(ResponseTemplate::new(401).set_body_string("nope"))
        .expect(1)
        .mount(&mock_server)
        .await;

    let provider = ElevenLabsSttProvider::with_client(
        reqwest::Client::new(),
        "test_key".to_string(),
        // Force the legacy HTTP endpoint so we can deterministically assert status/body handling.
        Some("scribe_v1".to_string()),
        None,
    )
    .with_api_base_url(mock_server.uri());

    let wav_data = create_test_wav_silence(0.1);
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };

    let err = provider
        .transcribe(&wav_data, &format)
        .await
        .expect_err("expected error");

    match err {
        SttError::Api(msg) => {
            assert!(msg.contains("401"), "expected status in message: {msg}");
            assert!(msg.contains("nope"), "expected body in message: {msg}");
        }
        other => panic!("expected SttError::Api, got: {other:?}"),
    }
}

#[tokio::test]
async fn test_whisper_server_transcribe_sends_expected_multipart_and_prompt_is_clamped() {
    let mock_server = MockServer::start().await;

    let guard = Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "text": "hello from mock"
        })))
        .expect(1)
        .mount_as_scoped(&mock_server)
        .await;

    let prompt_raw = format!("   {}   ", "a".repeat(300));
    let expected_prompt = "a".repeat(224);

    let provider = WhisperServerSttProvider::new(
        format!("{}/v1", mock_server.uri()),
        None,
        None,
        Some(prompt_raw),
    )
    .expect("provider should be constructible");

    let wav_data = create_test_wav_silence(0.1);
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };

    let result = transcribe_uploaded(&provider, &wav_data, &format).await;
    assert_eq!(result.unwrap(), "hello from mock");

    let received = guard.received_requests().await;
    assert_eq!(received.len(), 1);

    let req = &received[0];
    let content_type = req
        .headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        content_type.contains("multipart/form-data"),
        "expected multipart/form-data, got: {content_type}"
    );

    let body = String::from_utf8_lossy(&req.body);
    assert!(body.contains("name=\"model\""));
    assert!(body.contains("whisper-1"));
    assert!(body.contains("name=\"prompt\""));
    assert!(body.contains(&expected_prompt));
    assert!(body.contains("filename=\"audio.wav\""));
}

#[tokio::test]
async fn test_whisper_server_transcribe_omits_prompt_when_empty_or_whitespace() {
    let mock_server = MockServer::start().await;

    let guard = Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "text": "ok" })))
        .expect(1)
        .mount_as_scoped(&mock_server)
        .await;

    let provider = WhisperServerSttProvider::new(
        format!("{}/v1", mock_server.uri()),
        None,
        None,
        Some("   ".to_string()),
    )
    .expect("provider should be constructible");

    let wav_data = create_test_wav_silence(0.1);
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };

    let result = provider.transcribe(&wav_data, &format).await;
    assert_eq!(result.unwrap(), "ok");

    let received = guard.received_requests().await;
    assert_eq!(received.len(), 1);

    let body = String::from_utf8_lossy(&received[0].body);
    assert!(!body.contains("name=\"prompt\""));
}

#[tokio::test]
async fn test_openai_whisper_transcribe_sends_expected_multipart_and_prompt_is_clamped() {
    let mock_server = MockServer::start().await;

    let guard = Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "text": "hello from openai mock"
        })))
        .expect(1)
        .mount_as_scoped(&mock_server)
        .await;

    let prompt_raw = format!("   {}   ", "a".repeat(300));
    let expected_prompt = "a".repeat(224);

    let client = reqwest::Client::new();
    let provider = OpenAiSttProvider::with_client(
        client,
        "test_key".to_string(),
        Some("whisper-1".to_string()),
        None,
        Some(prompt_raw),
    )
    .with_api_base_url(mock_server.uri());

    let wav_data = create_test_wav_silence(0.1);
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };

    let result = provider.transcribe(&wav_data, &format).await;
    assert_eq!(result.unwrap(), "hello from openai mock");

    let received = guard.received_requests().await;
    assert_eq!(received.len(), 1);

    let req = &received[0];
    let content_type = req
        .headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        content_type.contains("multipart/form-data"),
        "expected multipart/form-data, got: {content_type}"
    );

    let body = String::from_utf8_lossy(&req.body);
    assert!(body.contains("name=\"model\""));
    assert!(body.contains("whisper-1"));
    assert!(body.contains("name=\"prompt\""));
    assert!(body.contains(&expected_prompt));
    assert!(body.contains("filename=\"audio.wav\""));
}

#[tokio::test]
async fn vocabulary_errors_keep_transport_and_response_details_private() {
    let term = "Private fixture";
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/listen"))
        .respond_with(ResponseTemplate::new(200).set_body_string("invalid json"))
        .expect(1)
        .mount(&server)
        .await;
    for endpoint in [server.uri(), "http://127.0.0.1:0".to_string()] {
        let provider = DeepgramSttProvider::with_client(
            client.clone(),
            "test".into(),
            Some("nova-3".into()),
            None,
        )
        .with_api_base_url(endpoint)
        .with_vocabulary(vec![term.into()]);
        let error = provider
            .transcribe(&[], &AudioFormat::default())
            .await
            .unwrap_err();
        let crate::stt::SttError::Network(error) = error else {
            panic!("expected network error");
        };
        assert!(error.url().is_none(), "the URL contains custom vocabulary");
    }
}

#[tokio::test]
async fn assemblyai_vocabulary_is_omitted_from_final_job_failure() {
    let term = "Private fixture";
    let server = MockServer::start().await;
    for (route, payload) in [
        (
            "/v2/upload",
            json!({"upload_url": format!("{}/uploaded", server.uri())}),
        ),
        ("/v2/transcript", json!({"id": "job"})),
    ] {
        Mock::given(method("POST"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(200).set_body_json(payload))
            .expect(2)
            .mount(&server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/v2/transcript/job"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"status": "error","error": term})),
        )
        .expect(2)
        .mount(&server)
        .await;
    let provider = AssemblyAiSttProvider::new("test".into(), Some("universal-2".into()), None)
        .with_api_base_url(server.uri())
        .with_vocabulary(vec![term.into()]);
    let error = provider
        .transcribe(&[], &AudioFormat::default())
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "API error: AssemblyAI transcription failed"
    );
    let without_vocabulary = provider.with_vocabulary(Vec::new());
    let error = without_vocabulary
        .transcribe(&[], &AudioFormat::default())
        .await
        .unwrap_err();
    assert!(error.to_string().contains(term));
}

#[tokio::test]
async fn vocabulary_rejected_by_provider_is_not_in_reported_error() {
    let server = MockServer::start().await;
    let term = "Private vocabulary fixture";
    let error = || ResponseTemplate::new(400).set_body_string(term);
    for route in ["/v1/audio/transcriptions", "/v1/listen", "/v2/transcript"] {
        Mock::given(method("POST"))
            .and(path(route))
            .respond_with(error())
            .expect(if route == "/v2/transcript" { 2 } else { 1 })
            .mount(&server)
            .await;
    }
    Mock::given(method("POST"))
        .and(path("/v2/upload"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "upload_url": format!("{}/uploaded", server.uri())
        })))
        .expect(2)
        .mount(&server)
        .await;
    let vocabulary = vec![term.to_string()];
    let client = reqwest::Client::new();
    let openai = OpenAiSttProvider::with_client(
        client.clone(),
        "test".into(),
        Some("gpt-transcribe".into()),
        None,
        None,
    )
    .with_api_base_url(server.uri())
    .with_vocabulary(vocabulary.clone());
    let deepgram = DeepgramSttProvider::with_client(
        client.clone(),
        "test".into(),
        Some("nova-3".into()),
        None,
    )
    .with_api_base_url(server.uri())
    .with_vocabulary(vocabulary.clone());
    let assemblyai =
        AssemblyAiSttProvider::with_client(client, "test".into(), Some("universal-2".into()), None)
            .with_api_base_url(server.uri())
            .with_vocabulary(vocabulary);
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };
    let audio = create_test_wav_silence(0.1);
    for provider in [&openai as &dyn SttProvider, &deepgram, &assemblyai] {
        let message = provider
            .transcribe(&audio, &format)
            .await
            .unwrap_err()
            .to_string();
        assert!(message.contains("400"), "{message}");
        assert!(!message.contains(term), "{message}");
    }
    let without_vocabulary = assemblyai.with_vocabulary(Vec::new());
    let message = without_vocabulary
        .transcribe(&audio, &format)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains(term),
        "unrelated error details should still be available"
    );
}

#[tokio::test]
async fn test_openai_current_transcription_language_contract_and_log() {
    for (model, language) in [
        ("gpt-transcribe", Some("he")),
        ("gpt-transcribe", None),
        ("gpt-4o-transcribe", Some("en")),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/audio/transcriptions"))
            .and(header("authorization", "Bearer synthetic-key"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"text":"test"})))
            .expect(1)
            .mount(&server)
            .await;
        let store = crate::request_log::RequestLogStore::new();
        store.start_request("openai".into(), Some(model.into()));
        let provider = OpenAiSttProvider::new(
            "synthetic-key".into(),
            Some(model.into()),
            language.map(str::to_string),
            Some("test vocabulary".into()),
        )
        .with_api_base_url(server.uri())
        .with_request_log_store(Some(store.clone()))
        .with_vocabulary(if model == "gpt-transcribe" {
            vec!["Example Name".into()]
        } else {
            Vec::new()
        });
        let format = AudioFormat {
            sample_rate: 16000,
            channels: 1,
            encoding: AudioEncoding::Wav,
        };
        assert_eq!(
            provider
                .transcribe(&create_test_wav_silence(0.1), &format)
                .await
                .unwrap(),
            "test"
        );
        let requests = server.received_requests().await.unwrap();
        let body = String::from_utf8_lossy(&requests[0].body);
        assert!(body.contains(model));
        assert!(body.contains("test vocabulary"));
        assert_eq!(
            body.contains("name=\"keywords[]\"\r\n\r\nExample Name"),
            model == "gpt-transcribe"
        );
        assert_eq!(
            body.contains("name=\"languages[]\""),
            model == "gpt-transcribe" && language.is_some()
        );
        assert_eq!(
            body.contains("name=\"language\""),
            model != "gpt-transcribe" && language.is_some()
        );
        let logs = store.get_logs(None);
        let fields = &logs[0].stt_request_json.as_ref().unwrap()["fields"];
        assert!(!fields.to_string().contains("Example Name"));
        if model == "gpt-transcribe" {
            assert!(fields.get("language").is_none());
            assert_eq!(fields["languages"], json!(language.map(|v| vec![v])));
        } else {
            assert_eq!(fields["language"], json!(language));
        }
    }
}

#[tokio::test]
async fn responses_audio_does_not_guess_language_from_output_text() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"output_text":"synthetic transcript"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let store = crate::request_log::RequestLogStore::new();
    store.start_request("openai".into(), None);
    let provider = OpenAiSttProvider::new("synthetic".into(), Some("gpt-audio".into()), None, None)
        .with_api_base_url(server.uri())
        .with_request_log_store(Some(store.clone()));
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };
    assert_eq!(
        provider
            .transcribe(&create_test_wav_silence(0.1), &format)
            .await
            .unwrap(),
        "synthetic transcript"
    );
    assert!(store.get_logs(None)[0].stt_detected_languages.is_empty());
}

#[tokio::test]
#[allow(clippy::result_large_err)]
async fn test_openai_live_transcription_ga_websocket_contract() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{
        handshake::server::{Request, Response},
        Message,
    };
    for model in ["gpt-live-transcribe", "gpt-4o-realtime-transcribe"] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_hdr_async(
                socket,
                move |request: &Request, response: Response| {
                    assert_eq!(
                        request.uri().to_string(),
                        "/v1/realtime?intent=transcription"
                    );
                    assert_eq!(request.headers()["authorization"], "Bearer synthetic-key");
                    assert_eq!(
                        request
                            .headers()
                            .get("openai-beta")
                            .and_then(|v| v.to_str().ok()),
                        if model == "gpt-live-transcribe" {
                            None
                        } else {
                            Some("realtime=v1")
                        }
                    );
                    Ok(response)
                },
            )
            .await
            .unwrap();
            let update = ws.next().await.unwrap().unwrap().into_text().unwrap();
            let update: serde_json::Value = serde_json::from_str(&update).unwrap();
            if model == "gpt-live-transcribe" {
                assert_eq!(update["type"], "session.update");
                assert_eq!(update["session"]["type"], "transcription");
                let input = &update["session"]["audio"]["input"];
                assert_eq!(input["format"], json!({"type":"audio/pcm", "rate":24000}));
                assert_eq!(
                    input["transcription"],
                    json!({"model":"gpt-live-transcribe", "languages":["he"], "prompt":"test vocabulary"})
                );
                assert!(input["turn_detection"].is_null());
            } else {
                assert_eq!(update["type"], "transcription_session.update");
                assert_eq!(
                    update["session"]["input_audio_transcription"],
                    json!({"model":"gpt-4o-transcribe", "language":"he", "prompt":"test vocabulary"})
                );
                assert_eq!(update["session"]["turn_detection"]["type"], "server_vad");
            }
            let mut audio_bytes = 0;
            while let Some(message) = ws.next().await {
                let message = message.unwrap();
                if let Message::Text(text) = message {
                    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
                    if value["type"] == "input_audio_buffer.append" {
                        use base64::Engine;
                        audio_bytes += base64::engine::general_purpose::STANDARD
                            .decode(value["audio"].as_str().unwrap())
                            .unwrap()
                            .len();
                    } else if value["type"] == "input_audio_buffer.commit" {
                        assert_eq!(audio_bytes, 4800);
                        for event in [
                            json!({"type":"input_audio_buffer.committed", "item_id":"item-1", "previous_item_id":null}),
                            json!({"type":"conversation.item.input_audio_transcription.delta", "item_id":"item-1", "event_id":"delta-1", "delta":"hello"}),
                            json!({"type":"conversation.item.input_audio_transcription.completed", "item_id":"item-1", "transcript":"hello world"}),
                        ] {
                            ws.send(Message::Text(event.to_string().into()))
                                .await
                                .unwrap();
                        }
                        break;
                    }
                }
            }
            assert!(audio_bytes > 0);
        });
        let provider = OpenAiSttProvider::new(
            "synthetic-key".into(),
            Some(model.into()),
            Some("he".into()),
            Some("test vocabulary".into()),
        )
        .with_api_base_url(format!("http://{address}"));
        assert!(provider.requires_streaming());
        let mut session = provider.start_streaming(16000).await.unwrap();
        let mut partials = session.take_partial_rx().unwrap();
        session.audio_tx.send(vec![0.0; 1600]).await.unwrap();
        assert_eq!(session.finalize().await.unwrap(), "hello world");
        assert_eq!(partials.recv().await.unwrap().text, "hello");
        assert_eq!(
            partials.recv().await.unwrap().committed_text.as_deref(),
            Some("hello world")
        );
        server.await.unwrap();
    }
}

#[tokio::test]
async fn test_whisper_server_non_success_is_surface_as_api_error() {
    let mock_server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(401).set_body_string("nope"))
        .expect(1)
        .mount(&mock_server)
        .await;

    let provider =
        WhisperServerSttProvider::new(format!("{}/v1", mock_server.uri()), None, None, None)
            .expect("provider should be constructible");

    let wav_data = create_test_wav_silence(0.1);
    let format = AudioFormat {
        sample_rate: 16000,
        channels: 1,
        encoding: AudioEncoding::Wav,
    };

    let err = provider
        .transcribe(&wav_data, &format)
        .await
        .expect_err("expected error");

    match err {
        SttError::Api(msg) => {
            assert!(msg.contains("401"), "expected status in message: {msg}");
            assert!(msg.contains("nope"), "expected body in message: {msg}");
        }
        other => panic!("expected SttError::Api, got: {other:?}"),
    }
}

/// Integration test for OpenAI Realtime STT streaming.
/// Only runs if OPENAI_API_KEY is set.
///
/// Connects to the real OpenAI Realtime API via WebSocket, sends a short sine
/// tone (to verify actual audio processing), then finalizes and checks the result.
///
/// Run with: cargo test -- --ignored test_openai_realtime_streaming_integration
#[tokio::test]
#[ignore]
async fn test_openai_realtime_streaming_integration() {
    let api_key = match std::env::var("OPENAI_API_KEY") {
        Ok(key) if !key.is_empty() => key,
        _ => {
            eprintln!("Skipping OpenAI realtime integration test: OPENAI_API_KEY not set");
            return;
        }
    };

    // Test both realtime model variants.
    for model in [
        "gpt-4o-realtime-transcribe",
        "gpt-4o-mini-realtime-transcribe",
    ] {
        eprintln!("--- Testing model: {model} ---");

        let provider = OpenAiSttProvider::new(
            api_key.clone(),
            Some(model.to_string()),
            Some("en".to_string()),
            None,
        );

        // Verify provider trait flags.
        assert!(
            provider.supports_streaming(),
            "{model}: should support streaming"
        );
        assert!(
            provider.requires_streaming(),
            "{model}: should require streaming"
        );

        // Start streaming at a typical capture rate (48 kHz).
        let capture_sample_rate = 48_000u32;
        let session = provider
            .start_streaming(capture_sample_rate)
            .await
            .unwrap_or_else(|e| panic!("{model}: start_streaming failed: {e}"));

        // Send ~1 second of a 440 Hz sine tone so VAD has something to detect.
        let duration_secs = 1.0f32;
        let num_samples = (capture_sample_rate as f32 * duration_secs) as usize;
        let mut samples = Vec::with_capacity(num_samples);
        for i in 0..num_samples {
            let t = i as f32 / capture_sample_rate as f32;
            samples.push((t * 440.0 * 2.0 * std::f32::consts::PI).sin() * 0.5);
        }

        // Send in ~100ms chunks with small delays to allow server events to interleave.
        let chunk_size = capture_sample_rate as usize / 10;
        for chunk in samples.chunks(chunk_size) {
            if session.audio_tx.send(chunk.to_vec()).await.is_err() {
                break; // receiver might have closed
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        // Finalize — drops audio_tx and waits for the committed transcript.
        let result = session.finalize().await;
        match &result {
            Ok(text) => {
                eprintln!("{model}: transcript = {text:?}");
                // Silence/tone may produce empty text — that's fine; we just
                // need the WebSocket flow to succeed without errors.
            }
            Err(e) => {
                panic!("{model}: finalize failed: {e}");
            }
        }
    }
}
