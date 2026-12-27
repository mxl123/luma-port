//! Line transports. A transport moves whole text lines; the client adds the protocol on top.
//! Modified for LumaPort. See the workspace NOTICE.md for platform adaptations.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::collections::VecDeque;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::time::{Duration, Instant};

/// A bidirectional, line-oriented byte pipe to the firmware.
pub trait LineTransport: Send {
    /// Write one line (without the trailing newline; the transport adds `\n`).
    fn send_line(&mut self, line: &str) -> io::Result<()>;
    /// Read one line (without `\r\n`). `Ok(None)` means the timeout expired with no full line.
    fn recv_line(&mut self, timeout: Duration) -> io::Result<Option<String>>;
    /// Human readable endpoint, e.g. `serial:/dev/ttyACM0`.
    fn describe(&self) -> String;
    /// Whether a fresh connection isolates replies from a timed-out session.
    /// Serial CDC reopening does not create a new firmware command session.
    fn reconnect_on_timeout(&self) -> bool { false }
}

/// Splits a byte stream into lines. Shared by the serial and TCP transports.
#[derive(Default)]
struct LineBuf {
    buf: Vec<u8>,
    tcp_rules: bool,
}

impl LineBuf {
    fn take_line(&mut self) -> Option<String> {
        let pos = self.buf.iter().position(|&b| b == b'\n')?;
        let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        Some(String::from_utf8_lossy(&line).into_owned())
    }

    /// Generic read loop over any `Read` whose read timeout is short (it may return
    /// `TimedOut`/`WouldBlock`, which we treat as "no data yet").
    fn recv<R: Read + ?Sized>(&mut self, r: &mut R, timeout: Duration) -> io::Result<Option<String>> {
        let deadline = Instant::now() + timeout;
        let mut chunk = [0u8; 512];
        loop {
            if let Some(l) = self.take_line() {
                return Ok(Some(l));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            match r.read(&mut chunk) {
                Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "link closed")),
                Ok(n) => {
                    if self.tcp_rules {
                        self.buf.extend(chunk[..n].iter().copied().filter(|b| *b != b'\r'));
                    } else {
                        self.buf.extend_from_slice(&chunk[..n]);
                    }
                    if self.buf.split(|b| *b == b'\n').any(|line| line.len() > 2048) {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "firmware line exceeds 2048 bytes"));
                    }
                }
                Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
                Err(e) => return Err(e),
            }
        }
    }
}

/// USB CDC serial port (mode A). Asserts DTR+RTS: the firmware treats the port as "open" only
/// then, and an opened port also latches `pc_seen` (USB HID output to this host stays blocked).
pub struct SerialTransport {
    path: String,
    port: Box<dyn serialport::SerialPort>,
    lb: LineBuf,
}

impl SerialTransport {
    pub fn open(path: &str) -> io::Result<Self> {
        let mut port = serialport::new(path, 115_200)
            .timeout(Duration::from_millis(50))
            .open()
            .map_err(|e| {
                let busy = matches!(e.kind(), serialport::ErrorKind::Io(io::ErrorKind::ResourceBusy))
                    || e.description.contains("busy")
                    || e.description.contains("Device or resource busy");
                let perm = e.description.contains("ermission");
                let hint = if busy {
                    " (port busy: another program such as hidctl.py, the MCP server or a serial monitor is using it)"
                } else if perm {
                    " (permission denied: add yourself to group dialout, or run via `sg dialout -c '…'`)"
                } else {
                    ""
                };
                io::Error::other(format!("open {path}: {}{hint}", e.description))
            })?;
        // Best effort: some adapters refuse modem lines, which is fine for them.
        // On Windows the ESP32-S3 CDC interface can stay silent if DTR rises before RTS.
        #[cfg(windows)]
        let _ = port.write_request_to_send(true);
        let _ = port.write_data_terminal_ready(true);
        #[cfg(not(windows))]
        let _ = port.write_request_to_send(true);
        Ok(Self { path: path.to_string(), port, lb: LineBuf::default() })
    }
}

impl LineTransport for SerialTransport {
    fn send_line(&mut self, line: &str) -> io::Result<()> {
        let mut data = Vec::with_capacity(line.len() + 1);
        data.extend_from_slice(line.as_bytes());
        data.push(b'\n');
        self.port.write_all(&data)?;
        self.port.flush()
    }
    fn recv_line(&mut self, timeout: Duration) -> io::Result<Option<String>> {
        self.lb.recv(&mut *self.port, timeout)
    }
    fn describe(&self) -> String {
        format!("serial:{}", self.path)
    }
}

