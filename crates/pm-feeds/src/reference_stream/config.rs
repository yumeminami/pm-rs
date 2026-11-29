//! Private reference credential loading and encoding.
use crate::{require, Error, Result, AUTH_RID};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// Intentionally neither Debug, Clone nor Serialize. Owned secret buffers zeroize
/// on drop; WebSocket/TLS internal copies cannot be promised to do so.
pub struct ReferenceCredentials {
    api_key: Zeroizing<String>,
    secret: Zeroizing<String>,
    passphrase: Zeroizing<String>,
    chainlink_api_key: Zeroizing<String>,
}
impl ReferenceCredentials {
    /// Read a bounded, private regular file owned by the supplied service UID.
    /// Paths and underlying I/O messages never enter the returned error text.
    #[cfg(unix)]
    pub fn from_private_file(path: &std::path::Path, uid: u32) -> Result<Self> {
        use std::{fs, io::Read, os::unix::fs::MetadataExt};
        let io = |_| Error::Transport("reference credential file I/O");
        let before = fs::symlink_metadata(path).map_err(io)?;
        let private = |m: &fs::Metadata| {
            m.file_type().is_file() && m.uid() == uid && m.mode() & 0o077 == 0 && m.len() <= 4096
        };
        require(private(&before), "reference private credential file")?;
        let file = fs::File::open(path).map_err(io)?;
        let after = file.metadata().map_err(io)?;
        require(
            private(&after) && before.dev() == after.dev() && before.ino() == after.ino(),
            "reference credential file changed",
        )?;
        let mut bytes = Zeroizing::new(Vec::new());
        file.take(4097).read_to_end(&mut bytes).map_err(io)?;
        Self::from_json(&bytes)
    }
    pub fn from_json(bytes: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Borrowed<'a> {
            api_key: &'a str,
            secret: &'a str,
            passphrase: &'a str,
            chainlink_api_key: &'a str,
        }
        require(bytes.len() <= 4096, "reference credentials bound")?;
        let v: Borrowed<'_> = serde_json::from_slice(bytes)
            .map_err(|_| Error::Field("reference credentials schema"))?;
        for s in [v.api_key, v.secret, v.passphrase, v.chainlink_api_key] {
            require(
                !s.is_empty() && s.len() <= 512 && s.bytes().all(|b| b.is_ascii_graphic()),
                "reference credentials fields",
            )?;
        }
        Ok(Self {
            api_key: Zeroizing::new(v.api_key.to_owned()),
            secret: Zeroizing::new(v.secret.to_owned()),
            passphrase: Zeroizing::new(v.passphrase.to_owned()),
            chainlink_api_key: Zeroizing::new(v.chainlink_api_key.to_owned()),
        })
    }
    pub(super) fn auth(&self) -> Result<Zeroizing<String>> {
        #[derive(Serialize)]
        struct Auth<'a> {
            #[serde(rename = "apiKey")]
            api_key: &'a str,
            secret: &'a str,
            passphrase: &'a str,
        }
        #[derive(Serialize)]
        struct Frame<'a> {
            op: &'a str,
            rid: &'a str,
            auth: Auth<'a>,
            chainlink_api_key: &'a str,
        }
        serde_json::to_string(&Frame {
            op: "auth",
            rid: AUTH_RID,
            auth: Auth {
                api_key: &self.api_key,
                secret: &self.secret,
                passphrase: &self.passphrase,
            },
            chainlink_api_key: &self.chainlink_api_key,
        })
        .map(Zeroizing::new)
        .map_err(|_| Error::Field("reference auth encoding"))
    }
}
