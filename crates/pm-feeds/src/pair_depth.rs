//! Self-contained depth from a single paired subscription. Sequence gaps on the
//! wire invalidate the pair. Consumers may skip revisions of a complete view.
use crate::{require, BookBinding, BookTracker, Error, Result};
use pm_types::{DepthBook, Price, Qty};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PairDepth {
    pub generation: u64,
    pub sequence: u64,
    pub legs: [DepthImage; 2],
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DepthImage {
    pub binding: BookBinding,
    pub source_ms: u64,
    pub received_ns: u64,
    pub tick_pips: Option<u32>,
    pub bids: Vec<(u32, i64)>,
    pub asks: Vec<(u32, i64)>,
}

impl BookTracker {
    pub fn install_depth_image(
        &mut self,
        image: &DepthImage,
        generation: u64,
        sequence: u64,
    ) -> Result<()> {
        require(
            image.binding == self.binding
                && generation > 0
                && sequence > 0
                && (generation > self.generation()
                    || (generation == self.generation() && sequence > self.cursor()))
                && image.source_ms > 0
                && image.received_ns > 0
                && image
                    .tick_pips
                    .is_none_or(|tick| matches!(tick, 1 | 10 | 100 | 1000)),
            "paired depth identity or cursor",
        )?;
        let levels = |input: &[(u32, i64)]| -> Result<Vec<_>> {
            require(
                input.len() <= pm_types::BOOK_SIDE_LIMIT,
                "paired depth length",
            )?;
            input
                .iter()
                .map(|&(p, q)| {
                    Ok((
                        Price::new(p),
                        Qty::new(q).map_err(|_| Error::Field("paired depth size"))?,
                    ))
                })
                .collect()
        };
        let mut depth = DepthBook::default();
        depth
            .snapshot(
                image.source_ms,
                &levels(&image.bids)?,
                &levels(&image.asks)?,
            )
            .map_err(|_| Error::Field("invalid paired depth"))?;
        self.restore_depth(
            depth,
            generation,
            sequence,
            image.received_ns,
            image.tick_pips,
        );
        Ok(())
    }
}
