//! Gzip for a server-sent event stream (#567). tower-http's `CompressionLayer` leaves
//! `text/event-stream` out, because it would hold events back until its buffer fills. Here one
//! compressor per connection keeps its 32 KiB window from event to event, so a card shrinks by
//! what the cards before it share, and a sync flush after each event lets the browser decode
//! every event as it arrives. It holds about 344 KiB while the connection is open.
//!
//! The Dashboard's events carry no Kitchen session credential, CSRF value, bearer token or
//! pairing URL, so text a stranger controls beside them cannot reveal one by the stream's sizes
//! (BREACH). What they do carry, and the one residual risk (a T3 device's own label): ADR-0006,
//! decision 14. The measurements, and the route through the tenant sidecar and the Machine's
//! forwarder: `implementation-notes.md`, 2026-12-24.

use std::io::Write;

use flate2::Compression;
use flate2::write::GzEncoder;
use futures_util::{StreamExt, stream};
use laravel::axum::body::{Body, Bytes};
use laravel::axum::http::{self, HeaderMap, HeaderValue, header};
use laravel::http::Response;

/// zlib's default level: the next ones cost more time for a few bytes.
const LEVEL: u32 = 6;

/// Whether a request's `Accept-Encoding` takes gzip. Its fields count as one list, joined by
/// commas as HTTP defines, so a later field's `gzip;q=0` still refuses a `*` before it.
pub fn accepts_gzip(headers: &HeaderMap) -> bool {
    let fields: Vec<&str> = headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect();
    takes_gzip(&fields.join(","))
}

/// Whether an `Accept-Encoding` list takes gzip: named (or `x-gzip`) with a weight above zero, or
/// not named and `*` with one.
fn takes_gzip(accept_encoding: &str) -> bool {
    let mut any = false;
    for coding in accept_encoding.split(',') {
        let mut parts = coding.split(';');
        let name = parts.next().unwrap_or_default().trim();
        let weight = parts
            .find_map(|part| {
                let (key, value) = part.split_once('=')?;
                key.trim().eq_ignore_ascii_case("q").then(|| value.trim())
            })
            .map_or(1.0, |value| value.parse::<f32>().unwrap_or(0.0));
        if name.eq_ignore_ascii_case("gzip") || name.eq_ignore_ascii_case("x-gzip") {
            return weight > 0.0;
        }
        if name == "*" {
            any = weight > 0.0;
        }
    }
    any
}

/// The event stream `response`, gzipped when `gzip`; either way it says that it depends on
/// `Accept-Encoding`, and that no proxy may re-encode it (`no-transform`), which would hold events
/// back. Each body chunk (one event, or a keep-alive comment) is flushed on its own.
pub fn encode(response: Response, gzip: bool) -> Response {
    let (mut parts, body) = response.into_http().into_parts();
    parts
        .headers
        .append(header::VARY, HeaderValue::from_static("accept-encoding"));
    parts.headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    if !gzip {
        return Response::from_http(http::Response::from_parts(parts, body));
    }
    parts
        .headers
        .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    parts.headers.remove(header::CONTENT_LENGTH);
    let encoder = GzEncoder::new(Vec::new(), Compression::new(LEVEL));
    let chunks = stream::unfold(Some((body.into_data_stream(), encoder)), |state| async move {
        let (mut chunks, mut encoder) = state?;
        match chunks.next().await {
            Some(Ok(chunk)) => {
                let out = flushed(&mut encoder, &chunk);
                Some((out, Some((chunks, encoder))))
            }
            Some(Err(error)) => Some((Err(error), None)),
            // The gzip trailer, once the stream ended.
            None => Some((
                encoder.finish().map(Bytes::from).map_err(laravel::axum::Error::new),
                None,
            )),
        }
    });

    Response::from_http(http::Response::from_parts(parts, Body::from_stream(chunks)))
}

/// `chunk` compressed and flushed with a sync flush: all of it is in what this returns, ready to
/// decode.
fn flushed(encoder: &mut GzEncoder<Vec<u8>>, chunk: &[u8]) -> Result<Bytes, laravel::axum::Error> {
    encoder.write_all(chunk).map_err(laravel::axum::Error::new)?;
    encoder.flush().map_err(laravel::axum::Error::new)?;
    Ok(std::mem::take(encoder.get_mut()).into())
}

#[cfg(test)]
mod tests {
    use laravel::axum::http::{HeaderMap, HeaderValue, header};

    use super::{accepts_gzip, takes_gzip};

    #[test]
    fn gzip_is_taken_when_named_or_by_a_star() {
        assert!(takes_gzip("gzip, deflate, br, zstd"));
        assert!(takes_gzip("br;q=1.0, GZIP;q=0.5"));
        assert!(takes_gzip("x-gzip"));
        assert!(takes_gzip("*"));
        assert!(!takes_gzip(""));
        assert!(!takes_gzip("br, zstd"));
        assert!(!takes_gzip("gzip;q=0, *"));
        assert!(!takes_gzip("*;q=0"));
        assert!(!takes_gzip("identity"));
    }

    fn fields(values: &[&'static str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append(header::ACCEPT_ENCODING, HeaderValue::from_static(value));
        }
        headers
    }

    #[test]
    fn every_accept_encoding_field_counts() {
        assert!(!accepts_gzip(&fields(&[])));
        assert!(accepts_gzip(&fields(&["br", "gzip"])));
        assert!(!accepts_gzip(&fields(&["*", "gzip;q=0"])));
        assert!(!accepts_gzip(&fields(&["gzip;q=0", "*"])));
        assert!(accepts_gzip(&fields(&["identity", "*"])));
    }
}
