//! Identity storage: per-identity TLS certificates and pchat seeds.
//!
//! Each identity maps to a directory under `<app_data>/identities/<label>/`
//! containing TLS certificate PEM files and a 32-byte pchat seed.

use std::path::{Path, PathBuf};

use tracing::{info, warn};

use fancy_utils::hex::{bytes_to_hex, hex_decode};

use super::settings::*;

/// Decode the base64 body of a single PEM block to DER bytes.
fn pem_to_der(pem: &[u8]) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let text = std::str::from_utf8(pem).ok()?;
    let mut body = String::new();
    let mut in_body = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("-----BEGIN") {
            in_body = true;
        } else if line.starts_with("-----END") {
            break;
        } else if in_body {
            body.push_str(line);
        }
    }
    if body.is_empty() {
        return None;
    }
    base64::engine::general_purpose::STANDARD.decode(body).ok()
}

/// Identity labels are directory names. Never let imported metadata or a link
/// bundle turn one into a path outside the identities directory.
fn valid_identity_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 64
        && label != "."
        && label != ".."
        && label.trim() == label
        && label.chars().all(|c| {
            c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.')
        })
}

fn require_identity_label(label: &str) -> Result<(), String> {
    if valid_identity_label(label) {
        Ok(())
    } else {
        Err("Invalid identity name. Use up to 64 letters, numbers, spaces, dots, hyphens or underscores.".into())
    }
}

/// Create an identity directory with owner-only permissions on Unix.
fn create_private_dir(path: &Path) -> Result<(), String> {
    std::fs::create_dir_all(path).map_err(|e| format!("Failed to create identity dir: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("Failed to secure identity directory: {e}"))?;
    }
    Ok(())
}

/// Write an identity file without exposing private keys through the process
/// umask. Existing files are tightened as well as newly-created files.
fn write_private_file(path: &Path, data: &[u8]) -> Result<(), String> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|e| format!("Failed to open identity file: {e}"))?;
    file.write_all(data).map_err(|e| format!("Failed to write identity file: {e}"))?;
    file.sync_all().map_err(|e| format!("Failed to sync identity file: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("Failed to secure identity file: {e}"))?;
    }
    Ok(())
}

/// Encapsulates all filesystem operations for identity management.
///
/// Wraps the application data directory and provides methods for
/// creating, loading, listing, exporting, and importing identities.
pub(crate) struct IdentityStore {
    app_data_dir: PathBuf,
}

impl IdentityStore {
    pub fn new(app_data_dir: PathBuf) -> Self {
        Self { app_data_dir }
    }

    /// Return the directory for a given identity label:
    /// `<app_data>/identities/<label>/`
    pub fn identity_dir(&self, label: &str) -> PathBuf {
        self.app_data_dir.join(IDENTITIES_DIR).join(label)
    }

    /// Migrate legacy storage layout to per-identity folders.
    ///
    /// Old layout:
    /// ```text
    /// {app_data}/certs/{label}.cert.pem
    /// {app_data}/certs/{label}.key.pem
    /// {app_data}/pchat/identity_seed.bin     (single global seed)
    /// ```
    ///
    /// New layout:
    /// ```text
    /// {app_data}/identities/{label}/tls.cert.pem
    /// {app_data}/identities/{label}/tls.key.pem
    /// {app_data}/identities/{label}/pchat_seed.bin
    /// ```
    /// The legacy directories are removed only once every identity in them
    /// has been copied across. A private TLS key that failed to copy is the
    /// user's only one, so a partial migration keeps the originals and
    /// retries on the next start rather than deleting what it could not
    /// reproduce.
    pub fn migrate_legacy_storage(&self) {
        let legacy_certs = self.app_data_dir.join(LEGACY_CERTS_DIR);
        if !legacy_certs.exists() {
            return;
        }

        let global_seed: Option<[u8; 32]> = std::fs::read(
            self.app_data_dir
                .join(LEGACY_PCHAT_DIR)
                .join(LEGACY_SEED_FILE),
        )
        .ok()
        .and_then(|data| <[u8; 32]>::try_from(data.as_slice()).ok());

        let entries = match std::fs::read_dir(&legacy_certs) {
            Ok(entries) => entries,
            Err(e) => {
                warn!("cannot read the legacy identity directory, keeping it: {e}");
                return;
            }
        };

        let mut all_migrated = true;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Some(label) = name.strip_suffix(".cert.pem") else {
                continue;
            };
            if !valid_identity_label(label) {
                warn!("skipping legacy identity with an unsafe label");
                all_migrated = false;
                continue;
            }
            let new_dir = self.identity_dir(label);
            if new_dir.exists() {
                continue;
            }

            match self.migrate_one_identity(&legacy_certs, &new_dir, label, global_seed) {
                Ok(()) => info!(label, "migrated legacy identity to per-identity storage"),
                Err(e) => {
                    warn!(label, "could not migrate legacy identity, keeping it: {e}");
                    // Leave nothing half-written for the next attempt to
                    // mistake for a completed migration.
                    let _ = std::fs::remove_dir_all(&new_dir);
                    all_migrated = false;
                }
            }
        }

