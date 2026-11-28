//! One public read produces bounded raw bytes and a selected observation.
use crate::{http, parse_market, Error, MarketBinding, MarketFault, MarketObservation, Result};

pub struct MarketRead {
    pub observation: MarketObservation,
    pub raw: Vec<u8>,
}
pub struct MarketClient {
    endpoint: http::Endpoint,
    binding: MarketBinding,
}
impl MarketClient {
    pub fn new(binding: MarketBinding) -> Result<Self> {
        binding.validate()?;
        Ok(Self {
            endpoint: http::Endpoint::parse(&binding.origin)?,
            binding,
        })
    }
    pub fn binding(&self) -> &MarketBinding {
        &self.binding
    }
    pub fn read(&self) -> Result<MarketRead> {
        let mut observation = MarketObservation {
            status: 0,
            length: 0,
            sha256: pm_codec::sha256(&[]),
            data: None,
            fault: None,
        };
        let raw = match http::fetch(&self.endpoint, &self.binding.market_id) {
            Ok(reply) => {
                observation.status = reply.status;
                observation.length = reply.body.len();
                observation.sha256 = pm_codec::sha256(&reply.body);
                if reply.status != 200 {
                    observation.fault = Some(MarketFault::Http);
                } else {
                    match parse_market(&reply.body, &self.binding) {
                        Ok(data) => observation.data = Some(data),
                        Err(_) => observation.fault = Some(MarketFault::Parse),
                    }
                }
                reply.body
            }
            Err(error) => {
                observation.fault = Some(if matches!(error, Error::Transport("body bound/read")) {
                    MarketFault::Bound
                } else {
                    MarketFault::Transport
                });
                Vec::new()
            }
        };
        observation.validate(&self.binding)?;
        Ok(MarketRead { observation, raw })
    }
}
