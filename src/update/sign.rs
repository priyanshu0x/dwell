//! Update signatures. A release carries `<exe>.sig`, a short signed
//! statement:
//!
//! ```text
//! dwell-update-v1
//! version: 0.2.0
//! size: 19154432
//! sha256: 3f5c...
//! signature: <base64 Ed25519 signature of the lines above, each ending in \n>
//! ```
//!
//! The version is inside what is signed, so an old signed exe can't be
//! passed off as a newer release. The private key never touches the repo
//! (see scripts/release.ps1); the public half is compiled in below.

use ed25519_compact::{KeyPair, PublicKey, Seed, Signature};
use std::path::Path;

const HEADER: &str = "dwell-update-v1";
const KEY_HEADER: &str = "dwell-update-signing-key-v1";

/// Public keys whose signatures this build accepts (base64, 32 bytes).
/// Empty until the owner runs `scripts/release.ps1 -Keygen` and pastes the
/// printed key here; until then updates say they are not configured.
pub const TRUSTED_KEYS: &[&str] = &["LTnYEzZqZQOVgScYE5Q4o7JHAHMDzancmkfH+24CzaI="];

pub fn trusted_keys() -> Vec<PublicKey> {
    #[allow(unused_mut)]
    let mut keys: Vec<&str> = TRUSTED_KEYS.to_vec();
    // End-to-end tests only: a throwaway key given at build time.
    #[cfg(feature = "test-hooks")]
    keys.extend(option_env!("DWELL_TEST_UPDATE_PUBKEY"));
    keys.iter().filter_map(|key| decode_base64(key).ok()).filter_map(|bytes| PublicKey::from_slice(&bytes).ok()).collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Statement {
    pub version: String,
    pub size: u64,
    pub sha256: String,
}

impl Statement {
    fn message(&self) -> String {
        format!("{HEADER}\nversion: {}\nsize: {}\nsha256: {}\n", self.version, self.size, self.sha256)
    }
}

pub fn sign(statement: &Statement, key: &KeyPair) -> String {
    let message = statement.message();
    let signature = key.sk.sign(message.as_bytes(), None);
    format!("{message}signature: {}\n", encode_base64(signature.as_ref()))
}

/// Parses a `.sig` and checks its signature against `keys`. Only says the
/// statement is genuine; the caller compares it with the file and version.
pub fn verify(text: &str, keys: &[PublicKey]) -> Result<Statement, String> {
    if keys.is_empty() {
        return Err("updates are not configured in this build (no trusted signing key)".into());
    }
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let field = |index: usize, name: &str| -> Result<String, String> {
        lines
            .get(index)
            .and_then(|line| line.strip_prefix(name))
            .and_then(|rest| rest.strip_prefix(": "))
            .map(str::to_string)
            .ok_or_else(|| format!("the signature file has no \"{name}\" on line {}", index + 1))
    };
    if lines.first() != Some(&HEADER) {
        return Err("the signature file is not a Dwell update signature".into());
    }
    let statement = Statement {
        version: field(1, "version")?,
        size: field(2, "size")?.parse().map_err(|_| "the signature file's size is not a number".to_string())?,
        sha256: field(3, "sha256")?.to_ascii_lowercase(),
    };
    if statement.sha256.len() != 64 || !statement.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("the signature file's sha256 is malformed".into());
    }
    let signature = decode_base64(&field(4, "signature")?).ok().and_then(|bytes| Signature::from_slice(&bytes).ok()).ok_or("the signature is malformed")?;
    if lines.iter().skip(5).any(|line| !line.is_empty()) {
        return Err("the signature file has extra lines".into());
    }
    let message = statement.message();
    if keys.iter().any(|key| key.verify(message.as_bytes(), &signature).is_ok()) {
        Ok(statement)
    } else {
        Err("the signature doesn't match any key this build trusts".into())
    }
}

#[cfg(windows)]
fn random_seed(seed: &mut [u8; 32]) -> Result<(), String> {
    let status = unsafe {
        use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
        BCryptGenRandom(std::ptr::null_mut(), seed.as_mut_ptr(), seed.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG)
    };
    if status < 0 {
        return Err(format!("no random numbers from Windows (0x{status:08x})"));
    }
    Ok(())
}

#[cfg(not(windows))]
fn random_seed(seed: &mut [u8; 32]) -> Result<(), String> {
    use std::io::Read;
    // The kernel's generator; it never blocks once the system has booted.
    std::fs::File::open("/dev/urandom").and_then(|mut file| file.read_exact(seed)).map_err(|error| format!("no random numbers from /dev/urandom: {error}"))
}

