//! Signed GitHub Releases. Only the pinned publisher can authorize a download.
use super::*;
use reqwest::blocking::Client;
use ring::signature::{ED25519, UnparsedPublicKey};
use std::sync::Arc;

const BASE: &str = "https://github.com/ApollonGaitanos/MarkNotes/releases";
const KEY: &[u8; 32] = include_bytes!("../../packaging/release.pub");

#[derive(Debug)]
pub struct Download(tempfile::TempDir);

impl PartialEq for Download {
    fn eq(&self, other: &Self) -> bool {
        self.0.path() == other.0.path()
    }
}
impl Eq for Download {}

fn verify(
    bytes: &[u8],
    signature: &[u8],
    key: &[u8],
    current: Version,
) -> Result<Option<Manifest>> {
    UnparsedPublicKey::new(&ED25519, key)
        .verify(bytes, signature)
        .map_err(|_| "The update signature is invalid.".to_string())?;
    let m: Manifest = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let version = Version::parse(&m.version).ok_or("Invalid release version.")?;
    if m.app != APP
        || m.version != version.to_string()
        || m.file != format!("MarkNotes-{version}-x86_64.AppImage")
        || !(1..=MAX_PACKAGE).contains(&m.size)
        || m.sha256.len() != 64
        || !m.sha256.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("Invalid release manifest.".into());
    }
    Ok((version > current).then_some(m))
}

fn fetch(client: &Client, url: String, limit: u64, out: &mut impl Write) -> Result<()> {
    let response = client
        .get(url)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("GitHub update failed: {}", e.without_url()))?;
    let count = io::copy(&mut response.take(limit + 1), out).map_err(|e| e.to_string())?;
    if count > limit {
        return Err("Update download exceeds the size limit.".into());
    }
    Ok(())
}

pub fn check(current: Version) -> Result<Option<Release>> {
    let client = Client::builder()
        .https_only(true)
        .user_agent("MarkNotes")
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    let mut signature = Vec::new();
    fetch(
        &client,
        format!("{BASE}/latest/download/latest.json"),
        MAX_MANIFEST,
        &mut bytes,
    )?;
    fetch(
        &client,
        format!("{BASE}/latest/download/latest.json.sig"),
        64,
        &mut signature,
    )?;
    let Some(m) = verify(&bytes, &signature, KEY, current)? else {
        return Ok(None);
    };
    let dir = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .map_err(|e| e.to_string())?;
    let package = dir.path().join(&m.file);

    let mut file = File::create_new(&package).map_err(|e| e.to_string())?;
    fetch(
        &client,
        format!("{BASE}/download/v{}/{}", m.version, m.file),
        m.size,
        &mut file,
    )?;
    drop(file);
    let release = Release {
        version: Version::parse(&m.version).ok_or("Invalid version.")?,
        package,
        sha256: m.sha256,
        size: m.size,
        commit: m.commit,
        download: Some(Arc::new(Download(dir))),
    };
    release.copy(&mut io::sink())?;
    Ok(Some(release))
}

#[cfg(test)]
pub fn simulated(current: Version) -> Result<Option<Release>> {
    let lab = super::tests::Lab::new();
    let mut r = picked(&lab.release("99.0.0"), current)?;
    r.download = Some(Arc::new(Download(lab.dir)));
    Ok(Some(r))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    #[test]
    #[ignore = "downloads the latest published AppImage"]
    fn published_release() {
        let release = check(Version(0, 0, 0)).unwrap().unwrap();
        assert!(release.version >= Version::current());
        release.copy(&mut io::sink()).unwrap();
    }

    #[test]
    fn only_a_signed_newer_marknotes_release_can_be_downloaded() {
        let pair = Ed25519KeyPair::from_seed_unchecked(&[42; 32]).unwrap();
        let key = pair.public_key().as_ref();
        let mut m = Manifest {
            app: APP.into(),
            version: "1.2.3".into(),
            commit: String::new(),
            file: "MarkNotes-1.2.3-x86_64.AppImage".into(),
            size: 100,
            sha256: "a".repeat(64),
        };
        let bytes = serde_json::to_vec(&m).unwrap();
        let sig = pair.sign(&bytes);
        let check = |v| verify(&bytes, sig.as_ref(), key, v).unwrap();
        assert!(check(Version(1, 2, 2)).is_some());
        assert!(check(Version(1, 2, 3)).is_none());
        assert!(check(Version(2, 0, 0)).is_none());
        assert!(verify(&bytes, sig.as_ref(), KEY, Version(0, 0, 0)).is_err());
        m.file = "../other".into();
        let changed = serde_json::to_vec(&m).unwrap();
        for signature in [sig, pair.sign(&changed)] {
            assert!(verify(&changed, signature.as_ref(), key, Version(0, 0, 0)).is_err());
        }
    }
}
