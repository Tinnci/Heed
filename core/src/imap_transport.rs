//! IMAP socket and TLS I/O share one cancellable wall-time budget.
use crate::remote_work::RemoteControl;
use imap::{Client, Connection, ConnectionMode};
use imap_proto::{Capability, Response, Status};
use std::error::Error;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::mpsc;
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[cfg(test)]
pub(crate) fn connect(
    host: &str,
    port: u16,
    mode: ConnectionMode,
    timeout: Duration,
) -> Result<Client<Connection>> {
    connect_controlled(host, port, mode, timeout, &RemoteControl::new(timeout))
}
pub(crate) fn connect_controlled(
    host: &str,
    port: u16,
    mode: ConnectionMode,
    timeout: Duration,
    control: &RemoteControl,
) -> Result<Client<Connection>> {
    connect_controlled_with_tls(host, port, mode, timeout, control, |tcp| {
        Ok(Box::new(native_tls::TlsConnector::new()?.connect(host, tcp)?) as Connection)
    })
}
#[cfg(test)]
fn connect_with_tls(
    host: &str,
    port: u16,
    mode: ConnectionMode,
    timeout: Duration,
    tls: impl FnOnce(TcpStream) -> Result<Connection>,
) -> Result<Client<Connection>> {
    connect_controlled_with_tls(host, port, mode, timeout, &RemoteControl::new(timeout), tls)
}

// Leave native platform trust and the TLS socket type intact; tests supply a
// process-local CA through this same path without altering system trust.
fn connect_controlled_with_tls(
    host: &str,
    port: u16,
    mode: ConnectionMode,
    timeout: Duration,
    control: &RemoteControl,
    tls: impl FnOnce(TcpStream) -> Result<Connection>,
) -> Result<Client<Connection>> {
    control.result((|| {
        let addresses = crate::imap_resolver::resolve(host, port, control)?;
        let connect_deadline = Instant::now() + timeout.min(control.remaining()?);
        let mut last_error = io::Error::new(io::ErrorKind::AddrNotAvailable, "no IMAP addresses");
        let mut connected = None;
        for address in addresses {
            match connect_address(address, connect_deadline, control) {
                Ok(stream) => {
                    connected = Some(stream);
                    break;
                }
                Err(error) => {
                    control.check()?;
                    last_error = error;
                }
            }
        }
        let tcp = connected.ok_or(last_error)?;
        tcp.set_read_timeout(Some(timeout))?;
        tcp.set_write_timeout(Some(timeout))?;
        // Own the watchdog before any greeting/STARTTLS/TLS I/O. Socket shutdown
        // interrupts even a blocking native TLS call or a continuously trickling peer.
        let watch = SocketWatch::new(&tcp, control.clone())?;
        let mut greeting_read = false;
        let stream: Connection = match mode {
            ConnectionMode::Plaintext => Box::new(tcp),
            ConnectionMode::Tls => tls(tcp)?,
            ConnectionMode::StartTls => {
                let mut client = Client::new(tcp);
                client.set_response_limit(64 * 1024);
                client.read_greeting()?;
                if !client
                    .capabilities()?
                    .has(&Capability::Atom("STARTTLS".into()))
                {
                    return Err(imap::Error::StartTlsNotAvailable.into());
                }
                let mut tcp = client.into_inner()?;
                request_starttls(&mut tcp)?;
                let stream = tls(tcp)?;
                greeting_read = true;
                stream
            }
            _ => {
                return Err(
                    io::Error::new(io::ErrorKind::InvalidInput, "unsupported IMAP mode").into(),
                );
            }
        };
        control.check()?;
        let connection: Connection = Box::new(ControlledConnection {
            stream,
            control: control.clone(),
            _watch: watch,
        });
        let mut client = Client::new(connection);
        client.set_response_limit(64 * 1024 * 1024);
        if greeting_read {
            client.greeting_read = true;
        } else {
            client.read_greeting()?;
        }
        Ok(client)
    })())
}

// One nonblocking connect per address; polling never restarts the handshake or
// imposes an artificial short RTT limit. Dropping a cancelled socket closes it.
fn connect_address(
    address: SocketAddr,
    deadline: Instant,
    control: &RemoteControl,
) -> io::Result<TcpStream> {
    use socket2::{Domain, Protocol, Socket, Type};
    control.check().map_err(|f| f.io())?;
    let socket = Socket::new(
        Domain::for_address(address),
        Type::STREAM,
        Some(Protocol::TCP),
    )?;
    socket.set_nonblocking(true)?;
    if let Err(error) = socket.connect(&address.into()) {
        let pending = error.kind() == io::ErrorKind::WouldBlock || {
            #[cfg(unix)]
            {
                matches!(
                    error.raw_os_error(),
                    Some(libc::EINPROGRESS) | Some(libc::EALREADY)
                )
            }
            #[cfg(not(unix))]
            {
                matches!(error.raw_os_error(), Some(10035 | 10036 | 10037))
            }
        };
        if !pending {
            return Err(error);
        }
    }
    loop {
        control.check().map_err(|f| f.io())?;
        if let Some(error) = socket.take_error()? {
            return Err(error);
        }
        if socket.peer_addr().is_ok() {
            socket.set_nonblocking(false)?;
            return Ok(socket.into());
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "IMAP connect timed out",
            ));
        }
        std::thread::sleep(
            Duration::from_millis(25).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}

