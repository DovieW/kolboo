//! Resolve locally stored recognition hints for a specific, verified BYOK route.
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

// Maximum terms, bytes per term, total bytes, and whether an add-on needs opt-in.
type Limits = (usize, usize, usize, bool);
static MODELS: LazyLock<HashMap<String, Limits>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../src/lib/sttVocabularyModels.json"))
        .expect("invalid bundled STT vocabulary capabilities")
});

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub(crate) struct Vocabulary {
    entries: Vec<Entry>,
    paid_models: Vec<String>,
}

// PipelineConfig is debug-printable. Never include user-entered terms.
impl std::fmt::Debug for Vocabulary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vocabulary")
            .field("entry_count", &self.entries.len())
            .finish()
    }
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
struct Entry {
    term: String,
    model: Option<String>,
}

impl Vocabulary {
    pub(crate) fn for_model(
        &self,
        provider: &str,
        model: Option<&str>,
        managed: bool,
    ) -> Vec<String> {
        let Some(model) = model.filter(|_| !managed) else {
            return Vec::new();
        };
        let key = format!("{provider}::{model}");
        let Some(&(max_terms, max_bytes, total_bytes, paid)) = MODELS.get(&key) else {
            return Vec::new();
        };
        if paid && !self.paid_models.contains(&key) {
            return Vec::new();
        }
        let mut seen = HashSet::new();
        let mut terms = Vec::new();
        let mut used = 0;
        // Keep model-specific terms first when the provider's budget is tight.
        for entry in self
            .entries
            .iter()
            .filter(|e| e.model.as_deref() == Some(&key))
            .chain(self.entries.iter().filter(|e| e.model.is_none()))
        {
            let term = entry.term.trim();
            if term.is_empty()
                || term.len() > max_bytes
                || term.contains(['<', '>'])
                || term.chars().any(char::is_control)
                || (provider == "deepgram" && model != "nova-3" && term.contains(':'))
                || used + term.len() > total_bytes
                || !seen.insert(term)
            {
                continue;
            }
            used += term.len();
            terms.push(term.to_owned());
            if terms.len() == max_terms {
                break;
            }
        }
        terms
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scopes_terms_to_the_verified_route_and_requires_paid_opt_in() {
        let data: Vocabulary = serde_json::from_value(json!({
            "entries": [
                {"term": " shared "},
                {"term": "scoped", "model": "openai::gpt-transcribe"},
                {"term": "shared", "model": "openai::gpt-transcribe"},
                {"term": "bad<value"},
                {"term": " "},
                {"term": "a\nb"},
                {"term": "a:b"},
                {"term": "é".repeat(101)}
            ],
            "paid_models": ["elevenlabs::scribe_v2"]
        }))
        .unwrap();
        assert_eq!(
            data.for_model("openai", Some("gpt-transcribe"), false),
            ["scoped", "shared", "a:b"]
        );
        assert_eq!(
            data.for_model("deepgram", Some("nova-2"), false),
            ["shared"]
        );
        assert_eq!(
            data.for_model("elevenlabs", Some("scribe_v2"), false),
            ["shared", "a:b"]
        );
        assert!(data
            .for_model("assemblyai", Some("universal-2"), false)
            .is_empty());
        assert!(data
            .for_model("openai", Some("gpt-transcribe"), true)
            .is_empty());
        assert!(data.for_model("openai", None, false).is_empty());
        assert!(data
            .for_model("openai", Some("whisper-1"), false)
            .is_empty());
        assert!(!format!("{data:?}").contains("shared"));
    }

    #[test]
    fn bounds_payload_by_count_and_bytes() {
        let mut data = Vocabulary::default();
        data.entries = (0..101)
            .map(|i| Entry {
                term: format!("term{i}"),
                model: None,
            })
            .collect();
        assert_eq!(
            data.for_model("openai", Some("gpt-transcribe"), false)
                .len(),
            100
        );
        data.entries = (0..120)
            .map(|i| Entry {
                term: format!("term{i:03}{}", "x".repeat(43)),
                model: None,
            })
            .collect();
        assert_eq!(data.for_model("deepgram", Some("nova-3"), false).len(), 10);
    }
}