/// A new key pair from the system's RNG: (private key file text, public key).
pub fn keygen() -> Result<(String, String), String> {
    let mut seed = [0u8; 32];
    random_seed(&mut seed)?;
    let pair = KeyPair::from_seed(Seed::new(seed));
    let private = format!("{KEY_HEADER}\n{}\n", encode_base64(&seed));
    seed.fill(0);
    Ok((private, encode_base64(pair.pk.as_ref())))
}

pub fn read_key(text: &str) -> Result<KeyPair, String> {
    let mut lines = text.lines().map(str::trim);
    if lines.next() != Some(KEY_HEADER) {
        return Err("not a Dwell signing key file".into());
    }
    let seed = lines.next().and_then(|line| decode_base64(line).ok()).filter(|bytes| bytes.len() == 32).ok_or("the key file is malformed")?;
    let seed: [u8; 32] = seed.try_into().map_err(|_| "the key file is malformed")?;
    Ok(KeyPair::from_seed(Seed::new(seed)))
}

pub fn public_key_text(pair: &KeyPair) -> String {
    encode_base64(pair.pk.as_ref())
}

/// (size, lowercase hex SHA-256) of a file.
pub fn digest_file(path: &Path) -> Result<(u64, String), String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|error| format!("couldn't read {}: {error}", path.display()))?;
    let mut hasher = crate::custom::fingerprint::Sha256::new()?;
    let mut buffer = vec![0u8; 256 * 1024];
    let mut size = 0u64;
    loop {
        let read = file.read(&mut buffer).map_err(|error| format!("couldn't read {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        size += read as u64;
        hasher.update(&buffer[..read])?;
    }
    Ok((size, hasher.finish()?))
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode_base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for index in 0..4 {
            if index <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * index) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub fn decode_base64(text: &str) -> Result<Vec<u8>, ()> {
    let text = text.trim().trim_end_matches('=');
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut buffer, mut bits) = (0u32, 0);
    for c in text.bytes() {
        let value = ALPHABET.iter().position(|&a| a == c).ok_or(())? as u32;
        buffer = buffer << 6 | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits & 0xff) as u8);
        }
    }
    if bits >= 6 {
        return Err(());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(byte: u8) -> KeyPair {
        KeyPair::from_seed(Seed::new([byte; 32]))
    }

    fn statement() -> Statement {
        Statement { version: "0.2.0".into(), size: 42, sha256: "ab".repeat(32) }
    }

    #[test]
    fn a_signed_statement_verifies_with_its_key_only() {
        let key = pair(7);
        let text = sign(&statement(), &key);
        assert_eq!(verify(&text, &[key.pk]).unwrap(), statement());
        assert!(verify(&text, &[pair(8).pk]).unwrap_err().contains("doesn't match"));
        assert!(verify(&text, &[pair(8).pk, key.pk]).is_ok(), "any trusted key will do");
        assert!(verify(&text, &[]).unwrap_err().contains("not configured"));
    }

    #[test]
    fn any_change_to_the_statement_breaks_it() {
        let key = pair(7);
        let text = sign(&statement(), &key);
        for (from, to) in [("0.2.0", "0.3.0"), ("size: 42", "size: 43"), ("sha256: ab", "sha256: ac")] {
            assert!(verify(&text.replacen(from, to, 1), &[key.pk]).is_err(), "{from}");
        }
        assert!(verify(&format!("{text}extra\n"), &[key.pk]).is_err());
        assert!(verify("hello", &[key.pk]).is_err());
    }

    #[test]
    fn keys_round_trip_through_their_files() {
        let (private, public) = keygen().unwrap();
        let pair = read_key(&private).unwrap();
        assert_eq!(public_key_text(&pair), public);
        assert_ne!(keygen().unwrap().1, public);
        let text = sign(&statement(), &pair);
        let key = PublicKey::from_slice(&decode_base64(&public).unwrap()).unwrap();
        assert!(verify(&text, &[key]).is_ok());
    }

    #[test]
    fn base64_matches_the_standard() {
        for (raw, coded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(encode_base64(raw.as_bytes()), coded);
            assert_eq!(decode_base64(coded).unwrap(), raw.as_bytes());
        }
        assert!(decode_base64("Zm9v!").is_err());
    }
}