/// Authenticated Wi-Fi TCP control channel. Hostnames (including mDNS names when
/// supported by the system resolver) use the system DNS resolver; port defaults to 7777.
pub struct TcpTransport {
    addr: String,
    sock: TcpStream,
    lb: LineBuf,
    pending: VecDeque<String>,
}

fn auth_digest(token: &str, nonce: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(token.as_bytes()).expect("HMAC accepts any key size");
    mac.update(nonce.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

fn endpoint(addr: &str) -> String {
    if addr.starts_with('[') {
        if addr.ends_with(']') { format!("{addr}:7777") } else { addr.to_owned() }
    } else if addr.matches(':').count() > 1 {
        format!("[{addr}]:7777")
    } else if addr.contains(':') {
        addr.to_owned()
    } else {
        format!("{addr}:7777")
    }
}

fn auth_error(line: &str) -> io::Error {
    let message = match line.split_whitespace().nth(1) {
        Some("busy") => "TCP device busy: 另一个控制端（可能是另一个 iphone-mcp/MCP 进程）已连接",
        Some("locked") => "TCP authentication locked: retry after the device lockout expires",
        Some("auth_failed") => "TCP authentication failed: check the configured token",
        Some("auth_required") => "TCP authentication required",
        _ => "unexpected TCP authentication response",
    };
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

impl TcpTransport {
    /// Connect without a token; a firmware challenge produces a clear missing-token error.
    pub fn connect(addr: &str) -> io::Result<Self> {
        Self::connect_with_token(addr, None)
    }

    /// Connect and authenticate. Tokens and untrusted handshake responses are never logged.
    pub fn connect_with_token(addr: &str, token: Option<&str>) -> io::Result<Self> {
        Self::connect_with_deadline(addr, token, Duration::from_secs(5))
    }

    fn connect_with_deadline(addr: &str, token: Option<&str>, auth_timeout: Duration) -> io::Result<Self> {
        let addr = endpoint(addr);
        let mut last = None;
        let mut connected = None;
        match addr.to_socket_addrs() {
            Ok(addresses) => for address in addresses {
                match TcpStream::connect_timeout(&address, Duration::from_secs(3)) {
                    Ok(sock) => { connected = Some(sock); break; }
                    Err(e) => last = Some(e),
                }
            },
            Err(e) => last = Some(e),
        }
        let sock = connected.ok_or_else(|| last.unwrap_or_else(|| io::Error::new(io::ErrorKind::AddrNotAvailable, "TCP hostname resolved to no addresses")))?;
        sock.set_nodelay(true)?;
        sock.set_read_timeout(Some(Duration::from_millis(50)))?;
        sock.set_write_timeout(Some(Duration::from_secs(1)))?;
        let mut transport = Self { addr, sock, lb: LineBuf { tcp_rules: true, ..LineBuf::default() }, pending: VecDeque::new() };
        let deadline = Instant::now() + auth_timeout;
        let mut answered = false;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "TCP authentication timed out"));
            }
            transport.sock.set_read_timeout(Some(remaining.min(Duration::from_millis(50))))?;
            let Some(line) = transport.lb.recv(&mut transport.sock, remaining.min(Duration::from_millis(50)))? else { continue; };
            if line.starts_with("# auth_required") {
                if answered { return Err(auth_error("unexpected")); }
                let nonce = line.strip_prefix("# auth_required nonce=")
                    .filter(|n| n.len() == 32 && n.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid TCP authentication challenge"))?;
                let token = token.filter(|t| !t.is_empty()).ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "TCP authentication requires a configured token"))?;
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "TCP authentication timed out"));
                }
                transport.sock.set_write_timeout(Some(remaining.min(Duration::from_secs(1))))?;
                transport.send_line(&format!("auth {}", auth_digest(token, nonce)))?;
                answered = true;
            } else if line == "ok auth" && answered {
                transport.sock.set_read_timeout(Some(Duration::from_millis(50)))?;
                transport.sock.set_write_timeout(Some(Duration::from_secs(1)))?;
                return Ok(transport);
            } else if line.starts_with('#') {
                if transport.pending.len() >= 256 {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "too many TCP handshake events"));
                }
                transport.pending.push_back(line);
            } else {
                return Err(auth_error(&line));
            }
        }
    }
}