        if !all_migrated {
            warn!("legacy identity storage kept: at least one identity did not migrate");
            return;
        }

        if let Err(e) = std::fs::remove_dir_all(&legacy_certs) {
            warn!("could not remove the legacy certificate directory: {e}");
        }
        let pchat_dir = self.app_data_dir.join(LEGACY_PCHAT_DIR);
        if pchat_dir.exists()
            && let Err(e) = std::fs::remove_dir_all(&pchat_dir)
        {
            warn!("could not remove the legacy pchat directory: {e}");
        }
    }

    /// Copy one identity's certificate, key and seed into `new_dir`.
    ///
    /// Fails on the first copy that does not go through, so the caller can
    /// tell a complete migration from a partial one.
    fn migrate_one_identity(
        &self,
        legacy_certs: &Path,
        new_dir: &Path,
        label: &str,
        global_seed: Option<[u8; 32]>,
    ) -> std::io::Result<()> {
        std::fs::create_dir_all(new_dir)?;

        let old_cert = legacy_certs.join(format!("{label}.cert.pem"));
        let old_key = legacy_certs.join(format!("{label}.key.pem"));
        let _copied = std::fs::copy(&old_cert, new_dir.join(TLS_CERT_FILE))?;
        let _copied = std::fs::copy(&old_key, new_dir.join(TLS_KEY_FILE))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(new_dir, std::fs::Permissions::from_mode(0o700))?;
            std::fs::set_permissions(new_dir.join(TLS_KEY_FILE), std::fs::Permissions::from_mode(0o600))?;
        }

        if let Some(seed) = global_seed {
            std::fs::write(new_dir.join(SEED_FILE), seed)?;
        }
        Ok(())
    }

    /// Load or generate the 32-byte identity seed for a specific identity.
    ///
    /// Stored in `<app_data>/identities/<label>/pchat_seed.bin`.
    /// If the file does not exist, a new seed is generated from the OS CSPRNG.
    pub fn load_or_generate_seed(&self, label: &str) -> Result<[u8; 32], String> {
        require_identity_label(label)?;
        let dir = self.identity_dir(label);
        create_private_dir(&dir)?;
        let seed_path = dir.join(SEED_FILE);

        if seed_path.exists() {
            let data =
                std::fs::read(&seed_path).map_err(|e| format!("Failed to read seed: {e}"))?;
            if data.len() == 32 {
                let mut seed = [0u8; 32];
                seed.copy_from_slice(&data);
                info!(label, "loaded existing pchat identity seed");
                return Ok(seed);
            }
            warn!(
                label,
                len = data.len(),
                "seed file has wrong length, regenerating"
            );
        }

        let seed: [u8; 32] = rand::random();
        create_private_dir(&dir)?;
        write_private_file(&seed_path, &seed)?;
        info!(label, "generated new pchat identity seed");
        Ok(seed)
    }

    /// Generate a self-signed TLS client certificate for an identity label.
    /// Does nothing if the cert already exists.
    pub fn generate_cert(&self, label: &str) -> Result<(), String> {
        require_identity_label(label)?;
        let dir = self.identity_dir(label);
        let cert_path = dir.join(TLS_CERT_FILE);
        if cert_path.exists() {
            return Ok(());
        }

        create_private_dir(&dir)?;

        let certified = rcgen::generate_simple_self_signed(vec![label.to_string()])
            .map_err(|e| e.to_string())?;
        let cert_pem = certified.cert.pem();
        let key_pem = certified.signing_key.serialize_pem();

        write_private_file(&cert_path, cert_pem.as_bytes())?;
        write_private_file(&dir.join(TLS_KEY_FILE), key_pem.as_bytes())?;

        info!(label, "generated new TLS client certificate");
        Ok(())
    }

    /// Load TLS client certificate PEM bytes for an identity label.
    /// Returns `(cert_pem, key_pem)` or `(None, None)` if not found.
    pub fn load_cert(&self, label: &str) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
        if !valid_identity_label(label) {
            return (None, None);
        }
        let dir = self.identity_dir(label);
        let cert = std::fs::read(dir.join(TLS_CERT_FILE)).ok();
        let key = std::fs::read(dir.join(TLS_KEY_FILE)).ok();
        (cert, key)
    }

    /// Sign `payload` with the identity's TLS client private key (the user's
    /// real Mumble key, ECDSA P-256) and return `(signature_b64,
    /// public_key_b64)`.  The signature is a fixed-length `r || s` pair and the
    /// public key is the raw uncompressed point, so the UI can verify it with
    /// `WebCrypto` and bind a document to the signer's real identity.
    pub fn sign_payload(&self, label: &str, payload: &[u8]) -> Result<(String, String), String> {
        require_identity_label(label)?;
        use base64::Engine as _;

        let (_, key) = self.load_cert(label);
        let key_pem = key.ok_or_else(|| format!("identity '{label}' has no private key"))?;
        let der = pem_to_der(&key_pem).ok_or_else(|| "invalid private key PEM".to_string())?;

        let rng = ring::rand::SystemRandom::new();
        let key_pair = ring::signature::EcdsaKeyPair::from_pkcs8(
            &ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING,
            &der,
            &rng,
        )
        .map_err(|e| format!("load signing key: {e}"))?;
        let signature = key_pair
            .sign(&rng, payload)
            .map_err(|e| format!("sign failed: {e}"))?;
        let public_key = ring::signature::KeyPair::public_key(&key_pair).as_ref();

        let b64 = base64::engine::general_purpose::STANDARD;
        Ok((b64.encode(signature.as_ref()), b64.encode(public_key)))
    }

    /// List all identity labels (subdirectories of `identities/`).
    pub fn list_labels(&self) -> Vec<String> {
        let dir = self.app_data_dir.join(IDENTITIES_DIR);
        if !dir.exists() {
            return vec![];
        }
        let mut labels = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                if valid_identity_label(&entry.file_name().to_string_lossy())
                    && entry.file_type().map(|t| t.is_dir()).unwrap_or(false)
                    && entry.path().join(TLS_CERT_FILE).exists()
                {
                    labels.push(entry.file_name().to_string_lossy().to_string());
                }
            }
        }
        labels.sort();
        labels
    }

    /// Delete an identity (TLS cert + pchat seed).
    pub fn delete(&self, label: &str) -> Result<(), String> {
        require_identity_label(label)?;
        let dir = self.identity_dir(label);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// An identity as the JSON bundle `export` writes, in memory.
    ///
    /// Also what linking a device carries across (`state::link`), which is why
    /// it exists apart from the file: a bundle written to disk on its way to
    /// another device is a private key left lying in a temp directory.
    pub fn export_bundle(
        &self,
        label: &str,
    ) -> Result<serde_json::Map<String, serde_json::Value>, String> {
        require_identity_label(label)?;
        use serde_json::{Map, Value};

        let dir = self.identity_dir(label);
        if !dir.exists() {
            return Err(format!("Identity '{label}' not found"));
        }

        let mut bundle = Map::new();
        let _ = bundle.insert("_label".to_string(), Value::String(label.to_string()));

        for name in [TLS_CERT_FILE, TLS_KEY_FILE] {
            let path = dir.join(name);
            if path.exists() {
                let text = std::fs::read_to_string(&path)
                    .map_err(|e| format!("Failed to read {name}: {e}"))?;
                let _ = bundle.insert(name.to_string(), Value::String(text));
            }
        }

        let seed_path = dir.join(SEED_FILE);
        if seed_path.exists() {
            let data =
                std::fs::read(&seed_path).map_err(|e| format!("Failed to read seed: {e}"))?;
            let hex: String = bytes_to_hex(&data);
            let _ = bundle.insert(SEED_FILE.to_string(), Value::String(hex));
        }
        Ok(bundle)
    }

    /// Export an identity to a JSON bundle at the given `dest` path.
    pub fn export(&self, label: &str, dest: &Path) -> Result<(), String> {
        let bundle = self.export_bundle(label)?;
        let json = serde_json::to_string_pretty(&serde_json::Value::Object(bundle))
            .map_err(|e| format!("Serialisation error: {e}"))?;
        write_private_file(dest, json.as_bytes())?;
        info!(label, ?dest, "exported identity");
        Ok(())
    }

    /// Import a standard Mumble PKCS#12 identity. The archive's private key
    /// stays in memory and is written only as an owner-readable PKCS#8 PEM.
    #[cfg(target_os = "macos")]
    pub fn import_pkcs12(&self, src: &Path, password: &str) -> Result<String, String> {
        use openssl::nid::Nid;
        use openssl::pkcs12::Pkcs12;
        use openssl::provider::Provider;

        if password.as_bytes().contains(&0) || password.len() > 4096 {
            return Err(
                "The PKCS#12 password contains an unsupported character or is too long".into(),
            );
        }

        let metadata = std::fs::metadata(src)
            .map_err(|e| format!("Cannot read PKCS#12 file: {e}"))?;
        if metadata.len() == 0 || metadata.len() > 4 * 1024 * 1024 {
            return Err("PKCS#12 file is empty or larger than 4 MiB".into());
        }
        let der = std::fs::read(src).map_err(|e| format!("Cannot read PKCS#12 file: {e}"))?;

        // Some certificates exported by older Mumble/OpenSSL releases use
        // RC2-based PKCS#12 encryption. OpenSSL 3 puts RC2 in the legacy
        // provider; load it only for this import operation.
        let _legacy_provider = Provider::try_load(None, "legacy", true).ok();
        let archive = Pkcs12::from_der(&der)
            .map_err(|_| "Invalid PKCS#12 file or unsupported certificate archive".to_string())?;
        let parsed = archive.parse2(password).map_err(|_| {
            "Could not unlock this identity. Check the PKCS#12 password and try again.".to_string()
        })?;
        let private_key = parsed
            .pkey
            .ok_or("PKCS#12 file does not contain a private key")?;
        let certificate = parsed
            .cert
            .ok_or("PKCS#12 file does not contain a certificate")?;
        certificate
            .check_private_key(&private_key)
            .map_err(|_| {
                "The certificate and private key in this PKCS#12 file do not match".to_string()
            })?;

        let subject_label = certificate
            .subject_name()
            .entries_by_nid(Nid::COMMONNAME)
            .find_map(|entry| entry.data().as_utf8().ok().map(|value| value.to_string()))
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "Imported Mumble Identity".to_string());
        let safe_base: String = subject_label
            .trim()
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.') {
                    c
                } else {
                    '_'
                }
            })
            .take(64)
            .collect();
        let safe_base = safe_base.trim();
        let safe_base = if valid_identity_label(safe_base) {
            safe_base
        } else {
            "Imported Mumble Identity"
        };
        let mut label = safe_base.to_string();
        let mut suffix = 2usize;
        while self.identity_dir(&label).exists() {
            let tail = format!(" ({suffix})");
            let keep = 64usize.saturating_sub(tail.len());
            let stem: String = safe_base.chars().take(keep).collect();
            label = format!("{}{}", stem.trim_end(), tail);
            suffix += 1;
        }

        let mut certificate_pem = certificate
            .to_pem()
            .map_err(|_| "Could not encode the certificate".to_string())?;
        if let Some(chain) = parsed.ca {
            for ca_cert in chain.iter() {
                certificate_pem.extend_from_slice(
                    &ca_cert
                        .to_pem()
                        .map_err(|_| "Could not encode the certificate chain".to_string())?,
                );
            }
        }
        let key_pem = private_key
            .private_key_to_pem_pkcs8()
            .map_err(|_| "Could not encode the private key".to_string())?;

        let dir = self.identity_dir(&label);
        create_private_dir(&dir)?;
        let result = (|| {
            write_private_file(&dir.join(TLS_CERT_FILE), &certificate_pem)?;
            write_private_file(&dir.join(TLS_KEY_FILE), &key_pem)?;
            Ok::<(), String>(())
        })();
        if let Err(error) = result {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(error);
        }

        info!(label, "imported Mumble PKCS#12 identity");
        Ok(label)
    }

    /// Export a stored TLS identity as a password-protected Mumble-compatible
    /// PKCS#12 archive. The caller must provide a password of at least eight characters.
    #[cfg(target_os = "macos")]
    pub fn export_pkcs12(&self, label: &str, dest: &Path, password: &str) -> Result<(), String> {
        use openssl::pkcs12::Pkcs12;
        use openssl::pkey::PKey;
        use openssl::stack::Stack;
        use openssl::x509::X509;

        require_identity_label(label)?;
        if password.len() < 8 || password.len() > 4096 || password.as_bytes().contains(&0) {
            return Err(
                "Choose a PKCS#12 password between 8 and 4096 bytes without NUL characters"
                    .into(),
            );
        }

        let dir = self.identity_dir(label);
        let cert_pem = std::fs::read(dir.join(TLS_CERT_FILE))
            .map_err(|e| format!("Failed to read certificate: {e}"))?;
        let key_pem = std::fs::read(dir.join(TLS_KEY_FILE))
            .map_err(|e| format!("Failed to read private key: {e}"))?;
        let mut certificates = X509::stack_from_pem(&cert_pem)
            .map_err(|_| "Stored TLS certificate is not valid PEM".to_string())?;
        if certificates.is_empty() {
            return Err("Stored identity contains no certificate".into());
        }

        let certificate = certificates.remove(0);
        let private_key = PKey::private_key_from_pem(&key_pem)
            .map_err(|_| "Stored TLS private key is not valid PEM".to_string())?;
        certificate
            .check_private_key(&private_key)
            .map_err(|_| "The stored certificate and private key do not match".to_string())?;

        let mut builder = Pkcs12::builder();
        builder.name(label).pkey(&private_key).cert(&certificate);
        if !certificates.is_empty() {
            let mut chain: Stack<X509> =
                Stack::new().map_err(|_| "Could not allocate certificate chain".to_string())?;
            for ca_cert in certificates {
                chain
                    .push(ca_cert)
                    .map_err(|_| "Could not add certificate chain".to_string())?;
            }
            builder.ca(chain);
        }

        let archive = builder.build2(password).map_err(|_| {
            "Could not create password-protected PKCS#12 archive".to_string()
        })?;
        let der = archive
            .to_der()
            .map_err(|_| "Could not encode PKCS#12 archive".to_string())?;
        write_private_file(dest, &der)?;
        info!(label, "exported Mumble PKCS#12 identity");
        Ok(())
    }

    /// Import an identity from a JSON bundle at `src`.
    /// Returns the label embedded in the bundle.
    pub fn import(&self, src: &Path) -> Result<String, String> {
        use serde_json::Value;

        let json =
            std::fs::read_to_string(src).map_err(|e| format!("Failed to read import file: {e}"))?;
        let bundle: serde_json::Map<String, Value> =
            serde_json::from_str(&json).map_err(|e| format!("Invalid identity file: {e}"))?;

        let label = bundle
            .get("_label")
            .and_then(Value::as_str)
            .ok_or("Missing _label in identity file")?
            .to_string();
        require_identity_label(&label)?;
        self.import_bundle(&bundle, &label)?;
        info!(label, ?src, "imported identity");
        Ok(label)
    }

    /// Write a bundle's certificate, key and seed under `label`.
    ///
    /// The label is the caller's, not the bundle's: a linked identity is
    /// stored under one that does not exist here yet, so it cannot land on
    /// this device's own.
    pub fn import_bundle(
        &self,
        bundle: &serde_json::Map<String, serde_json::Value>,
        label: &str,
    ) -> Result<(), String> {
        use serde_json::Value;

        require_identity_label(label)?;
        let cert = bundle.get(TLS_CERT_FILE).and_then(Value::as_str)
            .ok_or("Identity bundle is missing its TLS certificate")?;
        let key = bundle.get(TLS_KEY_FILE).and_then(Value::as_str)
            .ok_or("Identity bundle is missing its TLS private key")?;
        if !cert.contains("-----BEGIN CERTIFICATE-----")
            || !(key.contains("-----BEGIN PRIVATE KEY-----")
                || key.contains("-----BEGIN RSA PRIVATE KEY-----")
                || key.contains("-----BEGIN EC PRIVATE KEY-----"))
        {
            return Err("Identity bundle contains an invalid PEM certificate or private key".into());
        }

        let seed_data = if let Some(hex_str) = bundle.get(SEED_FILE).and_then(Value::as_str) {
            let data = hex_decode(hex_str).ok_or("Invalid hex for seed")?;
            if data.len() != 32 {
                return Err("Identity seed must contain exactly 32 bytes".into());
            }
            Some(data)
        } else {
            None
        };

        let dir = self.identity_dir(label);
        if dir.exists() {
            return Err("An identity with this name already exists".into());
        }
        create_private_dir(&dir)?;
        let result = (|| {
            write_private_file(&dir.join(TLS_CERT_FILE), cert.as_bytes())?;
            write_private_file(&dir.join(TLS_KEY_FILE), key.as_bytes())?;
            if let Some(seed) = seed_data.as_deref() {
                write_private_file(&dir.join(SEED_FILE), seed)?;
            }
            Ok::<(), String>(())
        })();
        if let Err(error) = result {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "unwrap is acceptable in test code")]

    use super::*;

    /// Build an app-data dir holding one legacy identity plus the global seed.
    fn legacy_layout(labels: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let certs = dir.path().join(LEGACY_CERTS_DIR);
        std::fs::create_dir_all(&certs).unwrap();
        for label in labels {
            std::fs::write(certs.join(format!("{label}.cert.pem")), b"cert").unwrap();
            std::fs::write(certs.join(format!("{label}.key.pem")), b"key").unwrap();
        }
        let pchat = dir.path().join(LEGACY_PCHAT_DIR);
        std::fs::create_dir_all(&pchat).unwrap();
        std::fs::write(pchat.join(LEGACY_SEED_FILE), [7u8; 32]).unwrap();
        dir
    }

    #[test]
    fn a_complete_migration_moves_the_files_and_clears_the_old_layout() {
        let dir = legacy_layout(&["alice"]);
        let store = IdentityStore::new(dir.path().to_path_buf());

        store.migrate_legacy_storage();

        let new_dir = store.identity_dir("alice");
        assert_eq!(std::fs::read(new_dir.join(TLS_CERT_FILE)).unwrap(), b"cert");
        assert_eq!(std::fs::read(new_dir.join(TLS_KEY_FILE)).unwrap(), b"key");
        assert_eq!(std::fs::read(new_dir.join(SEED_FILE)).unwrap(), [7u8; 32]);
        assert!(!dir.path().join(LEGACY_CERTS_DIR).exists());
        assert!(!dir.path().join(LEGACY_PCHAT_DIR).exists());
    }

    /// The legacy directory used to be deleted whether or not the copies
    /// worked, so a failed copy destroyed the only copy of a TLS key.
    #[test]
    fn a_failed_migration_keeps_the_originals() {
        let dir = legacy_layout(&["alice"]);
        // No matching `.key.pem`, so copying the key fails.
        std::fs::remove_file(dir.path().join(LEGACY_CERTS_DIR).join("alice.key.pem")).unwrap();
        let store = IdentityStore::new(dir.path().to_path_buf());

        store.migrate_legacy_storage();

        assert!(
            dir.path()
                .join(LEGACY_CERTS_DIR)
                .join("alice.cert.pem")
                .exists(),
            "the legacy certificate must survive a failed migration"
        );
        assert!(dir.path().join(LEGACY_PCHAT_DIR).exists());
        assert!(
            !store.identity_dir("alice").exists(),
            "a half-written identity must not look migrated on the next start"
        );
    }

    #[test]
    fn one_failure_does_not_delete_another_identity_s_originals() {
        let dir = legacy_layout(&["alice", "bob"]);
        std::fs::remove_file(dir.path().join(LEGACY_CERTS_DIR).join("bob.key.pem")).unwrap();
        let store = IdentityStore::new(dir.path().to_path_buf());

        store.migrate_legacy_storage();

        assert!(store.identity_dir("alice").join(TLS_KEY_FILE).exists());
        assert!(dir.path().join(LEGACY_CERTS_DIR).exists());
    }

    #[test]
    fn identity_labels_cannot_escape_the_identity_directory() {
        for invalid in ["", ".", "..", "../outside", "one/two", "one\\\\two", " trailing", "trailing ", "x\\n"] {
            assert!(!valid_identity_label(invalid), "unexpectedly accepted {invalid:?}");
        }
        for valid in ["Gaming", "Work 2", "Mumble_EU", "Friend-1", "Личный"] {
            assert!(valid_identity_label(valid), "unexpectedly rejected {valid:?}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mumble_pkcs12_round_trip_preserves_rsa_identity() {
        use openssl::asn1::Asn1Time;
        use openssl::bn::BigNum;
        use openssl::hash::MessageDigest;
        use openssl::nid::Nid;
        use openssl::pkcs12::Pkcs12;
        use openssl::pkey::PKey;
        use openssl::rsa::Rsa;
        use openssl::x509::{X509, X509NameBuilder};

        let temp = tempfile::tempdir().unwrap();
        let private_key = PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap();
        let mut name_builder = X509NameBuilder::new().unwrap();
        name_builder
            .append_entry_by_nid(Nid::COMMONNAME, "Mumble P12 Test")
            .unwrap();
        let name = name_builder.build();

        let mut certificate_builder = X509::builder().unwrap();
        certificate_builder.set_version(2).unwrap();
        let serial = BigNum::from_u32(1)
            .unwrap()
            .to_asn1_integer()
            .unwrap();
        certificate_builder.set_serial_number(&serial).unwrap();
        certificate_builder.set_subject_name(&name).unwrap();
        certificate_builder.set_issuer_name(&name).unwrap();
        certificate_builder.set_pubkey(&private_key).unwrap();
        let not_before = Asn1Time::days_from_now(0).unwrap();
        let not_after = Asn1Time::days_from_now(365).unwrap();
        certificate_builder.set_not_before(&not_before).unwrap();
        certificate_builder.set_not_after(&not_after).unwrap();
        certificate_builder
            .sign(&private_key, MessageDigest::sha256())
            .unwrap();
        let certificate = certificate_builder.build();

        let mut builder = Pkcs12::builder();
        builder
            .name("Mumble P12 Test")
            .pkey(&private_key)
            .cert(&certificate);
        let archive = builder.build2("import-pass-123").unwrap();
        let input_path = temp.path().join("mumble-input.p12");
        std::fs::write(&input_path, archive.to_der().unwrap()).unwrap();

        let store = IdentityStore::new(temp.path().to_path_buf());
        let label = store
            .import_pkcs12(&input_path, "import-pass-123")
            .unwrap();
        assert_eq!(label, "Mumble P12 Test");

        let output_path = temp.path().join("mumble-output.p12");
        store
            .export_pkcs12(&label, &output_path, "export-pass-123")
            .unwrap();
        let exported = std::fs::read(output_path).unwrap();
        let parsed = Pkcs12::from_der(&exported)
            .unwrap()
            .parse2("export-pass-123")
            .unwrap();
        let exported_key = parsed.pkey.unwrap();
        let exported_cert = parsed.cert.unwrap();
        exported_cert.check_private_key(&exported_key).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let key_mode = std::fs::metadata(store.identity_dir(&label).join(TLS_KEY_FILE))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(key_mode, 0o600);
        }
    }

    #[test]
    fn migrating_twice_is_a_no_op() {
        let dir = legacy_layout(&["alice"]);
        let store = IdentityStore::new(dir.path().to_path_buf());
        store.migrate_legacy_storage();
        store.migrate_legacy_storage();
        assert_eq!(
            std::fs::read(store.identity_dir("alice").join(TLS_KEY_FILE)).unwrap(),
            b"key"
        );
    }
}
