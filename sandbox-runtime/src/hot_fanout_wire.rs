//! Bounded request/reply framing after the Firecracker Unix socket connection.
use std::borrow::Borrow;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

const MAX_MESSAGE: usize = 16 * 1024;
const MAX_ACK_BYTES: usize = 16;
const CONNECT: &[u8] = b"CONNECT 770\n";

pub(crate) fn time_left(deadline: Instant) -> io::Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "hot fan-out control deadline",
        ));
    }
    Ok(remaining)
}

struct DeadlineStream<S> {
    stream: S,
    deadline: Instant,
}

impl<S: Borrow<UnixStream> + Read> Read for DeadlineStream<S> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.stream
            .borrow()
            .set_read_timeout(Some(time_left(self.deadline)?))?;
        self.stream.read(bytes)
    }
}

impl<S: Borrow<UnixStream> + Write> Write for DeadlineStream<S> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.stream
            .borrow()
            .set_write_timeout(Some(time_left(self.deadline)?))?;
        self.stream.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        time_left(self.deadline)?;
        self.stream.flush()
    }
}

fn acknowledgement<R: BufRead>(reader: &mut R) -> io::Result<()> {
    let mut line = Vec::with_capacity(MAX_ACK_BYTES);
    reader
        .by_ref()
        .take(MAX_ACK_BYTES as u64)
        .read_until(b'\n', &mut line)?;
    if !line.ends_with(b"\n") {
        if line.len() < MAX_ACK_BYTES {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        }
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Firecracker vsock acknowledgement",
        ));
    }
    let port = line[..line.len() - 1]
        .strip_prefix(b"OK ")
        .and_then(|digits| std::str::from_utf8(digits).ok())
        .filter(|digits| {
            !digits.starts_with('0') && digits.bytes().all(|byte| byte.is_ascii_digit())
        })
        .and_then(|digits| digits.parse::<u32>().ok());
    if port.is_some_and(|port| port > 0) {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "Firecracker vsock acknowledgement",
    ))
}

pub(crate) fn request_length(request: &[u8]) -> io::Result<[u8; 4]> {
    u32::try_from(request.len())
        .ok()
        .filter(|_| (1..=MAX_MESSAGE).contains(&request.len()))
        .map(u32::to_be_bytes)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "hot fan-out request size"))
}

pub(crate) fn exchange(
    stream: &mut UnixStream,
    request: &[u8],
    deadline: Instant,
    on_sent: impl FnOnce(),
) -> io::Result<Vec<u8>> {
    let mut reader = start_request(stream, request, deadline)?;
    on_sent();
    response_frame(&mut reader)
}

fn start_request<S: Borrow<UnixStream> + Read + Write>(
    stream: S,
    request: &[u8],
    deadline: Instant,
) -> io::Result<BufReader<DeadlineStream<S>>> {
    let length = request_length(request)?;
    let mut reader = BufReader::new(DeadlineStream { stream, deadline });
    reader.get_mut().write_all(CONNECT)?;
    acknowledgement(&mut reader)?;
    reader.get_mut().write_all(&length)?;
    reader.get_mut().write_all(request)?;
    Ok(reader)
}

fn response_frame<S: Borrow<UnixStream> + Read>(
    reader: &mut BufReader<DeadlineStream<S>>,
) -> io::Result<Vec<u8>> {
    time_left(reader.get_ref().deadline)?;
    let mut length = [0; 4];
    reader.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if !(1..=MAX_MESSAGE).contains(&length) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "hot fan-out response size",
        ));
    }
    let mut response = vec![0; length];
    reader.read_exact(&mut response)?;
    Ok(response)
}

/// Original VM-private half-duplex material exchange. One absolute deadline
/// covers the request, every payload read and write, and confirmation.
pub struct HotFanoutMaterialStream {
    reader: BufReader<DeadlineStream<UnixStream>>,
}

impl HotFanoutMaterialStream {
    pub(crate) fn start(
        stream: UnixStream,
        request: &[u8],
        deadline: Instant,
    ) -> io::Result<Self> {
        let reader = start_request(stream, request, deadline)?;
        Ok(Self { reader })
    }

    /// Read the bounded control reply prior to download or after upload.
    ///
    /// # Errors
    /// An invalid frame, EOF or timeout does not confirm the original work.
    pub fn reply(&mut self) -> io::Result<Vec<u8>> {
        response_frame(&mut self.reader)
    }

    // Legacy EOF contract coverage. Production import uses the v2 explicit
    // end frame because Firecracker closes both directions on host EOF.
    #[cfg(test)]
    fn finish_upload(&self) -> io::Result<()> {
        time_left(self.reader.get_ref().deadline)?;
        self.reader
            .get_ref()
            .stream
            .shutdown(std::net::Shutdown::Write)
    }
}

impl Read for HotFanoutMaterialStream {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        time_left(self.reader.get_ref().deadline)?;
        self.reader.read(bytes)
    }
}