impl LineTransport for TcpTransport {
    fn send_line(&mut self, line: &str) -> io::Result<()> {
        self.sock.write_all(format!("{line}\n").as_bytes())
    }
    fn recv_line(&mut self, timeout: Duration) -> io::Result<Option<String>> {
        if let Some(line) = self.pending.pop_front() { return Ok(Some(line)); }
        self.lb.recv(&mut self.sock, timeout)
    }
    fn describe(&self) -> String {
        format!("tcp:{}", self.addr)
    }
    fn reconnect_on_timeout(&self) -> bool { true }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_fixed_hmac_vector() {
        // Python hmac.new(token, nonce, hashlib.sha256).hexdigest(), computed during implementation.
        assert_eq!(auth_digest("test-token", "00112233445566778899aabbccddeeff"), "a46843faa15f961afff7c46288754e1b7c07f06b64770ee7ca35c5ef8157d2a3");
                assert_eq!(endpoint("iphone-mcp.local"), "iphone-mcp.local:7777");
        assert_eq!(endpoint("::1"), "[::1]:7777");
        assert_eq!(endpoint("[::1]"), "[::1]:7777");
        assert_eq!(endpoint("[::1]:42"), "[::1]:42");
        assert_eq!(endpoint("localhost:42"), "localhost:42");
    }

