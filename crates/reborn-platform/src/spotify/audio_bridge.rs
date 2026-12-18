//! Y2Reborn-side Unix domain socket audio bridge for `libpulse.so.0` (`pulse_shim.c`).
use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

const Y2_MAGIC: u8 = 0x59;
const Y2_CMD_OPEN: u8 = 1;
const Y2_CMD_PCM: u8 = 2;
const Y2_CMD_FLUSH: u8 = 3;
const Y2_CMD_CORK: u8 = 4;
const Y2_CMD_VOLUME: u8 = 5;
const Y2_CMD_CLOSE: u8 = 6;
const MAX_PAYLOAD_BYTES: usize = 256 * 1024;

/// Audio stream events received from `libpulse.so.0` inside Soloist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeEvent {
    Open { rate: u32, channels: u16 },
    Pcm(Vec<u8>),
    Flush,
    Cork(bool),
    Volume(u32),
    Close,
}

/// Shared timing feedback written by Y2Reborn's audio sink and read by the bridge
/// to send back accurate hardware delay and rendered byte count to `libpulse.so.0`.
#[derive(Debug, Default)]
pub struct BridgeTiming {
    pub sink_usec: AtomicU64,
}

/// Manages the local Unix socket server receiving PCM from `pulse_shim.c`.
pub struct AudioBridge {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    pub timing: Arc<BridgeTiming>,
    pub events: Receiver<BridgeEvent>,
    thread: Option<JoinHandle<()>>,
}

struct BridgeWorker {
    listener: UnixListener,
    stop: Arc<AtomicBool>,
    timing: Arc<BridgeTiming>,
    tx: SyncSender<BridgeEvent>,
}

impl AudioBridge {
    pub fn bind(path: &Path) -> io::Result<Self> {
        if path.exists() {
            let _ = std::fs::remove_file(path);
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let listener = UnixListener::bind(path)?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let timing = Arc::new(BridgeTiming::default());
        let (tx, events) = sync_channel(4);
        let worker = BridgeWorker {
            listener,
            stop: Arc::clone(&stop),
            timing: Arc::clone(&timing),
            tx,
        };
        let thread = thread::Builder::new()
            .name("spotify-audio-bridge".into())
            .spawn(move || worker.run())?;
        Ok(Self {
            path: path.to_path_buf(),
            stop,
            timing,
            events,
            thread: Some(thread),
        })
    }

    pub fn socket_path(&self) -> &Path {
        &self.path
    }
}

impl Drop for AudioBridge {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Release a producer blocked on a full PCM queue before joining it.
        let (_, empty) = sync_channel(1);
        drop(std::mem::replace(&mut self.events, empty));
        let _ = UnixStream::connect(&self.path);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

impl BridgeWorker {
    fn run(self) {
        while !self.stop.load(Ordering::Acquire) {
            match self.listener.accept() {
                Ok((stream, _)) => self.serve_client(stream),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(25));
                }
                Err(_) => break,
            }
        }
    }

