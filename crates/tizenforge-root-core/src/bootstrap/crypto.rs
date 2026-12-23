use crate::bootstrap::{Result, crypto_error};
use rand_core::OsRng;
use rsa::pkcs1v15::SigningKey as RsaSigningKey;
use rsa::pkcs8::{DecodePrivateKey, EncodePrivateKey, EncodePublicKey, LineEnding};
use rsa::signature::{SignatureEncoding, Signer as _};
use rsa::{RsaPrivateKey, RsaPublicKey};
use sha2::Sha256;

const RSA_KEY_BITS: usize = 2048;

/// An RSA-2048 signing key with its PKCS#8 private key and SPKI public key in PEM.
pub struct RsaSigner {
    signing: RsaSigningKey<Sha256>,
    public_pem: Vec<u8>,
    private_pem: Vec<u8>,
}

impl RsaSigner {
    /// Generates a new RSA-2048 signing key.
    pub fn generate() -> Result<RsaSigner> {
        let private = RsaPrivateKey::new(&mut OsRng, RSA_KEY_BITS)
            .map_err(|error| crypto_error(format!("rsa keygen: {error}")))?;
        RsaSigner::from_private(private)
    }

    /// Reads an RSA signing key from a PKCS#8 PEM document.
    pub fn from_pkcs8_pem(pem: &[u8]) -> Result<RsaSigner> {
        let text =
            std::str::from_utf8(pem).map_err(|_| crypto_error("rsa private key is not UTF-8"))?;
        let private = RsaPrivateKey::from_pkcs8_pem(text)
            .map_err(|error| crypto_error(format!("rsa private key: {error}")))?;
        RsaSigner::from_private(private)
    }

    fn from_private(private: RsaPrivateKey) -> Result<RsaSigner> {
        let private_pem = private
            .to_pkcs8_pem(LineEnding::LF)
            .map_err(|error| crypto_error(format!("rsa private key: {error}")))?;
        let public = RsaPublicKey::from(&private);
        let public_pem = public
            .to_public_key_pem(LineEnding::LF)
            .map_err(|error| crypto_error(format!("rsa public key: {error}")))?;
        Ok(RsaSigner {
            signing: RsaSigningKey::new(private),
            public_pem: public_pem.into_bytes(),
            private_pem: private_pem.as_bytes().to_vec(),
        })
    }

    /// The PKCS#8 private key in PEM.
    pub fn to_pkcs8_pem(&self) -> Vec<u8> {
        self.private_pem.clone()
    }

    /// The SPKI public key in PEM.
    pub fn public_pem(&self) -> &[u8] {
        &self.public_pem
    }

    /// Signs `data` with RSA PKCS#1 v1.5 and SHA-256, as `crypto.sign('RSA-SHA256')`.
    pub fn sign(&self, data: &[u8]) -> Result<Vec<u8>> {
        let signature = self
            .signing
            .try_sign(data)
            .map_err(|error| crypto_error(format!("rsa sign: {error}")))?;
        Ok(signature.to_bytes().to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsa::pkcs1v15::{Signature, VerifyingKey};
    use rsa::pkcs8::DecodePublicKey;
    use rsa::signature::Verifier;

    // One generated key for all tests, because a 2048-bit key takes long to make in a debug build.
    fn signer() -> &'static RsaSigner {
        static SIGNER: std::sync::OnceLock<RsaSigner> = std::sync::OnceLock::new();
        SIGNER.get_or_init(|| RsaSigner::generate().unwrap())
    }

    fn public_key(signer: &RsaSigner) -> RsaPublicKey {
        RsaPublicKey::from_public_key_pem(std::str::from_utf8(signer.public_pem()).unwrap())
            .unwrap()
    }

    #[test]
    fn rsa_signs_with_pkcs1v15_sha256() {
        let signer = signer();
        let public = public_key(signer);
        assert!(
            std::str::from_utf8(signer.public_pem())
                .unwrap()
                .starts_with("-----BEGIN PUBLIC KEY-----")
        );
        let signature = signer.sign(b"launch archive").unwrap();
        assert_eq!(signature.len(), 256);
        let verifying = VerifyingKey::<Sha256>::new(public);
        let parsed = Signature::try_from(signature.as_slice()).unwrap();
        verifying.verify(b"launch archive", &parsed).unwrap();
        assert!(verifying.verify(b"another archive", &parsed).is_err());
    }

    #[test]
    fn a_signer_round_trips_through_pkcs8_pem() {
        let signer = signer();
        let pem = signer.to_pkcs8_pem();
        let restored = RsaSigner::from_pkcs8_pem(&pem).unwrap();
        assert_eq!(restored.public_pem(), signer.public_pem());
        let signature = restored.sign(b"archive").unwrap();
        let verifying = VerifyingKey::<Sha256>::new(public_key(signer));
        verifying
            .verify(
                b"archive",
                &Signature::try_from(signature.as_slice()).unwrap(),
            )
            .unwrap();
        assert!(RsaSigner::from_pkcs8_pem(b"bad").is_err());
    }
}
