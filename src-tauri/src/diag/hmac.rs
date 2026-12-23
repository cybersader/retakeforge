use sha2::{Digest, Sha256};

const BLOCK_LEN: usize = 64;
const IPAD: u8 = 0x36;
const OPAD: u8 = 0x5c;

#[derive(Clone)]
pub struct BundleSalt {
    key: [u8; 32],
}

impl BundleSalt {
    pub fn random() -> Result<Self, String> {
        let mut key = [0u8; 32];
        getrandom::fill(&mut key).map_err(|e| format!("entropy unavailable: {e}"))?;
        Ok(Self { key })
    }

    #[cfg(test)]
    pub fn from_bytes(key: [u8; 32]) -> Self {
        Self { key }
    }

    pub fn tag_u64(&self, domain: &'static str, value: u64) -> String {
        let mut msg = Vec::with_capacity(domain.len() + 1 + 8);
        msg.extend_from_slice(domain.as_bytes());
        msg.push(0);
        msg.extend_from_slice(&value.to_le_bytes());
        let mac = hmac_sha256(&self.key, &msg);
        hex_prefix(&mac[..12])
    }

    pub fn bundle_suffix(&self) -> String {
        let mac = hmac_sha256(&self.key, b"rfbug-bundle-id-v1");
        hex_prefix(&mac[..6])
    }
}

pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut key_block = [0u8; BLOCK_LEN];
    if key.len() > BLOCK_LEN {
        let hashed = Sha256::digest(key);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [IPAD; BLOCK_LEN];
    let mut opad = [OPAD; BLOCK_LEN];
    for i in 0..BLOCK_LEN {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(message);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let outer_digest = outer.finalize();

    let mut out = [0u8; 32];
    out.copy_from_slice(&outer_digest);
    out
}

fn hex_prefix(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc4231_test_vector_1() {
        let key = [0x0b_u8; 20];
        let msg = b"Hi There";
        let mac = hmac_sha256(&key, msg);
        assert_eq!(
            hex_prefix(&mac),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    #[test]
    fn distinct_bundle_salts_produce_distinct_hmac_ids() {
        let s1 = BundleSalt::from_bytes([1u8; 32]);
        let s2 = BundleSalt::from_bytes([2u8; 32]);
        let id1 = s1.tag_u64("session", 42);
        let id2 = s2.tag_u64("session", 42);
        assert_ne!(id1, id2);
        assert_eq!(id1.len(), 24);
        assert!(!id1.contains("42"));
    }
}
