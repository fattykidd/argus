//! The certificate, and the token that proves a caller is a paired Remote.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

pub struct Secrets {
    pub certificate: PathBuf,
    pub key: PathBuf,
    /// Only the hash of the token is kept, so a stolen file is no use to anyone.
    token_hash: String,
}

impl Secrets {
    /// Make new secrets in `dir`. Returns the token and the certificate's fingerprint.
    pub fn create(dir: &Path) -> Result<(String, String)> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|e| anyhow!("no random numbers: {e}"))?;
        let token = hex(&bytes);

        let certificate = rcgen::generate_simple_self_signed(vec!["briareos-agent".to_owned()])?;
        write_private(&dir.join("certificate.pem"), &certificate.cert.pem())?;
        write_private(&dir.join("key.pem"), &certificate.signing_key.serialize_pem())?;
        write_private(&dir.join("token.sha256"), &hash(&token))?;

        Ok((token, hex(&Sha256::digest(certificate.cert.der()))))
    }

    pub fn load(dir: &Path) -> Result<Self> {
        let token_hash = fs::read_to_string(dir.join("token.sha256"))
            .context("no token yet: run `briareos-agent setup` first")?;
        Ok(Self {
            certificate: dir.join("certificate.pem"),
            key: dir.join("key.pem"),
            token_hash,
        })
    }

    /// Check a token without giving away, through timing, how much of it was right.
    pub fn accepts(&self, token: &str) -> bool {
        hash(token).as_bytes().ct_eq(self.token_hash.as_bytes()).into()
    }
}

fn hash(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Write a file that only its owner can read.
pub fn write_private(path: &Path, text: &str) -> Result<()> {
    if path.exists() {
        fs::remove_file(path)?;
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("can't write {}", path.display()))?;
    file.write_all(text.as_bytes())?;
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// Secrets in a new temporary folder, with the token that opens them.
    pub fn temporary(name: &str) -> (Secrets, String) {
        let dir = std::env::temp_dir().join(format!("briareos-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (token, _) = Secrets::create(&dir).unwrap();
        (Secrets::load(&dir).unwrap(), token)
    }

    #[test]
    fn accepts_only_the_right_token() {
        let (secrets, token) = temporary("token");
        assert!(secrets.accepts(&token));
        assert!(!secrets.accepts(""));
        assert!(!secrets.accepts(&token[1..]));
    }

    #[test]
    fn only_the_owner_can_read_the_key() {
        let (secrets, _) = temporary("mode");
        let mode = fs::metadata(&secrets.key).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
