//! One bounded public GET; response selection never persists untrusted text.
use crate::{http, require, Error, Result, TimeBinding, TimeFault, TimeLease, TimeObservation};
use http_body_util::Full;
use hyper::{body::Bytes, Request};
use std::time::Instant;

pub struct TimeRead {
    pub observation: TimeObservation,
    pub lease: Option<TimeLease>,
}
pub struct TimeClient {
    endpoint: http::Endpoint,
    binding: TimeBinding,
}
impl TimeClient {
    pub fn new(origin: &str) -> Result<Self> {
        Ok(Self {
            endpoint: crate::orders::endpoint(origin)?,
            binding: TimeBinding::new(origin)?,
        })
    }
    pub fn binding(&self) -> &TimeBinding {
        &self.binding
    }
    pub fn read(&self) -> Result<TimeRead> {
        let request = Request::builder()
            .method("GET")
            .uri("/time")
            .header("Host", &self.endpoint.authority)
            .header("Connection", "close")
            .header("Cache-Control", "no-cache, no-store")
            .header("Pragma", "no-cache")
            .body(Full::new(Bytes::new()))
            .map_err(|_| Error::Field("clock request"))?;
        let tls = http::tls()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| Error::Transport("clock runtime"))?;
        let sent_ns = crate::wall_time_ns()?;
        let started = Instant::now();
        let reply = runtime.block_on(http::request(&self.endpoint, &tls, request, 64));
        let received = Instant::now();
        let received_ns = crate::wall_time_ns()?;
        let elapsed_ns = u64::try_from(received.duration_since(started).as_nanos())
            .map_err(|_| Error::Field("clock elapsed overflow"))?;
        runtime.shutdown_background();
        let mut observation = TimeObservation {
            provider: self.endpoint.identity,
            sent_ns,
            received_ns,
            elapsed_ns,
            status: 0,
            length: 0,
            sha256: pm_codec::sha256(&[]),
            seconds: None,
            fault: None,
        };
        match reply {
            Ok(reply) => {
                observation.status = reply.status;
                observation.length = reply.body.len();
                observation.sha256 = pm_codec::sha256(&reply.body);
                if reply.status != 200 {
                    observation.fault = Some(TimeFault::Http);
                } else {
                    let seconds = serde_json::from_slice::<i64>(&reply.body)
                        .ok()
                        .and_then(|n| u64::try_from(n).ok())
                        .filter(|n| *n > 0);
                    observation.seconds = seconds;
                    if seconds.is_none() {
                        observation.fault = Some(TimeFault::Encoding);
                    }
                }
            }
            Err(error) => {
                observation.fault = Some(
                    if matches!(error, Error::Transport("RPC body read/bound")) {
                        TimeFault::Bound
                    } else {
                        TimeFault::Transport
                    },
                )
            }
        }
        let lease = observation
            .sample(&self.binding)?
            .ok()
            .map(|sample| TimeLease {
                sample,
                received,
                provider: self.endpoint.identity,
                window: None,
                #[cfg(test)]
                points: Default::default(),
            });
        require(observation.length <= 64, "clock projection bound")?;
        Ok(TimeRead { observation, lease })
    }
}