struct SocketWatch {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl SocketWatch {
    fn new(stream: &TcpStream, control: RemoteControl) -> io::Result<Self> {
        let stream = stream.try_clone()?;
        let (sender, receiver) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("heed-imap-deadline".into())
            .spawn(move || {
                loop {
                    let remaining = match control.remaining() {
                        Ok(remaining) => remaining,
                        Err(_) => {
                            let _ = stream.shutdown(Shutdown::Both);
                            break;
                        }
                    };
                    match receiver.recv_timeout(remaining.min(Duration::from_millis(25))) {
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        _ => break,
                    }
                }
            })?;
        Ok(Self {
            stop: Some(sender),
            thread: Some(thread),
        })
    }
}
impl Drop for SocketWatch {
    fn drop(&mut self) {
        if let Some(sender) = self.stop.take() {
            let _ = sender.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
struct ControlledConnection {
    stream: Connection,
    control: RemoteControl,
    _watch: SocketWatch,
}
impl ControlledConnection {
    fn io<T>(&self, result: io::Result<T>) -> io::Result<T> {
        self.control.check().map_err(|f| f.io())?;
        result
    }
}
impl imap::extensions::idle::SetReadTimeout for ControlledConnection {
    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> imap::error::Result<()> {
        self.stream.set_read_timeout(timeout)
    }
}
impl Read for ControlledConnection {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.control.check().map_err(|f| f.io())?;
        let result = self.stream.read(bytes);
        self.io(result)
    }
}
impl Write for ControlledConnection {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.control.check().map_err(|f| f.io())?;
        let result = self.stream.write(bytes);
        self.io(result)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.control.check().map_err(|f| f.io())?;
        let result = self.stream.flush();
        self.io(result)
    }
}

#[cfg(test)]
#[path = "imap_transport_socket_tests.rs"]
mod socket_tests;

fn request_starttls(stream: &mut (impl Read + Write)) -> Result<()> {
    const TAG: &str = "heed_starttls";
    stream.write_all(b"heed_starttls STARTTLS\r\n")?;
    stream.flush()?;
    let mut line = Vec::new();
    // Bound response memory and do not read ahead across the TLS boundary.
    for _ in 0..65_536 {
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        line.push(byte[0]);
        if !line.ends_with(b"\r\n") {
            continue;
        }
        match imap_proto::parser::parse_response(&line) {
            Ok(([], Response::Done { tag, status, .. }))
                if tag.0 == TAG && status == Status::Ok =>
            {
                return Ok(());
            }
            Ok((
                [],
                Response::Data {
                    status: Status::Ok, ..
                }
                | Response::Capabilities(_),
            )) => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "IMAP STARTTLS rejected or invalid response",
                )
                .into());
            }
        }
        line.clear();
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "IMAP STARTTLS response too large",
    )
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    struct Transcript {
        replies: Cursor<Vec<u8>>,
        command: Vec<u8>,
    }
    impl Read for Transcript {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            self.replies.read(bytes)
        }
    }
    impl Write for Transcript {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.command.write(bytes)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    fn transcript(replies: &[u8]) -> Transcript {
        Transcript {
            replies: Cursor::new(replies.to_vec()),
            command: Vec::new(),
        }
    }

    #[test]
    fn starttls_checks_tag_and_status_without_consuming_tls_bytes() {
        let reply = b"* OK preparing\r\nheed_starttls OK begin TLS\r\n";
        let mut wire = transcript(&[reply.as_slice(), b"TLS-BYTES"].concat());
        request_starttls(&mut wire).unwrap();
        assert_eq!(wire.replies.position(), reply.len() as u64);
        assert_eq!(wire.command, b"heed_starttls STARTTLS\r\n");
        for reply in [
            b"heed_starttls NO denied\r\n".as_slice(),
            b"heed_starttls BAD denied\r\n",
            b"other OK not our command\r\n",
            b"* BYE closing\r\n",
            b"+ unexpected continuation\r\n",
            b"malformed\r\n",
            b"heed_starttls OK truncated",
        ] {
            assert!(request_starttls(&mut transcript(reply)).is_err());
        }
        assert!(request_starttls(&mut transcript(&vec![b'x'; 65_537])).is_err());
    }
}