    #[test]
    fn tcp_line_rules_and_handshake_deadline() {
        let mut lb = LineBuf { tcp_rules: true, ..LineBuf::default() };
        let mut source: &[u8] = b"# he\rllo\r\n";
        assert_eq!(lb.recv(&mut source, Duration::from_millis(10)).unwrap().as_deref(), Some("# hello"));
        for length in [512, 2048] {
            let mut lb = LineBuf { tcp_rules: true, ..LineBuf::default() };
            let expected = "x".repeat(length);
            let bytes = format!("{expected}\n");
            assert_eq!(lb.recv(&mut bytes.as_bytes(), Duration::from_millis(100)).unwrap().as_deref(), Some(expected.as_str()));
        }
        let mut lb = LineBuf { tcp_rules: true, ..LineBuf::default() };
        let bytes = vec![b'x'; 2049];
        assert_eq!(lb.recv(&mut bytes.as_slice(), Duration::from_millis(10)).unwrap_err().kind(), io::ErrorKind::InvalidData);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
            let _ = socket.read(&mut [0u8; 1]);
        });
        let start = Instant::now();
        let error = TcpTransport::connect_with_deadline(&addr, Some("secret"), Duration::from_millis(40)).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(1));
        server.join().unwrap();
    }

    #[test]
    fn handshake_errors_redact_untrusted_data() {
        for (response, token, expected) in [
            ("err busy secret", Some("secret"), "busy"),
            ("err locked secret", Some("secret"), "locked"),
            ("# auth_required nonce=00112233445566778899aabbccddeeff", None, "requires a configured token"),
            ("ok auth", Some("secret"), "unexpected"),
            ("# auth_required nonce=secret", Some("secret"), "invalid"),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap().to_string();
            let server = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                writeln!(socket, "{response}").unwrap();
            });
            let error = TcpTransport::connect_with_token(&addr, token).err().unwrap().to_string();
            assert!(error.contains(expected), "{error}");
            assert!(!error.contains("secret"));
            server.join().unwrap();
        }
    }

    #[test]
    fn client_reports_busy_with_controller_hint() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.write_all(b"err busy\n").unwrap();
        });
        let mut client = crate::Client::tcp(addr);
        let error = client.command("ping").unwrap_err().to_string();
        assert!(error.contains("另一个控制端（可能是另一个 iphone-mcp/MCP 进程）已连接"));
        assert!(!client.is_connected());
        server.join().unwrap();
    }

    #[test]
    fn splits_lines_and_strips_cr() {
        let mut lb = LineBuf::default();
        let mut src: &[u8] = b"ok a\r\n# ev\npartial";
        assert_eq!(lb.recv(&mut src, Duration::from_millis(10)).unwrap().as_deref(), Some("ok a"));
        assert_eq!(lb.recv(&mut src, Duration::from_millis(10)).unwrap().as_deref(), Some("# ev"));
        // "partial" has no newline; the slice reader then hits EOF.
        assert!(lb.recv(&mut src, Duration::from_millis(10)).is_err());
    }

    #[test]
    fn unterminated_serial_noise_is_bounded() {
        let noise = vec![b'x'; 4096];
        let mut source = noise.as_slice();
        let mut lb = LineBuf::default();
        let error = lb.recv(&mut source, Duration::from_secs(1)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(!source.is_empty(), "should fail without reading the entire input");
    }

    // Exercise the system TTY buffers and the real serial line transport.
    // The PTY pair is already open. It has no USB baud clock or modem lines.
    #[cfg(target_os = "macos")]
    #[test]
    fn serial_pty_keeps_reply_order_and_never_replays_a_lost_key() {
        use serialport::{SerialPort, TTYPort};
        use std::io::{BufRead, BufReader};

        let mut links = VecDeque::new();
        let mut boards = Vec::new();
        for _ in 0..2 {
            let (mut master, mut slave) = TTYPort::pair().unwrap();
            master.set_timeout(Duration::from_secs(5)).unwrap();
            slave.set_timeout(Duration::from_millis(50)).unwrap();
            boards.push(BufReader::new(master));
            links.push_back(SerialTransport {
                path: "virtual".into(),
                port: Box::new(slave),
                lb: LineBuf::default(),
            });
        }
        let mut client = crate::Client::new(move || Ok(Box::new(links.pop_front().unwrap())));
        client.set_before_send(|_| Ok(()));
        let (finish, wait) = std::sync::mpsc::channel();
        let device = std::thread::spawn(move || {
            let mut board = boards.remove(0);
            for i in 0..100 {
                let mut command = String::new();
                board.read_line(&mut command).unwrap();
                assert_eq!(command, format!("key {}\n", if i % 2 == 0 { "enter" } else { "tab" }));
                if i % 10 == 0 {
                    board.get_mut().write_all(b"# route=ble\r\no").unwrap();
                    std::thread::sleep(Duration::from_millis(2));
                    write!(board.get_mut(), "k seq={i}\r\n").unwrap();
                } else {
                    writeln!(board.get_mut(), "ok seq={i}").unwrap();
                }
            }
            // Simulate unplug after accepting the command and before replying.
            let mut final_key = String::new();
            board.read_line(&mut final_key).unwrap();
            assert_eq!(final_key, "key backspace\n");
            drop(board);
            let mut replacement = boards.remove(0);
            let mut next = String::new();
            replacement.read_line(&mut next).unwrap();
            assert_eq!(next, "status\n");
            replacement.get_mut().write_all(b"ok route=ble\r\n").unwrap();
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        for i in 0..100 {
            let key = if i % 2 == 0 { "key enter" } else { "key tab" };
            assert_eq!(client.command(key).unwrap(), format!("seq={i}"));
        }
        assert_eq!(client.take_events().len(), 10);
        assert!(matches!(client.command("key backspace"), Err(crate::LinkError::Io { .. })));
        assert!(!client.is_connected());
        assert_eq!(client.command("status").unwrap(), "route=ble");
        finish.send(()).unwrap();
        device.join().unwrap();
    }

    #[test]
    fn client_timeout_reauthenticates_without_accepting_a_late_reply() {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            let mut commands = Vec::new();
            for attempt in 0..2 {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut reader = BufReader::new(socket.try_clone().unwrap());
                writeln!(socket, "# auth_required nonce=00112233445566778899aabbccddeeff").unwrap();
                let mut auth = String::new();
                reader.read_line(&mut auth).unwrap();
                assert_eq!(auth.trim(), format!("auth {}", auth_digest("test-token", "00112233445566778899aabbccddeeff")));
                writeln!(socket, "ok auth").unwrap();
                let mut command = String::new();
                reader.read_line(&mut command).unwrap();
                commands.push(command.trim().to_owned());
                if attempt == 0 {
                    // Arrive after the old client's 150 ms resynchronisation window.
                    std::thread::sleep(Duration::from_millis(400));
                    let _ = writeln!(socket, "ok old_click");
                    command.clear();
                    if reader.read_line(&mut command).unwrap_or(0) > 0 {
                        commands.push(command.trim().to_owned());
                        return commands;
                    }
                } else {
                    writeln!(socket, "ok pong").unwrap();
                }
            }
            commands
        });
        let mut client = crate::Client::tcp_with_token(addr, Some("test-token".into()));
        let error = client.command_timeout("click", Duration::from_millis(30)).unwrap_err();
        assert!(matches!(error, crate::LinkError::Timeout(..)));
        let disconnected = !client.is_connected();
        let reply = client.command("ping");
        assert_eq!(server.join().unwrap(), ["click", "ping"]);
        assert_eq!(reply.unwrap(), "pong");
        assert!(disconnected);
    }

    #[test]
    fn client_reauthenticates_without_replaying_failed_command() {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            let mut commands = Vec::new();
            for attempt in 0..2 {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut reader = BufReader::new(socket.try_clone().unwrap());
                writeln!(socket, "# auth_required nonce=00112233445566778899aabbccddeeff").unwrap();
                let mut auth = String::new();
                reader.read_line(&mut auth).unwrap();
                assert_eq!(auth.trim(), format!("auth {}", auth_digest("test-token", "00112233445566778899aabbccddeeff")));
                socket.write_all(b"ok auth\n# hello test\n# status ready\n").unwrap();
                let mut command = String::new();
                reader.read_line(&mut command).unwrap();
                commands.push(command.trim().to_owned());
                if attempt == 1 {
                    socket.write_all(b"ok pong\n").unwrap();
                }
            }
            commands
        });
        let mut client = crate::Client::tcp_with_token(addr, Some("test-token".into()));
        assert!(client.command("click").is_err());
        assert!(!client.is_connected());
        assert_eq!(client.command("ping").unwrap(), "pong");
        assert_eq!(server.join().unwrap(), ["click", "ping"]);
        let events = client.take_events();
        assert_eq!(events.len(), 4);
        assert_eq!(events[0].text, "hello test");
        assert_eq!(events[1].text, "status ready");
    }

    #[test]
    fn wrong_token_auth_failed_is_redacted() {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            writeln!(socket, "# auth_required nonce=00112233445566778899aabbccddeeff").unwrap();
            let mut auth = String::new();
            BufReader::new(socket.try_clone().unwrap()).read_line(&mut auth).unwrap();
            assert_ne!(auth.trim(), format!("auth {}", auth_digest("correct", "00112233445566778899aabbccddeeff")));
            writeln!(socket, "err auth_failed wrong-secret").unwrap();
        });
        let error = TcpTransport::connect_with_token(&addr, Some("wrong-secret")).err().unwrap().to_string();
        assert!(error.contains("authentication failed"));
        assert!(!error.contains("wrong-secret"));
        server.join().unwrap();
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires a connected Tapveo board and IPHONE_MCP_PORT"]
    fn windows_cdc_ping() {
        let port = crate::env_var("IPHONE_MCP_PORT").expect("set IPHONE_MCP_PORT to the board's COM port");
        for _ in 0..3 {
            assert!(crate::discover::list_ports().iter().any(|p| p.path == port && p.is_firmware()));
            let mut client = crate::Client::serial(Some(port.clone()));
            assert_eq!(client.command("ping").unwrap(), "pong");
        }
    }

    #[test]
    fn tcp_roundtrip() {
        use std::io::{BufRead, BufReader};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let h = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            let mut w = s.try_clone().unwrap();
            let mut r = BufReader::new(s);
            w.write_all(b"# auth_required nonce=00112233445566778899aabbccddeeff\n").unwrap();
            let mut auth = String::new();
            r.read_line(&mut auth).unwrap();
            assert_eq!(auth, format!("auth {}\n", auth_digest("test-token", "00112233445566778899aabbccddeeff")));
            w.write_all(b"# before_auth\nok auth\n# status ready\n").unwrap();
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            assert_eq!(line, "ping\n");
            w.write_all(b"# hello\r\nok pong\r\n").unwrap();
        });
        let mut t = TcpTransport::connect_with_token(&addr, Some("test-token")).unwrap();
        t.send_line("ping").unwrap();
        assert_eq!(t.recv_line(Duration::from_secs(2)).unwrap().as_deref(), Some("# before_auth"));
        assert_eq!(t.recv_line(Duration::from_secs(2)).unwrap().as_deref(), Some("# status ready"));
        assert_eq!(t.recv_line(Duration::from_secs(2)).unwrap().as_deref(), Some("# hello"));
        assert_eq!(t.recv_line(Duration::from_secs(2)).unwrap().as_deref(), Some("ok pong"));
        h.join().unwrap();
    }
}
