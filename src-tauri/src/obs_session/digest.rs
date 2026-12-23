//! Deterministic, diagnostic-only OBS evidence fingerprints.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fmt;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct EvidenceDigest([u8; 32]);

impl EvidenceDigest {
    pub(crate) fn prefix(&self) -> String {
        self.0[..6]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for EvidenceDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EvidenceDigest")
            .field("prefix", &self.prefix())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct EvidenceFingerprint {
    pub(crate) digest: EvidenceDigest,
    pub(crate) complete: bool,
}

impl fmt::Debug for EvidenceFingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EvidenceFingerprint")
            .field("prefix", &self.digest.prefix())
            .field("complete", &self.complete)
            .finish()
    }
}

pub(crate) enum DigestEvidence<'a> {
    ObservedMissing,
    Observed(&'a [u8]),
    Unsupported(&'a str),
    Unavailable(&'a str),
    NotAttempted,
}

pub(crate) struct FingerprintBuilder {
    hasher: Sha256,
    complete: bool,
}

impl FingerprintBuilder {
    pub(crate) fn new(domain: &[u8]) -> Self {
        let mut hasher = Sha256::new();
        put_bytes(&mut hasher, b"domain", domain);
        Self {
            hasher,
            complete: true,
        }
    }

    pub(crate) fn field(&mut self, tag: &[u8], value: &[u8]) {
        self.state(tag, DigestEvidence::Observed(value));
    }

    pub(crate) fn state(&mut self, tag: &[u8], value: DigestEvidence<'_>) {
        put_len(&mut self.hasher, tag.len());
        self.hasher.update(tag);
        match value {
            DigestEvidence::ObservedMissing => self.hasher.update([0]),
            DigestEvidence::Observed(bytes) => {
                self.hasher.update([1]);
                put_len(&mut self.hasher, bytes.len());
                self.hasher.update(bytes);
            }
            DigestEvidence::Unsupported(reason) => {
                self.complete = false;
                self.hasher.update([2]);
                put_len(&mut self.hasher, reason.len());
                self.hasher.update(reason.as_bytes());
            }
            DigestEvidence::Unavailable(reason) => {
                self.complete = false;
                self.hasher.update([3]);
                put_len(&mut self.hasher, reason.len());
                self.hasher.update(reason.as_bytes());
            }
            DigestEvidence::NotAttempted => {
                self.complete = false;
                self.hasher.update([4]);
            }
        }
    }

    pub(crate) fn finish(self) -> EvidenceFingerprint {
        EvidenceFingerprint {
            digest: EvidenceDigest(self.hasher.finalize().into()),
            complete: self.complete,
        }
    }
}

fn put_len(hasher: &mut Sha256, len: usize) {
    hasher.update((len as u64).to_le_bytes());
}

fn put_bytes(hasher: &mut Sha256, tag: &[u8], value: &[u8]) {
    put_len(hasher, tag.len());
    hasher.update(tag);
    put_len(hasher, value.len());
    hasher.update(value);
}

/// Canonical binary JSON encoding. Object keys are sorted recursively, arrays retain order, and
/// each JSON type has a distinct tag and length framing.
pub(crate) fn canonical_json_bytes(value: &Value) -> Vec<u8> {
    fn encode(value: &Value, out: &mut Vec<u8>) {
        match value {
            Value::Null => out.push(b'n'),
            Value::Bool(false) => out.extend_from_slice(b"bf"),
            Value::Bool(true) => out.extend_from_slice(b"bt"),
            Value::Number(number) => {
                out.push(b'd');
                let text = number.to_string();
                out.extend_from_slice(&(text.len() as u64).to_le_bytes());
                out.extend_from_slice(text.as_bytes());
            }
            Value::String(text) => {
                out.push(b's');
                let escaped = serde_json::to_string(text)
                    .expect("serializing an already-valid JSON string cannot fail");
                out.extend_from_slice(&(escaped.len() as u64).to_le_bytes());
                out.extend_from_slice(escaped.as_bytes());
            }
            Value::Array(values) => {
                out.push(b'a');
                out.extend_from_slice(&(values.len() as u64).to_le_bytes());
                for value in values {
                    let mut member = Vec::new();
                    encode(value, &mut member);
                    out.extend_from_slice(&(member.len() as u64).to_le_bytes());
                    out.extend_from_slice(&member);
                }
            }
            Value::Object(values) => {
                out.push(b'o');
                out.extend_from_slice(&(values.len() as u64).to_le_bytes());
                let mut entries = values.iter().collect::<Vec<_>>();
                entries.sort_by(|(left, _), (right, _)| left.as_bytes().cmp(right.as_bytes()));
                for (key, value) in entries {
                    out.extend_from_slice(&(key.len() as u64).to_le_bytes());
                    out.extend_from_slice(key.as_bytes());
                    let mut member = Vec::new();
                    encode(value, &mut member);
                    out.extend_from_slice(&(member.len() as u64).to_le_bytes());
                    out.extend_from_slice(&member);
                }
            }
        }
    }

    let mut bytes = Vec::new();
    encode(value, &mut bytes);
    bytes
}

pub(crate) fn canonical_json_digest(value: &Value) -> EvidenceDigest {
    let mut builder = FingerprintBuilder::new(b"retakeforge-canonical-json-v1");
    builder.field(b"json", &canonical_json_bytes(value));
    builder.finish().digest
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_json_sorts_nested_object_keys_but_preserves_array_order() {
        let left = json!({"z": {"b": 2, "a": 1}, "a": [1, 2]});
        let right = json!({"a": [1, 2], "z": {"a": 1, "b": 2}});
        let reversed = json!({"a": [2, 1], "z": {"a": 1, "b": 2}});
        assert_eq!(canonical_json_bytes(&left), canonical_json_bytes(&right));
        assert_ne!(canonical_json_bytes(&left), canonical_json_bytes(&reversed));
    }

    #[test]
    fn evidence_states_and_empty_values_have_distinct_preimages() {
        fn fingerprint(state: DigestEvidence<'_>) -> EvidenceFingerprint {
            let mut builder = FingerprintBuilder::new(b"test-domain");
            builder.state(b"field", state);
            builder.finish()
        }

        let missing = fingerprint(DigestEvidence::ObservedMissing);
        let empty = fingerprint(DigestEvidence::Observed(b""));
        let unsupported = fingerprint(DigestEvidence::Unsupported("unsupported"));
        let unavailable = fingerprint(DigestEvidence::Unavailable("timeout"));
        let not_attempted = fingerprint(DigestEvidence::NotAttempted);

        assert_ne!(missing.digest.bytes(), empty.digest.bytes());
        assert_ne!(empty.digest.bytes(), unsupported.digest.bytes());
        assert_ne!(unsupported.digest.bytes(), unavailable.digest.bytes());
        assert_ne!(unavailable.digest.bytes(), not_attempted.digest.bytes());
        assert!(missing.complete);
        assert!(empty.complete);
        assert!(!unsupported.complete);
        assert!(!unavailable.complete);
        assert!(!not_attempted.complete);
    }

    #[test]
    fn digest_debug_never_contains_full_digest() {
        let digest = canonical_json_digest(&json!({"secret": "value"}));
        let debug = format!("{digest:?}");
        assert!(debug.contains("prefix"));
        assert!(debug.len() < 96);
    }
}
