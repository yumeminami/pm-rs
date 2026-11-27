//! Localhost HTTP/1.1 transport for the fixed CLOB request shapes.
use crate::{Error, Result};
use std::net::{SocketAddrV4, TcpListener};

/// HTTP request with the headers consumed by the mock.
pub struct Request {
    /// HTTP verb.
    pub method: String,
    /// Request target.
    pub path: String,
    /// POLY-API-KEY header.
    pub credential: Option<String>,
    /// Optional X-Pm-Intent header.
    pub intent: Option<String>,
    /// Optional X-Pm-Owner header.
    pub owner: Option<String>,
    /// JSON body bytes.
    pub body: Vec<u8>,
}

/// JSON response.
pub struct Response {
    pub hash: Option<String>,
    /// HTTP status code.
    pub status: u16,
    /// Serialized response body.
    pub body: Vec<u8>,
}

/// Bind a listener restricted to 127.0.0.1.
pub fn listen(addr: SocketAddrV4) -> Result<TcpListener> {
    if *addr.ip() != std::net::Ipv4Addr::LOCALHOST {
        return Err(Error::BadRequest);
    }
    Ok(TcpListener::bind(addr)?)
}
use std::io::{BufRead, BufReader, Read, Write};
const LIMIT: usize = 64 * 1024;

pub fn parse(stream: &mut impl Read) -> Result<Request> {
    parse_with(stream, |_| Ok(()))
}

// Recompute the remaining time on each socket read, including for trickling clients.
struct TimedReader<'a> {
    stream: &'a std::net::TcpStream,
    start: std::time::Instant,
    limit: std::time::Duration,
}

impl Read for TimedReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let remaining = self
            .limit
            .checked_sub(self.start.elapsed())
            .filter(|t| !t.is_zero())
            .ok_or(std::io::ErrorKind::TimedOut)?;
        self.stream.set_read_timeout(Some(remaining))?;
        self.stream.read(buf)
    }
}

pub fn parse_socket(
    stream: &std::net::TcpStream,
    idle: std::time::Duration,
    body: std::time::Duration,
) -> Result<Request> {
    let mut timed = TimedReader {
        stream,
        start: std::time::Instant::now(),
        limit: idle,
    };
    parse_with(&mut timed, |reader| {
        reader.limit = body;
        reader.start = std::time::Instant::now();
        reader.stream.set_read_timeout(Some(body))
    })
}

fn parse_with<R: Read>(
    stream: &mut R,
    body_timeout: impl FnOnce(&mut R) -> std::io::Result<()>,
) -> Result<Request> {
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    let mut remaining = LIMIT;
    let mut parts = read_line(&mut reader, &mut line, &mut remaining)?.split(' ');
    let method = parts.next().ok_or(Error::BadRequest)?;
    let path = parts.next().ok_or(Error::BadRequest)?;
    if parts.next() != Some("HTTP/1.1")
        || parts.next().is_some()
        || method.is_empty()
        || !path.starts_with('/')
        || !method
            .bytes()
            .chain(path.bytes())
            .all(|c| c.is_ascii_graphic())
    {
        return Err(Error::BadRequest);
    }
    let mut req = Request {
        method: method.into(),
        path: path.into(),
        credential: None,
        intent: None,
        owner: None,
        body: Vec::new(),
    };
    read_payload(
        &mut reader,
        &mut req,
        body_timeout,
        &mut line,
        &mut remaining,
    )
    .map_err(|_| Error::Framing(req.method.clone(), req.path.clone(), req.intent.clone()))?;
    Ok(req)
}
fn read_line<'a>(
    reader: &mut impl BufRead,
    line: &'a mut Vec<u8>,
    remaining: &mut usize,
) -> Result<&'a str> {
    line.clear();
    let n = reader
        .take((*remaining).try_into().map_err(|_| Error::BadRequest)?)
        .read_until(b'\n', line)?;
    *remaining = remaining.checked_sub(n).ok_or(Error::BadRequest)?;
    std::str::from_utf8(line)
        .ok()
        .and_then(|s| s.strip_suffix("\r\n"))
        .ok_or(Error::BadRequest)
}

fn read_payload<R: Read>(
    reader: &mut BufReader<&mut R>,
    req: &mut Request,
    body_timeout: impl FnOnce(&mut R) -> std::io::Result<()>,
    line: &mut Vec<u8>,
    remaining: &mut usize,
) -> Result<()> {
    let mut length = None;
    loop {
        let line = read_line(reader, line, remaining)?;
        if line.is_empty() {
            break;
        }
        let (key, val) = line.split_once(':').ok_or(Error::BadRequest)?;
        let val = val.trim_matches([' ', '\t']);
        if val.chars().any(char::is_control)
            || key.is_empty()
            || !key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c))
        {
            return Err(Error::BadRequest);
        }
        if key.eq_ignore_ascii_case("Content-Length") {
            if length.is_some() || !val.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Error::BadRequest);
            }
            length = Some(val.parse::<usize>().map_err(|_| Error::BadRequest)?);
        } else if key.eq_ignore_ascii_case("Transfer-Encoding") {
            return Err(Error::BadRequest);
        } else if key.eq_ignore_ascii_case("POLY-API-KEY") {
            if req.credential.replace(val.into()).is_some() {
                return Err(Error::BadRequest);
            }
        } else if (key.eq_ignore_ascii_case("X-Pm-Intent")
            && req.intent.replace(val.into()).is_some())
            || (key.eq_ignore_ascii_case("X-Pm-Owner") && req.owner.replace(val.into()).is_some())
        {
            return Err(Error::BadRequest);
        }
    }
    let len = length.unwrap_or(0);
    if len > LIMIT {
        return Err(Error::BadRequest);
    }
    body_timeout(reader.get_mut())?;
    req.body.resize(len, 0);
    reader.read_exact(&mut req.body)?;
    Ok(())
}
pub fn write(stream: &mut impl Write, response: &Response) -> Result<()> {
    let reason = match response.status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        _ => "Internal Server Error",
    };
    write!(stream,"HTTP/1.1 {} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",response.status,response.body.len())?;
    stream.write_all(&response.body)?;
    stream.flush()?;
    Ok(())
}