    fn serve_client(&self, mut stream: UnixStream) {
        let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(100)));
        let mut hdr = [0u8; 8];
        let mut received: u64 = 0;

        while !self.stop.load(Ordering::Acquire) {
            match stream.read_exact(&mut hdr) {
                Ok(()) => {}
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut =>
                {
                    continue;
                }
                Err(_) => break,
            }
            if hdr[0] != Y2_MAGIC {
                break;
            }
            let cmd = hdr[1];
            let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
            if len > MAX_PAYLOAD_BYTES {
                break;
            }
            let mut payload = vec![0u8; len];
            if len > 0 && stream.read_exact(&mut payload).is_err() {
                break;
            }

            let event = match cmd {
                Y2_CMD_OPEN if payload.len() >= 6 => {
                    let rate = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                    let channels = u16::from_le_bytes([payload[4], payload[5]]);
                    Some(BridgeEvent::Open { rate, channels })
                }
                Y2_CMD_PCM => {
                    // Count bytes per socket, across track, seek and output changes.
                    received = received.saturating_add(payload.len() as u64);
                    self.send_timing(&mut stream, received);
                    Some(BridgeEvent::Pcm(payload))
                }
                Y2_CMD_FLUSH => {
                    self.send_timing(&mut stream, received);
                    Some(BridgeEvent::Flush)
                }
                Y2_CMD_CORK if payload.len() >= 4 => {
                    let corked =
                        u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]) != 0;
                    Some(BridgeEvent::Cork(corked))
                }
                Y2_CMD_VOLUME if payload.len() >= 4 => {
                    let vol = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                    Some(BridgeEvent::Volume(vol))
                }
                Y2_CMD_CLOSE => Some(BridgeEvent::Close),
                _ => None,
            };

            if let Some(ev) = event {
                if self.tx.send(ev).is_err() {
                    return;
                }
            }
        }
        let _ = self.tx.send(BridgeEvent::Close);
    }

    fn send_timing(&self, stream: &mut UnixStream, received: u64) {
        let mut reply = [0u8; 16];
        reply[0..8].copy_from_slice(&self.timing.sink_usec.load(Ordering::Relaxed).to_le_bytes());
        reply[8..16].copy_from_slice(&received.to_le_bytes());
        let _ = stream.write_all(&reply);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_receives_open_pcm_flush_cork_and_close() {
        let sock = std::env::temp_dir().join(format!("y2_bridge_test_{}.sock", std::process::id()));
        let bridge = AudioBridge::bind(&sock).expect("bind bridge");
        bridge.timing.sink_usec.store(45_000, Ordering::Relaxed);

        let mut client = UnixStream::connect(&sock).expect("connect");
        let send = |c: &mut UnixStream, cmd: u8, payload: &[u8]| {
            let mut hdr = [0u8; 8];
            hdr[0] = Y2_MAGIC;
            hdr[1] = cmd;
            hdr[4..8].copy_from_slice(&(payload.len() as u32).to_le_bytes());
            c.write_all(&hdr).expect("hdr");
            if !payload.is_empty() {
                c.write_all(payload).expect("payload");
            }
        };

        let mut open = [0u8; 8];
        open[0..4].copy_from_slice(&44_100u32.to_le_bytes());
        open[4..6].copy_from_slice(&2u16.to_le_bytes());
        open[6..8].copy_from_slice(&1u16.to_le_bytes());
        send(&mut client, Y2_CMD_OPEN, &open);
        send(&mut client, Y2_CMD_PCM, &[1, 2, 3, 4]);
        send(&mut client, Y2_CMD_FLUSH, &[]);
        send(&mut client, Y2_CMD_CORK, &1u32.to_le_bytes());
        send(&mut client, Y2_CMD_CLOSE, &[]);
        let mut timing = [0; 32];
        assert!(client.read_exact(&mut timing).is_ok());
        for reply in timing.as_chunks::<16>().0 {
            assert_eq!(&reply[..8], &45_000u64.to_le_bytes());
            assert_eq!(&reply[8..], &4u64.to_le_bytes());
        }

        assert_eq!(
            bridge
                .events
                .recv_timeout(Duration::from_secs(2))
                .expect("open"),
            BridgeEvent::Open {
                rate: 44_100,
                channels: 2
            }
        );
        assert_eq!(
            bridge
                .events
                .recv_timeout(Duration::from_secs(2))
                .expect("pcm"),
            BridgeEvent::Pcm(vec![1, 2, 3, 4])
        );
        assert_eq!(
            bridge
                .events
                .recv_timeout(Duration::from_secs(2))
                .expect("flush"),
            BridgeEvent::Flush
        );
        assert_eq!(
            bridge
                .events
                .recv_timeout(Duration::from_secs(2))
                .expect("cork"),
            BridgeEvent::Cork(true)
        );
        assert_eq!(
            bridge
                .events
                .recv_timeout(Duration::from_secs(2))
                .expect("close"),
            BridgeEvent::Close
        );
    }
}
