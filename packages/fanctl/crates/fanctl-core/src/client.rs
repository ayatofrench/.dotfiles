//! Blocking Unix-domain socket client for the daemon's JSON-line RPC protocol.

use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use crate::protocol::{Request, Response};

/// Timeout applied to both writing a request and reading its response.
pub const RPC_TIMEOUT: Duration = Duration::from_secs(2);

/// Errors produced by [`send_request`].
#[derive(Debug)]
pub enum RpcError {
    /// Connecting, writing, or reading from the socket failed (including
    /// timeouts, which surface as `WouldBlock`/`TimedOut` I/O errors).
    Io(std::io::Error),
    /// The request could not be encoded as JSON.
    Encode(serde_json::Error),
    /// The daemon's response was not valid JSON for [`Response`].
    Decode(serde_json::Error),
    /// The daemon closed the connection without sending a response line.
    Protocol(String),
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RpcError::Io(source) => write!(f, "socket I/O error: {source}"),
            RpcError::Encode(source) => write!(f, "failed to encode request: {source}"),
            RpcError::Decode(source) => write!(f, "failed to decode response: {source}"),
            RpcError::Protocol(message) => write!(f, "protocol error: {message}"),
        }
    }
}

impl std::error::Error for RpcError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            RpcError::Io(source) => Some(source),
            RpcError::Encode(source) => Some(source),
            RpcError::Decode(source) => Some(source),
            RpcError::Protocol(_) => None,
        }
    }
}

impl From<std::io::Error> for RpcError {
    fn from(source: std::io::Error) -> Self {
        RpcError::Io(source)
    }
}

