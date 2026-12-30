//! Retired operator pricing. Legacy signature and accounting fixtures only.
//! Amounts are conservative token charges, not provider invoices.
use super::Provider;
use crate::provisioning::{RingVerifier, TrustedPayload};
#[cfg(test)]
use base64::{engine::general_purpose::STANDARD, Engine as _};
use sha2::{Digest, Sha256};
use unoone_model_admission::{Attestation, SignatureVerifier, SignedDomain};

const MAX_CATALOG_BYTES: usize = 16 * 1024;
#[derive(Clone, Copy)]
pub(crate) struct Tariff {
    input_nano: u64,
    output_nano: u64,
    max_input: u64,
    pub task_micro: u64,
    expires: u64,
}
#[cfg(test)]
std::thread_local! {pub(crate) static TEST_ROWS:std::cell::Cell<Option<&'static str>>=const {std::cell::Cell::new(None)};}
impl Tariff {
    pub fn current(provider: Provider, model: &str) -> Option<Self> {
        Self::catalog()
            .into_iter()
            .find(|(p, m, _)| *p == provider && m == model)
            .map(|(_, _, t)| t)
    }
    pub fn catalog() -> Vec<(Provider, String, Self)> {
        #[cfg(test)]
        if let Some(rows) = TEST_ROWS.with(|c| c.get()) {
            return Self::read_catalog(rows, 1);
        }
        // No operator pricing in production. Keep signed-row parsing only for
        // legacy regression fixtures; never consult a build-time tariff.
        Vec::new()
    }
    /// Authenticate the exact operator-pinned tariff bytes before parsing any
    /// rate. Missing pins, malformed signatures, digest mismatch, wrong domain,
    /// and unsigned rows all fail closed to an empty catalog.
    fn verify_signed_catalog(
        payload: &str,
        pinned_sha256: &str,
        public_key_hex: &str,
        key_id: &str,
        signature_b64: &str,
        now: u64,
    ) -> Vec<(Provider, String, Self)> {
        let bytes = payload.as_bytes();
        if bytes.is_empty()
            || bytes.len() > MAX_CATALOG_BYTES
            || !valid_key_id(key_id)
            || signature_b64.is_empty()
            || signature_b64.len() > 128
        {
            return vec![];
        }
        let Ok(public_key) = hex::decode(public_key_hex) else {
            return vec![];
        };
        let Ok(pin) = hex::decode(pinned_sha256) else {
            return vec![];
        };
        if public_key.len() != 32
            || pin.len() != 32
            || pin.as_slice() != Sha256::digest(bytes).as_slice()
        {
            return vec![];
        }
        let mut public = [0u8; 32];
        let mut digest = [0u8; 32];
        public.copy_from_slice(&public_key);
        digest.copy_from_slice(&pin);
        let verifier = RingVerifier::configured(vec![TrustedPayload {
            domain: SignedDomain::SmartBridgeTariffV1,
            key_id: key_id.to_owned(),
            public_key: public,
            payload_sha256: digest,
        }]);
        let attestation = Attestation {
            key_id: key_id.to_owned(),
            algorithm: "Ed25519".to_owned(),
            signature: signature_b64.to_owned(),
        };
        if verifier
            .verify(SignedDomain::SmartBridgeTariffV1, bytes, &attestation)
            .is_err()
        {
            return vec![];
        }
        Self::read_catalog(payload, now)
    }
    // One exact, operator-pinned row per model. No wildcard, URL, alias,
    // ambient price feed or silently preferred duplicate. Expired rows drop out.
    pub(crate) fn read_catalog(input: &str, now: u64) -> Vec<(Provider, String, Self)> {
        let mut seen = std::collections::BTreeSet::new();
        let mut rows = Vec::new();
        for row in input
            .split([';', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let mut fields = row.split('|');
            let p = match fields.next() {
                Some("groq") => Provider::Groq,
                Some("openrouter") => Provider::Openrouter,
                Some("mistral") => Provider::Mistral,
                Some("sarvam") => Provider::Sarvam,
                _ => return vec![],
            };
            let Some(m) = fields.next() else {
                return vec![];
            };
            if !seen.insert((p, m))
                || seen.len() > 16
                || crate::smartbridge_transport::Prepared::new(p.target(), m, "validate", 1)
                    .is_err()
            {
                return vec![];
            }
            if let Some(t) = Self::parse(row, p, m, now) {
                rows.push((p, m.to_owned(), t));
            }
        }
        rows
    }
    pub fn expires(self) -> u64 {
        self.expires
    }
    pub(crate) fn parse(line: &str, provider: Provider, model: &str, now: u64) -> Option<Self> {
        let fields: Vec<_> = line.split('|').collect();
        let [p, m, i, o, b, t, e] = fields.as_slice() else {
            return None;
        };
        if provider.is_local() || *p != provider.id() || *m != model || model.is_empty() {
            return None;
        }
        let positive = |s: &str| s.parse::<u64>().ok().filter(|x| *x > 0);
        let value = Self {
            input_nano: positive(i)?,
            output_nano: positive(o)?,
            max_input: positive(b)?,
            task_micro: positive(t)?,
            expires: positive(e)?,
        };
        // Leave time for one review plus one bounded request.
        if now.checked_add(150)? >= value.expires || value.task_micro > 1_000_000_000 {
            return None;
        }
        value.maximum(4096)?;
        Some(value)
    }
    pub fn charge(self, input: u64, output: u64) -> Option<u64> {
        if input == 0 || output == 0 {
            return None;
        }
        Some(
            input
                .checked_mul(self.input_nano)?
                .checked_add(output.checked_mul(self.output_nano)?)?
                .div_ceil(1000),
        )
    }
    pub fn maximum(self, output: u32) -> Option<u64> {
        self.charge(self.max_input, u64::from(output))
    }
    pub fn within(self, input: u64, output: u64, cap: u32) -> bool {
        input <= self.max_input && output <= u64::from(cap)
    }
}
fn valid_key_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 160
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    fn signed_rows(payload: &str) -> (String, String, String, String, String) {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("test key generation");
        let key = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("test key parse");
        let public = hex::encode(key.public_key().as_ref());
        let digest = hex::encode(Sha256::digest(payload.as_bytes()));
        let id = "smartbridge-test-key-v1".to_owned();
        let signature = STANDARD.encode(key.sign(payload.as_bytes()).as_ref());
        (payload.to_owned(), digest, public, id, signature)
    }

    #[test]
    fn signed_catalog_admits_only_exact_pinned_payload_and_key_domain() {
        let payload = "openrouter|fixture-cloud|15|39|500|100|999";
        let (body, digest, public, id, signature) = signed_rows(payload);
        let rows = Tariff::verify_signed_catalog(&body, &digest, &public, &id, &signature, 100);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1, "fixture-cloud");

        let changed = format!("{body} ");
        assert!(
            Tariff::verify_signed_catalog(&changed, &digest, &public, &id, &signature, 100)
                .is_empty()
        );
        assert!(Tariff::verify_signed_catalog(
            &body,
            &"00".repeat(32),
            &public,
            &id,
            &signature,
            100
        )
        .is_empty());
        assert!(
            Tariff::verify_signed_catalog(&body, &digest, &public, "", &signature, 100).is_empty()
        );
        assert!(Tariff::verify_signed_catalog(&body, &digest, &public, &id, "", 100).is_empty());

        let public_key: [u8; 32] = hex::decode(&public).unwrap().try_into().unwrap();
        let payload_digest: [u8; 32] = hex::decode(&digest).unwrap().try_into().unwrap();
        let verifier = RingVerifier::configured(vec![TrustedPayload {
            domain: SignedDomain::SmartBridgeTariffV1,
            key_id: id.clone(),
            public_key,
            payload_sha256: payload_digest,
        }]);
        let attestation = Attestation {
            key_id: id,
            algorithm: "Ed25519".into(),
            signature,
        };
        assert!(verifier
            .verify(
                SignedDomain::SmartBridgeTariffV1,
                body.as_bytes(),
                &attestation
            )
            .is_ok());
        assert!(verifier
            .verify(
                SignedDomain::CatalogCandidateV1,
                body.as_bytes(),
                &attestation
            )
            .is_err());
    }

    #[test]
    fn signed_catalog_still_enforces_expiry_and_row_validation() {
        let expired = "openai|fixture-cloud|15|39|500|100|200";
        let (body, digest, public, id, signature) = signed_rows(expired);
        assert!(
            Tariff::verify_signed_catalog(&body, &digest, &public, &id, &signature, 100).is_empty()
        );

        let malformed = "openai|fixture-cloud|15|39|500|100|999\nunknown|model|1|1|1|1|999";
        let (body, digest, public, id, signature) = signed_rows(malformed);
        assert!(
            Tariff::verify_signed_catalog(&body, &digest, &public, &id, &signature, 100).is_empty()
        );
    }

    #[test]
    fn production_catalog_fails_closed_without_signed_operator_input() {
        // TEST_ROWS is a test-only parser fixture and cannot bypass this gate.
        assert!(Tariff::verify_signed_catalog("", "", "", "", "", 100).is_empty());
    }

    #[test]
    fn price_is_pinned_expiring_checked_and_rounded_up() {
        let line = "openrouter|fixture-cloud|15|39|500|100|999";
        let t = Tariff::parse(line, Provider::Openrouter, "fixture-cloud", 100).unwrap();
        assert_eq!(t.maximum(32), Some(9));
        assert_eq!(t.charge(1, 1), Some(1));
        assert_eq!(t.charge(u64::MAX, 1), None);
        assert_eq!(t.charge(0, 1), None);
        assert!(!t.within(501, 1, 32) && !t.within(1, 33, 32));
        assert!(Tariff::parse(line, Provider::Openrouter, "fixture-cloud", 849).is_none());
        assert!(Tariff::parse(line, Provider::Sarvam, "fixture-cloud", 1).is_none());
        assert!(Tariff::parse(line, Provider::Openrouter, "other", 1).is_none());
        assert!(Tariff::parse(
            "openrouter|fixture-cloud|1|0|999|9|2000",
            Provider::Openrouter,
            "fixture-cloud",
            1
        )
        .is_none());
    }
}
