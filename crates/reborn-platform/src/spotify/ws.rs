//! Minimal RFC 6455 loopback WebSocket client over `std::net::TcpStream`.
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
const OP_CONT: u8 = 0x0;
const OP_TEXT: u8 = 0x1;
const OP_CLOSE: u8 = 0x8;
const OP_PING: u8 = 0x9;
const OP_PONG: u8 = 0xA;

/// Loopback RFC 6455 WebSocket client used to talk to Soloist's local WS server.
pub struct WsClient {
    stream: TcpStream,
    mask_state: u64,
}

/// Outcome of a single non-blocking or timed read from the WebSocket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsRead {
    Text(String),
    Timeout,
    Closed,
}

impl WsClient {
    /// Connect to `ws://127.0.0.1:<port>/` and perform the HTTP/1.1 Upgrade handshake.
    pub fn connect(addr: SocketAddr, timeout: Duration) -> io::Result<Self> {
        let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;

        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x5a17_9e37_79b9_7f4a);
        let mut mask_state = seed ^ 0x9e37_79b9_7f4a_7c15;
        let mut nonce = [0u8; 16];
        for chunk in nonce.as_chunks_mut::<8>().0 {
            mask_state = splitmix64(mask_state);
            chunk.copy_from_slice(&mask_state.to_le_bytes());
        }
        let key = base64_encode(&nonce);
        let req = format!(
            "GET / HTTP/1.1\r\n\
             Host: {addr}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(req.as_bytes())?;
        stream.flush()?;

        let mut reader = BufReader::new(stream.try_clone()?);
        let mut status = String::new();
        reader.read_line(&mut status)?;
        if !status.contains(" 101 ") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("websocket upgrade rejected: {}", status.trim()),
            ));
        }
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line)?;
            if n == 0 || line == "\r\n" || line == "\n" {
                break;
            }
        }
        Ok(Self { stream, mask_state })
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.stream.set_read_timeout(timeout)
    }

    /// Send a masked RFC 6455 text frame.
    pub fn send_text(&mut self, text: &str) -> io::Result<()> {
        self.send_frame(OP_TEXT, text.as_bytes())
    }

    /// Send a masked RFC 6455 close frame.
    pub fn send_close(&mut self) -> io::Result<()> {
        self.send_frame(OP_CLOSE, &[])
    }

    /// Read the next complete text message, automatically replying to Ping frames.
    pub fn read_text(&mut self) -> io::Result<WsRead> {
        let mut assembled = Vec::new();
        let mut expecting_cont = false;
        loop {
            let mut hdr = [0u8; 2];
            match self.stream.read_exact(&mut hdr) {
                Ok(()) => {}
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut =>
                {
                    if !expecting_cont {
                        return Ok(WsRead::Timeout);
                    }
                    continue;
                }
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(WsRead::Closed);
                }
                Err(e) => return Err(e),
            }
            let fin = (hdr[0] & 0x80) != 0;
            let opcode = hdr[0] & 0x0f;
            let masked = (hdr[1] & 0x80) != 0;
            let mut len = u64::from(hdr[1] & 0x7f);
            if len == 126 {
                let mut ext = [0u8; 2];
                self.stream.read_exact(&mut ext)?;
                len = u64::from(u16::from_be_bytes(ext));
            } else if len == 127 {
                let mut ext = [0u8; 8];
                self.stream.read_exact(&mut ext)?;
                len = u64::from_be_bytes(ext);
            }
            if len as usize > MAX_FRAME_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "websocket frame exceeds limit",
                ));
            }
            let mask = if masked {
                let mut m = [0u8; 4];
                self.stream.read_exact(&mut m)?;
                Some(m)
            } else {
                None
            };
            let mut payload = vec![0u8; len as usize];
            if !payload.is_empty() {
                self.stream.read_exact(&mut payload)?;
                if let Some(m) = mask {
                    for (i, b) in payload.iter_mut().enumerate() {
                        *b ^= m[i & 3];
                    }
                }
            }
            match opcode {
                OP_PING => {
                    let _ = self.send_frame(OP_PONG, &payload);
                }
                OP_PONG => {}
                OP_CLOSE => {
                    let _ = self.send_close();
                    return Ok(WsRead::Closed);
                }
                OP_TEXT => {
                    assembled.clear();
                    assembled.extend_from_slice(&payload);
                    if fin {
                        let text = String::from_utf8(assembled).map_err(|_| {
                            io::Error::new(io::ErrorKind::InvalidData, "invalid utf8 ws frame")
                        })?;
                        return Ok(WsRead::Text(text));
                    }
                    expecting_cont = true;
                }
                OP_CONT if expecting_cont => {
                    if assembled.len().saturating_add(payload.len()) > MAX_FRAME_BYTES {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "websocket message exceeds limit",
                        ));
                    }
                    assembled.extend_from_slice(&payload);
                    if fin {
                        let text = String::from_utf8(assembled).map_err(|_| {
                            io::Error::new(io::ErrorKind::InvalidData, "invalid utf8 ws frame")
                        })?;
                        return Ok(WsRead::Text(text));
                    }
                }
                _ => {}
            }
        }
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> io::Result<()> {
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x80 | (opcode & 0x0f));
        let len = payload.len();
        if len < 126 {
            frame.push(0x80 | (len as u8));
        } else if len <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        self.mask_state = splitmix64(self.mask_state);
        let mask = (self.mask_state as u32).to_ne_bytes();
        frame.extend_from_slice(&mask);
        for (i, &b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i & 3]);
        }
        self.stream.write_all(&frame)?;
        self.stream.flush()
    }
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn loopback_websocket_handshake_and_text_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(sock.try_clone().expect("clone"));
            let mut line = String::new();
            loop {
                line.clear();
                let n = reader.read_line(&mut line).expect("read hdr");
                if n == 0 || line == "\r\n" {
                    break;
                }
            }
            let resp = "HTTP/1.1 101 Switching Protocols\r\n\
                        Upgrade: websocket\r\n\
                        Connection: Upgrade\r\n\
                        Sec-WebSocket-Accept: dummy\r\n\r\n";
            sock.write_all(resp.as_bytes()).expect("write 101");

            // Read masked text frame from client
            let mut hdr = [0u8; 2];
            sock.read_exact(&mut hdr).expect("read frame hdr");
            let len = (hdr[1] & 0x7f) as usize;
            let mut mask = [0u8; 4];
            sock.read_exact(&mut mask).expect("read mask");
            let mut data = vec![0u8; len];
            sock.read_exact(&mut data).expect("read payload");
            for (i, b) in data.iter_mut().enumerate() {
                *b ^= mask[i & 3];
            }
            let text = String::from_utf8(data).expect("utf8");
            assert_eq!(text, r#"{"type":"command","command":"get_state"}"#);

            // Send unmasked server text frame back
            let reply = br#"{"type":"auth_state","logged_in":true}"#;
            let mut out = vec![0x81u8, reply.len() as u8];
            out.extend_from_slice(reply);
            sock.write_all(&out).expect("write reply");
        });

        let mut client = WsClient::connect(addr, Duration::from_secs(2)).expect("connect");
        client
            .send_text(r#"{"type":"command","command":"get_state"}"#)
            .expect("send");
        let got = client.read_text().expect("read");
        assert_eq!(
            got,
            WsRead::Text(r#"{"type":"auth_state","logged_in":true}"#.into())
        );
        server.join().expect("server join");
    }
}