/// Sends one [`Request`] to the daemon listening on `socket_path` and returns
/// its [`Response`].
///
/// Opens a fresh connection, applies [`RPC_TIMEOUT`] to both reads and writes,
/// writes the request as a single JSON line, flushes, and reads one
/// newline-terminated response line.
///
/// # Errors
///
/// Returns [`RpcError`] if the connection fails or times out, the request
/// cannot be encoded, the connection closes before a response arrives, or the
/// response is not valid [`Response`] JSON.
pub fn send_request(socket_path: &Path, request: &Request) -> Result<Response, RpcError> {
    let mut stream = UnixStream::connect(socket_path).map_err(RpcError::Io)?;
    stream
        .set_read_timeout(Some(RPC_TIMEOUT))
        .map_err(RpcError::Io)?;
    stream
        .set_write_timeout(Some(RPC_TIMEOUT))
        .map_err(RpcError::Io)?;

    let mut payload = serde_json::to_string(request).map_err(RpcError::Encode)?;
    payload.push('\n');
    stream.write_all(payload.as_bytes()).map_err(RpcError::Io)?;
    stream.flush().map_err(RpcError::Io)?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let bytes_read = reader.read_line(&mut line).map_err(RpcError::Io)?;
    if bytes_read == 0 {
        return Err(RpcError::Protocol(
            "daemon closed the connection without sending a response".to_string(),
        ));
    }
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err(RpcError::Protocol(
            "daemon sent an empty response line".to_string(),
        ));
    }
    serde_json::from_str::<Response>(trimmed).map_err(RpcError::Decode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::DaemonStatus;
    use crate::test_support::TempDir;
    use std::io::{BufRead, BufReader, Read};
    use std::os::unix::net::UnixListener;
    use std::thread;

    fn status() -> DaemonStatus {
        DaemonStatus {
            gpu_name: "Mock GPU".to_string(),
            gpu_temp_c: 50.0,
            gpu_power_w: 80.0,
            gpu_pstate: 2,
            cpu_temp_c: Some(54.0),
            cpu_name: Some("Mock CPU".to_string()),
            channels: Vec::new(),
            poll_interval_ms: 1000,
        }
    }

    #[test]
    fn connection_refused_is_an_io_error() {
        let dir = TempDir::new("fctl");
        let socket_path = dir.join("missing.sock");
        let error = send_request(&socket_path, &Request::GetStatus).expect_err("must fail");
        assert!(
            matches!(error, RpcError::Io(_)),
            "unexpected error: {error}"
        );
        assert!(std::error::Error::source(&error).is_some());
        assert!(error.to_string().contains("socket I/O error"));
    }

    #[test]
    fn sends_request_and_parses_response() {
        let dir = TempDir::new("fctl");
        let socket_path = dir.join("d.sock");
        let listener = UnixListener::bind(&socket_path).expect("bind");

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).expect("read line");
            let request: Request = serde_json::from_str(line.trim()).expect("parse request");
            assert_eq!(
                request,
                Request::SetChannelMode {
                    channel_id: "gpu".to_string(),
                    mode: crate::Mode::Manual { speed_pct: 60 },
                }
            );
            let reply = serde_json::to_string(&Response::Ok).unwrap();
            stream.write_all(reply.as_bytes()).unwrap();
            stream.write_all(b"\n").unwrap();
            stream.flush().unwrap();
            // Keep the connection open briefly so the client must stop at the
            // newline rather than waiting for EOF.
            thread::sleep(Duration::from_millis(50));
        });

        let response = send_request(
            &socket_path,
            &Request::SetChannelMode {
                channel_id: "gpu".to_string(),
                mode: crate::Mode::Manual { speed_pct: 60 },
            },
        )
        .expect("rpc");
        server.join().expect("server");
        assert_eq!(response, Response::Ok);
    }

    #[test]
    fn parses_status_response() {
        let dir = TempDir::new("fctl");
        let socket_path = dir.join("d.sock");
        let listener = UnixListener::bind(&socket_path).expect("bind");
        let expected = status();
        let reply_status = expected.clone();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0_u8; 64];
            let _ = stream.read(&mut buf);
            let mut reply = serde_json::to_string(&Response::Status(reply_status)).unwrap();
            reply.push('\n');
            stream.write_all(reply.as_bytes()).unwrap();
            stream.flush().unwrap();
        });

        let response = send_request(&socket_path, &Request::GetStatus).expect("rpc");
        server.join().expect("server");
        assert_eq!(response, Response::Status(expected));
    }

    #[test]
    fn empty_response_is_a_protocol_error() {
        let dir = TempDir::new("fctl");
        let socket_path = dir.join("d.sock");
        let listener = UnixListener::bind(&socket_path).expect("bind");

        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            // Consume the request first so the client's write succeeds, then
            // close without writing any response.
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).expect("read request line");
            assert_eq!(line, "\"GetStatus\"\n");
            drop(reader);
        });

        let error = send_request(&socket_path, &Request::GetStatus).expect_err("must fail");
        server.join().expect("server");
        assert!(
            matches!(error, RpcError::Protocol(_)),
            "unexpected error: {error}"
        );
        assert!(error.to_string().contains("protocol error"));
        assert!(std::error::Error::source(&error).is_none());
    }

    #[test]
    fn blank_response_line_is_a_protocol_error() {
        let dir = TempDir::new("fctl");
        let socket_path = dir.join("d.sock");
        let listener = UnixListener::bind(&socket_path).expect("bind");

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0_u8; 64];
            let _ = stream.read(&mut buf);
            stream.write_all(b"\n").unwrap();
            stream.flush().unwrap();
        });

        let error = send_request(&socket_path, &Request::GetStatus).expect_err("must fail");
        server.join().expect("server");
        assert!(
            matches!(error, RpcError::Protocol(_)),
            "unexpected error: {error}"
        );
        assert!(error.to_string().contains("empty response"));
    }

    #[test]
    fn malformed_response_is_a_decode_error() {
        let dir = TempDir::new("fctl");
        let socket_path = dir.join("d.sock");
        let listener = UnixListener::bind(&socket_path).expect("bind");

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0_u8; 64];
            let _ = stream.read(&mut buf);
            stream.write_all(b"this is not json\n").unwrap();
            stream.flush().unwrap();
        });

        let error = send_request(&socket_path, &Request::GetStatus).expect_err("must fail");
        server.join().expect("server");
        assert!(
            matches!(error, RpcError::Decode(_)),
            "unexpected error: {error}"
        );
        assert!(error.to_string().contains("failed to decode response"));
        assert!(std::error::Error::source(&error).is_some());
    }

    #[test]
    fn request_is_written_as_a_single_json_line() {
        let dir = TempDir::new("fctl");
        let socket_path = dir.join("d.sock");
        let listener = UnixListener::bind(&socket_path).expect("bind");

        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).expect("read line");
            assert_eq!(line, "\"ResetAllAuto\"\n");
            let mut stream = stream;
            stream.write_all(b"\"Ok\"\n").unwrap();
            stream.flush().unwrap();
        });

        let response = send_request(&socket_path, &Request::ResetAllAuto).expect("rpc");
        server.join().expect("server");
        assert_eq!(response, Response::Ok);
    }
}
