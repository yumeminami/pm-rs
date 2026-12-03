//! Account-bound routing. The real placement gate is closed until live evidence
//! and balance/authorization checks exist; there is no configuration bypass.
use crate::{
    model::{Account, Opening},
    network::{self, Reply},
    require, Error, Result,
};
use pm_venue::{ClobClient, Exchange, Operation, RequestBinding};
use serde::Deserialize;
use std::{fs, io::Read, net::SocketAddr, path::Path};

#[derive(Clone, Copy)]
pub enum Transport<'a> {
    Mock(SocketAddr),
    Authenticated(&'a ClobClient),
}
impl Transport<'_> {
    pub fn validate(&self, opening: &Opening) -> Result<()> {
        match self {
            Self::Mock(_) => require(
                opening.version < 4,
                "authenticated account requires CLOB commands",
            ),
            Self::Authenticated(client) => require(
                opening.clob.as_ref() == Some(client.binding())
                    && opening
                        .identity
                        .is_some_and(|i| i.signer == client.credentials().address()),
                "CLOB account binding mismatch",
            ),
        }
    }
    pub fn owner(&self) -> &str {
        match self {
            Self::Mock(_) => crate::wire::OWNER,
            Self::Authenticated(c) => c.credentials().owner(),
        }
    }
    pub fn placement_gate(&self) -> Result<()> {
        require(
            matches!(self, Self::Mock(_))
                || matches!(self, Self::Authenticated(c) if c.is_loopback()),
            "production placements held: live qualification incomplete",
        )
    }
    pub fn get(&self, id: u64, hash: [u8; 32], timestamp: u64) -> Result<Reply> {
        match self {
            Self::Mock(addr) => network::request(
                *addr,
                "GET",
                &format!("/data/order/0x{}", hex::encode(hash)),
                id,
                Vec::new(),
            ),
            Self::Authenticated(client) => Ok(reply(id, client.get(hash, timestamp)?)),
        }
    }
}
pub fn timestamp() -> Result<u64> {
    Ok(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| Error::Invalid("authentication clock"))?
        .as_secs())
}
pub fn reply(id: u64, exchange: Exchange) -> Reply {
    Reply {
        id,
        method: exchange.evidence.operation.method().into(),
        status: exchange.status,
        body: exchange.body,
        error: exchange.error.map(String::from),
        auth: Some(exchange.evidence),
    }
}
pub fn validate_reply(account: &Account, reply: &Reply) -> Result<()> {
    let order = account
        .execution
        .orders()
        .get(&reply.id)
        .ok_or(Error::Invalid("reply without order"))?;
    match (&account.opening.clob, &reply.auth) {
        (None, None) => Ok(()),
        (Some(binding), Some(auth)) => {
            require(
                auth.operation.method() == reply.method,
                "authenticated operation mismatch",
            )?;
            let empty = RequestBinding::new(0, &[]);
            let request = match auth.operation {
                Operation::Post => order.prepared_request.as_ref(),
                Operation::Delete => order.cancel_request.as_ref(),
                Operation::Get => Some(&empty),
            }
            .ok_or(Error::Invalid("authenticated reply without request"))?;
            auth.validate(binding, &order.hash, request)?;
            require(
                (auth.class == "projected") != reply.body.is_empty()
                    && (reply.status == 0) == (auth.class == "transport"),
                "authenticated response projection",
            )
        }
        _ => Err(Error::Invalid("authenticated/legacy reply mismatch")),
    }
}
pub fn client(path: &Path) -> Result<ClobClient> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Config {
        endpoint: String,
        credentials_file: String,
    }
    let config: Config = serde_json::from_slice(&crate::engine::read_input(path)?)?;
    let credential = path
        .parent()
        .unwrap_or(Path::new("."))
        .join(config.credentials_file);
    Ok(ClobClient::new(
        &config.endpoint,
        read_credentials(&credential)?,
    )?)
}

pub(crate) fn read_credentials(credential: &Path) -> Result<pm_venue::ApiCredentials> {
    require(
        fs::symlink_metadata(credential)?.is_file(),
        "credential must be a regular file",
    )?;
    let file = fs::File::open(credential)?;
    let metadata = file.metadata()?;
    require(metadata.is_file(), "credential must be a regular file")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        require(
            metadata.permissions().mode() & 0o077 == 0,
            "credential file must be private (0600)",
        )?;
    }
    let mut bytes = zeroize::Zeroizing::new([0u8; 4097]);
    let mut used = 0usize;
    loop {
        let tail = bytes
            .get_mut(used..)
            .ok_or(Error::Invalid("credential bound"))?;
        require(!tail.is_empty(), "credential bound")?;
        let n = (&file).read(tail)?;
        if n == 0 {
            break;
        }
        used = used
            .checked_add(n)
            .ok_or(Error::Invalid("credential bound"))?;
    }
    Ok(pm_venue::ApiCredentials::from_json(
        bytes
            .get(..used)
            .ok_or(Error::Invalid("credential bound"))?,
    )?)
}
