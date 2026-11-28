//! A committed market Round requires its immutable, bounded public body.
use crate::{require, Error, Result};
use pm_feeds::{MarketBinding, MarketFault, MarketObservation, MarketRead, BODY_LIMIT};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

fn object(dir: &Path, observation: &MarketObservation) -> PathBuf {
    dir.join("evidence")
        .join(format!("{}.bin", hex::encode(observation.sha256)))
}
fn read(path: &Path, observation: &MarketObservation) -> Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    require(
        metadata.is_file()
            && metadata.len()
                == u64::try_from(observation.length)
                    .map_err(|_| Error::Invalid("market raw length"))?,
        "market raw file",
    )?;
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(131_073)
        .read_to_end(&mut bytes)?;
    require(
        bytes.len() <= BODY_LIMIT
            && bytes.len() == observation.length
            && pm_codec::sha256(&bytes) == observation.sha256,
        "market raw evidence mismatch",
    )?;
    Ok(bytes)
}
pub(super) fn persist(dir: &Path, generation: u64, readout: &MarketRead) -> Result<()> {
    let observation = &readout.observation;
    require(
        readout.raw.len() <= BODY_LIMIT
            && observation.length == readout.raw.len()
            && pm_codec::sha256(&readout.raw) == observation.sha256,
        "market raw acquisition mismatch",
    )?;
    if observation.status == 0 {
        return Ok(());
    }
    let folder = dir.join("evidence");
    match fs::create_dir(&folder) {
        Ok(()) => fs::File::open(dir)?.sync_all()?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    require(
        fs::symlink_metadata(&folder)?.is_dir(),
        "market raw directory",
    )?;
    // An earlier attempt can die between mkdir/rename and directory sync.
    // Reusing its verified object still has to complete the durability chain.
    fs::File::open(dir)?.sync_all()?;
    let target = object(dir, observation);
    match fs::symlink_metadata(&target) {
        Ok(_) => {
            read(&target, observation)?;
            fs::File::open(&target)?.sync_all()?;
            fs::File::open(&folder)?.sync_all()?;
            return Ok(());
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let temporary = folder.join(format!(
        ".{}-{generation}.tmp",
        hex::encode(observation.sha256)
    ));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    file.write_all(&readout.raw)?;
    file.sync_all()?;
    fs::rename(temporary, target)?;
    fs::File::open(folder)?.sync_all()?;
    Ok(())
}
pub(super) fn verify(
    dir: &Path,
    binding: &MarketBinding,
    observation: &MarketObservation,
) -> Result<()> {
    observation.validate(binding)?;
    if observation.status == 0 {
        return Ok(());
    }
    require(
        fs::symlink_metadata(dir.join("evidence"))?.is_dir(),
        "market raw directory",
    )?;
    let bytes = read(&object(dir, observation), observation)?;
    if observation.status == 200 {
        match pm_feeds::parse_market(&bytes, binding) {
            Ok(data) => require(
                observation.fault.is_none() && observation.data.as_ref() == Some(&data),
                "market normalization mismatch",
            )?,
            Err(_) => require(
                observation.fault == Some(MarketFault::Parse) && observation.data.is_none(),
                "market parse mismatch",
            )?,
        }
    }
    Ok(())
}