impl Write for HotFanoutMaterialStream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.reader.get_mut().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.reader.get_mut().flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(2)
    }

    #[test]
    fn checkpoint_stream_reads_export_and_confirms_half_closed_import() {
        let (host, mut peer) = UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let server = std::thread::spawn(move || {
            let mut connect = [0; CONNECT.len()];
            peer.read_exact(&mut connect).unwrap();
            assert_eq!(connect, CONNECT);
            peer.write_all(b"OK 1\n").unwrap();
            let mut request = [0; 6];
            peer.read_exact(&mut request).unwrap();
            assert_eq!(&request, b"\0\0\0\x02{}");
            peer.write_all(b"\0\0\0\x02[]raw").unwrap();
            let mut payload = Vec::new();
            peer.read_to_end(&mut payload).unwrap();
            assert_eq!(payload, b"manifest-and-bytes");
            peer.write_all(b"\0\0\0\x02{}").unwrap();
        });
        let mut stream = HotFanoutMaterialStream::start(host, b"{}", deadline()).unwrap();
        assert_eq!(stream.reply().unwrap(), b"[]");
        let mut bytes = [0; 3];
        stream.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"raw");
        stream.write_all(b"manifest-and-bytes").unwrap();
        stream.finish_upload().unwrap();
        assert_eq!(stream.reply().unwrap(), b"{}");
        server.join().unwrap();
    }

    #[test]
    fn sends_a_single_request_after_connect_and_reads_exact_reply_bytes() {
        let (mut host, mut peer) = UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let (received, hold) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let mut connect = [0; CONNECT.len()];
            peer.read_exact(&mut connect).unwrap();
            assert_eq!(connect, CONNECT);
            peer.write_all(b"OK 1073741824\n").unwrap();
            let mut request = [0; 6];
            peer.read_exact(&mut request).unwrap();
            assert_eq!(&request, b"\0\0\0\x02{}");
            peer.write_all(b"\0\0\0\x02[]").unwrap();
            hold.recv_timeout(Duration::from_secs(2)).unwrap();
        });
        let mut sent = 0;
        let response = exchange(&mut host, b"{}", deadline(), || sent += 1);
        assert_eq!(sent, 1);
        received.send(()).unwrap();
        server.join().unwrap();
        assert_eq!(response.unwrap(), b"[]");
    }

    #[test]
    fn refuses_invalid_acknowledgement_and_oversized_reply_without_raw_details() {
        for (bytes, expected) in [
            (
                b"guest secret\n".as_slice(),
                "Firecracker vsock acknowledgement",
            ),
            (
                b"OK 1073741824\n\xff\xff\xff\xff",
                "hot fan-out response size",
            ),
        ] {
            let (mut host, mut peer) = UnixStream::pair().unwrap();
            peer.write_all(bytes).unwrap();
            let mut sent = false;
            let error = exchange(&mut host, b"{}", deadline(), || sent = true).unwrap_err();
            assert_eq!(sent, expected == "hot fan-out response size");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(error.to_string(), expected);
        }
    }

    #[test]
    fn refuses_empty_or_oversized_requests_and_checks_original_deadline() {
        let (mut host, _peer) = UnixStream::pair().unwrap();
        assert_eq!(
            exchange(&mut host, &[], deadline(), || panic!(
                "empty request was sent"
            ))
            .unwrap_err()
            .kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(request_length(&vec![0; MAX_MESSAGE + 1]).is_err());
        assert_eq!(
            exchange(&mut host, b"{}", Instant::now(), || panic!(
                "expired request was sent"
            ))
            .unwrap_err()
            .kind(),
            io::ErrorKind::TimedOut
        );
    }

    #[test]
    fn buffered_acknowledgement_preserves_pipelined_body_and_enforces_limits() {
        let (host, mut peer) = UnixStream::pair().unwrap();
        peer.write_all(b"OK 7\n\0\0\0\x02[]raw").unwrap();
        peer.shutdown(std::net::Shutdown::Write).unwrap();
        let mut stream = HotFanoutMaterialStream::start(host, b"{}", deadline()).unwrap();
        assert_eq!(stream.reply().unwrap(), b"[]");
        let mut rest = Vec::new();
        stream.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"raw");

        let (mut host, mut peer) = UnixStream::pair().unwrap();
        peer.write_all(b"OK 1234567890123\n").unwrap();
        let err = exchange(&mut host, b"{}", deadline(), || {}).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        let (mut host, mut peer) = UnixStream::pair().unwrap();
        peer.write_all(b"OK 12345678901234").unwrap();
        let err = exchange(&mut host, b"{}", deadline(), || {}).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        let (mut host, mut peer) = UnixStream::pair().unwrap();
        peer.write_all(b"OK 1").unwrap();
        peer.shutdown(std::net::Shutdown::Write).unwrap();
        let err = exchange(&mut host, b"{}", deadline(), || {}).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }
}
