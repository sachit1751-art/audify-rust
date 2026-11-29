use std::io::{self, Read, Seek, SeekFrom};

use bytes::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper::{
    Request, StatusCode,
    header::{ACCEPT, ETAG, HeaderName, HeaderValue, IF_RANGE, LAST_MODIFIED, RANGE, USER_AGENT},
};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use tokio::runtime::Runtime;

type RangeClient = Client<HttpsConnector<HttpConnector>, Empty<Bytes>>;
const RANGE_CHUNK_BYTES: u64 = 1024 * 1024;

/// Seekable HTTP byte-range source for container formats that need random
/// access (notably MP4/M4A). Each request is bounded to a 1 MiB range.
pub(crate) struct HttpRangeSource {
    client: RangeClient,
    runtime: Runtime,
    url: String,
    length: u64,
    position: u64,
    response: Bytes,
    validator: Option<(HeaderName, HeaderValue)>,
    response_start: u64,
    response_offset: usize,
    response_end: u64,
}

impl HttpRangeSource {
    pub(crate) fn open(url: &str) -> io::Result<Self> {
        let connector = HttpsConnectorBuilder::new()
            .with_webpki_roots()
            .https_or_http()
            .enable_http1()
            .build();
        let client = Client::builder(TokioExecutor::new()).build(connector);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(network_error)?;
        let (response, start, end, length, validator) =
            runtime.block_on(fetch_range(&client, url, 0, 0, None))?;
        if start != 0 || end != 0 || length == 0 || response.len() != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "server returned an unexpected initial range",
            ));
        }
        Ok(Self {
            client,
            runtime,
            url: url.to_owned(),
            length,
            position: 0,
            response,
            validator,
            response_start: 0,
            response_offset: 0,
            response_end: 0,
        })
    }

    fn load_range(&mut self) -> io::Result<()> {
        if self.position >= self.length {
            self.response = Bytes::new();
            self.response_offset = 0;
            return Ok(());
        }
        let end = self
            .position
            .saturating_add(RANGE_CHUNK_BYTES - 1)
            .min(self.length - 1);
        let (response, start, response_end, length, validator) =
            self.runtime.block_on(fetch_range(
                &self.client,
                &self.url,
                self.position,
                end,
                self.validator.as_ref().map(|(_, value)| value),
            ))?;
        if start != self.position
            || response_end < start
            || response_end > end
            || length != self.length
            || response.len() as u64 != response_end - start + 1
            || validator != self.validator
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "range response does not match the requested byte interval",
            ));
        }
        self.response = response;
        self.response_start = start;
        self.response_offset = 0;
        self.response_end = response_end;
        Ok(())
    }
}

impl Read for HttpRangeSource {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() || self.position >= self.length {
            return Ok(0);
        }
        if self.response_offset >= self.response.len() || self.position > self.response_end {
            self.load_range()?;
            if self.response.is_empty() {
                return Ok(0);
            }
        }
        let count = buffer.len().min(self.response.len() - self.response_offset);
        buffer[..count]
            .copy_from_slice(&self.response[self.response_offset..self.response_offset + count]);
        self.response_offset += count;
        self.position = self.position.saturating_add(count as u64);
        Ok(count)
    }
}

impl Seek for HttpRangeSource {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let next = match position {
            SeekFrom::Start(position) => i128::from(position),
            SeekFrom::Current(offset) => i128::from(self.position) + i128::from(offset),
            SeekFrom::End(offset) => i128::from(self.length) + i128::from(offset),
        };
        if next < 0 || next > i128::from(self.length) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek is outside the remote resource",
            ));
        }
        self.position = next as u64;
        if self.position >= self.response_start
            && self.position <= self.response_end.saturating_add(1)
            && !self.response.is_empty()
        {
            self.response_offset = self.position.saturating_sub(self.response_start) as usize;
        } else {
            self.response = Bytes::new();
            self.response_offset = 0;
        }
        Ok(self.position)
    }
}

impl symphonia::core::io::MediaSource for HttpRangeSource {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.length)
    }
}

async fn fetch_range(
    client: &RangeClient,
    url: &str,
    start: u64,
    end: u64,
    validator: Option<&HeaderValue>,
) -> io::Result<(Bytes, u64, u64, u64, Option<(HeaderName, HeaderValue)>)> {
    let mut request = Request::get(url)
        .header(RANGE, format!("bytes={start}-{end}"))
        .header(ACCEPT, "audio/*,application/octet-stream;q=0.9,*/*;q=0.8")
        .header(USER_AGENT, "Audify-Rust/0.1");
    if let Some(validator) = validator {
        request = request.header(IF_RANGE, validator);
    }
    let request = request.body(Empty::<Bytes>::new()).map_err(network_error)?;
    let response = client.request(request).await.map_err(network_error)?;
    if response.status() != StatusCode::PARTIAL_CONTENT {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "server does not support byte ranges (HTTP {})",
                response.status()
            ),
        ));
    }
    let content_range = response
        .headers()
        .get(hyper::header::CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "range response omitted Content-Range",
            )
        })?;
    let (actual_start, actual_end, length) =
        parse_content_range(content_range).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid range response Content-Range",
            )
        })?;
    let validator = response
        .headers()
        .get(ETAG)
        .filter(|value| !value.to_str().is_ok_and(|value| value.starts_with("W/")))
        .map(|value| (ETAG, value.clone()))
        .or_else(|| {
            response
                .headers()
                .get(LAST_MODIFIED)
                .map(|value| (LAST_MODIFIED, value.clone()))
        });
    let body = response
        .into_body()
        .collect()
        .await
        .map_err(network_error)?
        .to_bytes();
    Ok((body, actual_start, actual_end, length, validator))
}

fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let value = value.strip_prefix("bytes ")?;
    let (range, total) = value.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?, total.parse().ok()?))
}

fn network_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Seek, SeekFrom, Write},
        net::TcpListener,
        sync::atomic::{AtomicUsize, Ordering},
        thread,
    };
    use symphonia::core::io::MediaSource;

    fn range_server(data: Vec<u8>) -> String {
        range_server_with_etags(data, vec!["\"audify-test\"".into()])
    }

    fn range_server_with_etags(data: Vec<u8>, etags: Vec<String>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        thread::spawn(move || {
            let request_index = AtomicUsize::new(0);
            for stream in listener.incoming().take(8) {
                let Ok(mut stream) = stream else {
                    break;
                };
                let mut request = [0_u8; 4096];
                let count = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..count]);
                let range = request
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("range")
                            .then(|| value.trim().to_owned())
                    })
                    .unwrap_or_default();
                let requested = range.strip_prefix("bytes=").unwrap_or("0-0");
                let (start, end) = requested.split_once('-').unwrap();
                let start = start.parse::<usize>().unwrap();
                let end = end.parse::<usize>().unwrap().min(data.len() - 1);
                let body = &data[start..=end];
                let index = request_index.fetch_add(1, Ordering::Relaxed);
                let etag = etags.get(index).or_else(|| etags.last()).unwrap();
                write!(stream, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nETag: {etag}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n", data.len(), body.len()).unwrap();
                stream.write_all(body).unwrap();
            }
        });
        format!("http://{address}/audio")
    }

    #[test]
    fn reads_and_seeks_across_verified_http_ranges() {
        let url = range_server((0..=255).cycle().take(4096).collect());
        let mut source = HttpRangeSource::open(&url).unwrap();
        assert_eq!(source.byte_len(), Some(4096));
        let mut first = [0_u8; 4];
        source.read_exact(&mut first).unwrap();
        assert_eq!(first, [0, 1, 2, 3]);
        assert_eq!(source.seek(SeekFrom::Start(2048)).unwrap(), 2048);
        let mut middle = [0_u8; 4];
        source.read_exact(&mut middle).unwrap();
        assert_eq!(middle, [0, 1, 2, 3]);
        assert_eq!(source.seek(SeekFrom::End(-4)).unwrap(), 4092);
        let mut end = [0_u8; 4];
        source.read_exact(&mut end).unwrap();
        assert_eq!(end, [252, 253, 254, 255]);
    }

    #[test]
    fn rejects_ranges_from_a_changed_remote_resource() {
        let url = range_server_with_etags(
            (0..=255).cycle().take(4096).collect(),
            vec!["\"version-one\"".into(), "\"version-two\"".into()],
        );
        let mut source = HttpRangeSource::open(&url).unwrap();
        source.seek(SeekFrom::Start(2048)).unwrap();
        let mut byte = [0_u8; 1];
        let error = source.read_exact(&mut byte).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn symphonia_opens_and_decodes_audio_from_http_ranges() {
        let pcm = [0x00_u8, 0x00, 0xff, 0x7f, 0x00, 0x80, 0x00, 0x00];
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36_u32 + pcm.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&2_u16.to_le_bytes());
        wav.extend_from_slice(&44_100_u32.to_le_bytes());
        wav.extend_from_slice(&176_400_u32.to_le_bytes());
        wav.extend_from_slice(&4_u16.to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        wav.extend_from_slice(&pcm);

        let url = range_server(wav);
        let source = HttpRangeSource::open(&url).unwrap();
        let (mut format, mut decoder, track_id, sample_rate, channels, time_base) =
            super::super::open_decoder(Box::new(source), std::path::Path::new("stream.wav"))
                .unwrap();
        assert!(time_base.is_some());
        assert_eq!(sample_rate, 44_100);
        assert_eq!(channels, 2);
        let packet = format.next_packet().unwrap();
        assert_eq!(packet.track_id(), track_id);
        let decoded = decoder.decode(&packet).unwrap();
        assert_eq!(decoded.frames(), 2);
    }

    #[test]
    fn rejects_malformed_content_range_headers() {
        assert_eq!(parse_content_range("bytes 1-0/100"), Some((1, 0, 100)));
        assert_eq!(parse_content_range("bytes */100"), None);
        assert_eq!(parse_content_range("0-10/11"), None);
    }
}
