//! Read slug-bound public market metadata and the HTTP clock at the Gamma edge.
use crate::{http, parse, require, Error, LifecycleRequest, MarketData, Result, BODY_LIMIT};
use serde::Deserialize;
use serde_json::value::RawValue;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fee {
    pub rate_ppm: u32,
    pub exponent: u32,
    pub taker_only: bool,
    pub rebate_rate_ppm: u32,
}

pub struct WindowMetadata {
    pub market: MarketData,
    pub fee: Option<Fee>,
    pub strike_micros: Option<i64>,
    pub final_price_micros: Option<i64>,
    pub description: String,
    pub resolution_source: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MarketFields {
    #[serde(default)]
    description: String,
    #[serde(default)]
    resolution_source: String,
    fee_schedule: Option<FeeFields>,
    #[serde(default)]
    events: Vec<EventFields>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FeeFields {
    rate: Box<RawValue>,
    exponent: u32,
    taker_only: bool,
    rebate_rate: Box<RawValue>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EventFields {
    slug: String,
    event_metadata: Option<Prices>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Prices {
    price_to_beat: Option<Box<RawValue>>,
    final_price: Option<Box<RawValue>>,
}

fn micros(raw: Option<&RawValue>) -> Result<Option<i64>> {
    raw.map(|raw| {
        crate::reference_micros(&parse::decimal(raw)?)
            .map_err(|_| Error::Field("window reference price"))
    })
    .transpose()
}

pub fn decode(body: &[u8], origin: &str, slug: &str) -> Result<WindowMetadata> {
    let market = crate::discover_market(body, origin, slug)?;
    let fields: MarketFields =
        serde_json::from_slice(body).map_err(|_| Error::Field("window metadata JSON"))?;
    let mut matching = fields.events.into_iter().filter(|event| event.slug == slug);
    let metadata = matching.next().and_then(|event| event.event_metadata);
    require(matching.next().is_none(), "duplicate window event")?;
    let fee = fields
        .fee_schedule
        .map(|fee| {
            let ppm = |value| -> Result<u32> {
                u32::try_from(parse::probability(&parse::decimal(value)?)?)
                    .map_err(|_| Error::Field("window fee range"))
            };
            Ok(Fee {
                rate_ppm: ppm(&fee.rate)?,
                exponent: fee.exponent,
                taker_only: fee.taker_only,
                rebate_rate_ppm: ppm(&fee.rebate_rate)?,
            })
        })
        .transpose()?;
    Ok(WindowMetadata {
        market,
        fee,
        strike_micros: micros(metadata.as_ref().and_then(|m| m.price_to_beat.as_deref()))?,
        final_price_micros: micros(metadata.as_ref().and_then(|m| m.final_price.as_deref()))?,
        description: fields.description,
        resolution_source: fields.resolution_source,
    })
}

pub fn window(origin: &str, slug: &str) -> Result<Option<WindowMetadata>> {
    let path = LifecycleRequest::Discover { slug: slug.into() }.path()?;
    let reply = http::fetch_path_bounded(&http::Endpoint::parse(origin)?, &path, None, BODY_LIMIT)?;
    if reply.status == 404 {
        return Ok(None);
    }
    require(reply.status == 200, "window metadata status")?;
    decode(&reply.body, origin, slug).map(Some)
}

/// The small status request also supplies the source's one-second Date header.
pub fn status(origin: &str) -> Result<(u16, Option<u64>)> {
    let reply = http::fetch_path_bounded(
        &http::Endpoint::parse(origin)?,
        "/markets?limit=1",
        None,
        BODY_LIMIT,
    )?;
    Ok((reply.status, reply.date_ms))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use serde_json::{json, Value};
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
        time::Duration,
    };

    const SAMPLE: &[u8] = include_bytes!("../tests/fixtures/gamma-btc-5m.json");
    const SLUG: &str = "btc-updown-5m-1795879800";

    #[test]
    fn recorded_metadata_keeps_decimal_precision_and_optional_strike() {
        let origin = "https://gamma-api.polymarket.com";
        let present = decode(SAMPLE, origin, SLUG).unwrap();
        assert_eq!(present.strike_micros, Some(59_251_107_582));
        assert_eq!(present.final_price_micros, Some(59_192_918_113));
        assert_eq!(present.market.tick_pips, 10);
        assert_eq!(present.market.minimum_micros, 5_000_000);
        assert_eq!(
            present.fee,
            Some(Fee {
                rate_ppm: 50_000,
                exponent: 1,
                taker_only: true,
                rebate_rate_ppm: 200_000
            })
        );
        let mut row: Value = serde_json::from_slice(SAMPLE).unwrap();
        row["events"][0]["eventMetadata"] = json!({});
        row["feeSchedule"] = Value::Null;
        let absent = decode(row.to_string().as_bytes(), origin, SLUG).unwrap();
        assert_eq!(absent.strike_micros, None);
        assert_eq!(absent.final_price_micros, None);
        assert_eq!(absent.fee, None);
    }

    #[test]
    fn fifteen_minute_slugs_require_the_same_canonical_alignment_and_identity() {
        let origin = "https://gamma-api.polymarket.com";
        let slug = "eth-updown-15m-1795879800";
        let request = |s: &str| LifecycleRequest::Discover { slug: s.into() }.path();
        assert_eq!(request(slug).unwrap(), format!("/markets/slug/{slug}"));
        for invalid in [
            "eth-updown-15m-1795880100",
            "btc-updown-15m-01795879800",
            "xrp-updown-15m-1795879800",
            "eth-updown-15m-1795879800?x",
            "btc-updown-15m-18446744073709551615",
        ] {
            assert!(request(invalid).is_err(), "{invalid}");
        }
        let mut row: Value = serde_json::from_slice(SAMPLE).unwrap();
        row["slug"] = json!(slug);
        row["events"][0]["slug"] = json!(slug);
        row["endDate"] = json!("2026-11-28T15:45:00Z");
        assert!(decode(row.to_string().as_bytes(), origin, slug).is_ok());
        row["endDate"] = json!("2026-11-28T15:35:00Z");
        assert!(decode(row.to_string().as_bytes(), origin, slug).is_err());
    }

    #[test]
    fn loopback_gamma_checks_http_status_and_date() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            for (request, body) in [
                (format!("/markets/slug/{SLUG}"), SAMPLE),
                ("/markets?limit=1".into(), b"[]"),
            ] {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut header = Vec::new();
                while !header.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    socket.read_exact(&mut byte).unwrap();
                    header.extend(byte);
                }
                assert!(String::from_utf8(header)
                    .unwrap()
                    .starts_with(&format!("GET {request} HTTP/1.1")));
                write!(socket, "HTTP/1.1 200 OK\r\nDate: Wed, 21 Oct 2015 07:28:00 GMT\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                socket.write_all(body).unwrap();
            }
        });
        assert!(window(&origin, SLUG).unwrap().is_some());
        assert_eq!(status(&origin).unwrap(), (200, Some(1_445_412_480_000)));
        server.join().unwrap();
    }
}
