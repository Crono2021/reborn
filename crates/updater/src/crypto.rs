//! Ed25519 release signing and verification using `ring`.
//!
//! Every signature binds `(target, version, sha256_bytes)` with a domain
//! separator so a valid signature for one platform or older version can never
//! be replayed for another.

use ring::rand::SystemRandom;
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};

const DOMAIN: &[u8] = b"reborn-release-v1\0";
const DOMAIN_ARCHIVE: &[u8] = b"reborn-release-archive-v1\0";

/// Public key pair encoded in lowercase hex (32-byte pubkey, PKCS#8 v2 privkey).
#[derive(Debug, Clone)]
pub struct GeneratedKeypair {
    pub public_key_hex: String,
    pub private_key_pkcs8_hex: String,
}

/// Generates a fresh Ed25519 keypair for release signing.
pub fn generate_keypair() -> Result<GeneratedKeypair, String> {
    let rng = SystemRandom::new();
    let doc = Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| "Ed25519 keygen failed")?;
    let pair = Ed25519KeyPair::from_pkcs8(doc.as_ref()).map_err(|_| "invalid generated pkcs8")?;
    Ok(GeneratedKeypair {
        public_key_hex: data_encoding::HEXLOWER.encode(pair.public_key().as_ref()),
        private_key_pkcs8_hex: data_encoding::HEXLOWER.encode(doc.as_ref()),
    })
}

fn signing_message(target: &str, version: &str, sha256_bytes: &[u8]) -> Vec<u8> {
    let mut msg =
        Vec::with_capacity(DOMAIN.len() + target.len() + version.len() + sha256_bytes.len() + 2);
    msg.extend_from_slice(DOMAIN);
    msg.extend_from_slice(target.as_bytes());
    msg.push(0);
    msg.extend_from_slice(version.as_bytes());
    msg.push(0);
    msg.extend_from_slice(sha256_bytes);
    msg
}

fn archive_signing_message(
    target: &str,
    version: &str,
    member: &str,
    sha256_bytes: &[u8],
) -> Vec<u8> {
    let mut msg = Vec::with_capacity(
        DOMAIN_ARCHIVE.len() + target.len() + version.len() + member.len() + sha256_bytes.len() + 3,
    );
    msg.extend_from_slice(DOMAIN_ARCHIVE);
    msg.extend_from_slice(target.as_bytes());
    msg.push(0);
    msg.extend_from_slice(version.as_bytes());
    msg.push(0);
    msg.extend_from_slice(member.as_bytes());
    msg.push(0);
    msg.extend_from_slice(sha256_bytes);
    msg
}

fn sign_message(private_key_pkcs8_hex: &str, msg: &[u8]) -> Result<String, String> {
    let pkcs8 = data_encoding::HEXLOWER_PERMISSIVE
        .decode(private_key_pkcs8_hex.trim().as_bytes())
        .map_err(|_| "invalid private key hex")?;
    let pair = Ed25519KeyPair::from_pkcs8(&pkcs8).map_err(|_| "invalid Ed25519 PKCS#8 key")?;
    let sig = pair.sign(msg);
    Ok(data_encoding::HEXLOWER.encode(sig.as_ref()))
}

fn decode_sha256(sha256_hex: &str) -> Result<Vec<u8>, String> {
    let sha_bytes = data_encoding::HEXLOWER_PERMISSIVE
        .decode(sha256_hex.trim().as_bytes())
        .map_err(|_| "invalid sha256 hex")?;
    if sha_bytes.len() != 32 {
        return Err("sha256 must be 32 bytes".into());
    }
    Ok(sha_bytes)
}

fn verify_message(public_key_hex: &str, msg: &[u8], signature_hex: &str) -> Result<(), String> {
    let pub_bytes = data_encoding::HEXLOWER_PERMISSIVE
        .decode(public_key_hex.trim().as_bytes())
        .map_err(|_| "invalid public key hex")?;
    if pub_bytes.len() != 32 {
        return Err("public key must be 32 bytes".into());
    }
    let sig_bytes = data_encoding::HEXLOWER_PERMISSIVE
        .decode(signature_hex.trim().as_bytes())
        .map_err(|_| "invalid signature hex")?;
    if sig_bytes.len() != 64 {
        return Err("signature must be 64 bytes".into());
    }
    let key = UnparsedPublicKey::new(&ED25519, &pub_bytes);
    key.verify(msg, &sig_bytes)
        .map_err(|_| "Ed25519 signature verification failed".to_string())
}

