//! Gzip for a server-sent event stream (#567). tower-http's `CompressionLayer` leaves
//! `text/event-stream` out, because it would hold events back until its buffer fills. Here one
//! compressor per connection keeps its 32 KiB window from event to event, so a card shrinks by
//! what the cards before it share, and a sync flush after each event lets the browser decode
//! every event as it arrives. It holds about 344 KiB while the connection is open.
//!
//! The Dashboard's events carry no secret (no token, CSRF token, session or pairing link), so
//! text a stranger controls beside them gives nothing away (BREACH). The measurements, and the
//! route through the tenant sidecar and the Machine's forwarder: `implementation-notes.md`,
//! 2026-12-24.

use std::io::Write;

use flate2::Compression;
use flate2::write::GzEncoder;
use futures_util::{StreamExt, stream};
use laravel::axum::body::{Body, Bytes};
use laravel::axum::http::{self, HeaderValue, header};
use laravel::http::Response;

/// zlib's default level: the next ones cost more time for a few bytes.
const LEVEL: u32 = 6;

/// Whether an `Accept-Encoding` takes gzip: named (or `x-gzip`) with a weight above zero, or not
/// named and `*` with one.
pub fn accepts_gzip(accept_encoding: Option<&str>) -> bool {
    let mut any = false;
    for coding in accept_encoding.unwrap_or_default().split(',') {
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
/// `Accept-Encoding`. Each body chunk (one event, or a keep-alive comment) is flushed on its own.
pub fn encode(response: Response, gzip: bool) -> Response {
    let (mut parts, body) = response.into_http().into_parts();
    parts
        .headers
        .append(header::VARY, HeaderValue::from_static("accept-encoding"));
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
    use super::accepts_gzip;

    #[test]
    fn gzip_is_taken_when_named_or_by_a_star() {
        assert!(accepts_gzip(Some("gzip, deflate, br, zstd")));
        assert!(accepts_gzip(Some("br;q=1.0, GZIP;q=0.5")));
        assert!(accepts_gzip(Some("x-gzip")));
        assert!(accepts_gzip(Some("*")));
        assert!(!accepts_gzip(None));
        assert!(!accepts_gzip(Some("")));
        assert!(!accepts_gzip(Some("br, zstd")));
        assert!(!accepts_gzip(Some("gzip;q=0, *")));
        assert!(!accepts_gzip(Some("*;q=0")));
        assert!(!accepts_gzip(Some("identity")));
    }
}