/// Signs `(target, version, sha256_hex)` with a hex-encoded PKCS#8 Ed25519 key.
/// Returns the lowercase-hex 64-byte signature.
pub fn sign_artifact(
    private_key_pkcs8_hex: &str,
    target: &str,
    version: &str,
    sha256_hex: &str,
) -> Result<String, String> {
    let sha_bytes = decode_sha256(sha256_hex)?;
    let msg = signing_message(target, version, &sha_bytes);
    sign_message(private_key_pkcs8_hex, &msg)
}

/// Signs `(target, version, member, sha256_hex)` under a dedicated archive
/// domain so archive signatures cannot be replayed as direct-binary signatures
/// against older updaters, and `member` is cryptographically bound.
pub fn sign_archive_artifact(
    private_key_pkcs8_hex: &str,
    target: &str,
    version: &str,
    member: &str,
    sha256_hex: &str,
) -> Result<String, String> {
    let sha_bytes = decode_sha256(sha256_hex)?;
    let msg = archive_signing_message(target, version, member, &sha_bytes);
    sign_message(private_key_pkcs8_hex, &msg)
}

/// Verifies a hex-encoded Ed25519 signature for `(target, version, sha256_hex)`.
pub fn verify_artifact(
    public_key_hex: &str,
    target: &str,
    version: &str,
    sha256_hex: &str,
    signature_hex: &str,
) -> Result<(), String> {
    let sha_bytes = decode_sha256(sha256_hex)?;
    let msg = signing_message(target, version, &sha_bytes);
    verify_message(public_key_hex, &msg, signature_hex)
}

/// Verifies a hex-encoded Ed25519 signature for an archive artifact
/// `(target, version, member, sha256_hex)`.
pub fn verify_archive_artifact(
    public_key_hex: &str,
    target: &str,
    version: &str,
    member: &str,
    sha256_hex: &str,
    signature_hex: &str,
) -> Result<(), String> {
    let sha_bytes = decode_sha256(sha256_hex)?;
    let msg = archive_signing_message(target, version, member, &sha_bytes);
    verify_message(public_key_hex, &msg, signature_hex)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_and_verify_round_trip_and_rejects_tampering() {
        let kp = generate_keypair().unwrap();
        let sha = "ab".repeat(32);
        let sig = sign_artifact(
            &kp.private_key_pkcs8_hex,
            "linux-x86_64-cli",
            "0.1.15",
            &sha,
        )
        .unwrap();
        verify_artifact(&kp.public_key_hex, "linux-x86_64-cli", "0.1.15", &sha, &sig).unwrap();
        // Wrong target
        assert!(
            verify_artifact(
                &kp.public_key_hex,
                "windows-x86_64-cli",
                "0.1.15",
                &sha,
                &sig
            )
            .is_err()
        );
        // Wrong version (downgrade protection)
        assert!(
            verify_artifact(&kp.public_key_hex, "linux-x86_64-cli", "0.1.14", &sha, &sig).is_err()
        );
        // Wrong hash
        assert!(
            verify_artifact(
                &kp.public_key_hex,
                "linux-x86_64-cli",
                "0.1.15",
                &"cd".repeat(32),
                &sig
            )
            .is_err()
        );
        // Archive signatures are domain-separated and bind `member`
        let arch_sig = sign_archive_artifact(
            &kp.private_key_pkcs8_hex,
            "linux-x86_64-cli",
            "0.1.18",
            "reborn",
            &sha,
        )
        .unwrap();
        verify_archive_artifact(
            &kp.public_key_hex,
            "linux-x86_64-cli",
            "0.1.18",
            "reborn",
            &sha,
            &arch_sig,
        )
        .unwrap();
        // Cannot replay an archive signature as a direct binary signature
        assert!(
            verify_artifact(
                &kp.public_key_hex,
                "linux-x86_64-cli",
                "0.1.18",
                &sha,
                &arch_sig
            )
            .is_err()
        );
        // Cannot swap member name
        assert!(
            verify_archive_artifact(
                &kp.public_key_hex,
                "linux-x86_64-cli",
                "0.1.18",
                "reborn-coordinator",
                &sha,
                &arch_sig
            )
            .is_err()
        );
    }
}
