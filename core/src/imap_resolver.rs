//! At most one system resolver call and one queued hostname per process. A
//! timed-out caller never joins uninterruptible getaddrinfo or spawns another
//! worker; abandoned queued requests are discarded before resolution.
use crate::remote_work::{RemoteControl, RemoteFailure};
use std::{
    io,
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    sync::{
        LazyLock,
        mpsc::{self, SyncSender, TrySendError},
    },
    time::Duration,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
struct Request {
    host: String,
    port: u16,
    control: RemoteControl,
    reply: SyncSender<io::Result<Vec<SocketAddr>>>,
}
struct Resolver {
    sender: SyncSender<Request>,
}
impl Resolver {
    fn new(
        resolve: impl Fn(&str, u16) -> io::Result<Vec<SocketAddr>> + Send + 'static,
    ) -> io::Result<Self> {
        let (sender, receiver) = mpsc::sync_channel::<Request>(1);
        std::thread::Builder::new()
            .name("heed-imap-resolver".into())
            .spawn(move || {
                while let Ok(request) = receiver.recv() {
                    if request.control.check().is_err() {
                        continue;
                    }
                    let result = resolve(&request.host, request.port);
                    let _ = request.reply.send(result);
                }
            })?;
        Ok(Self { sender })
    }
    fn resolve(&self, host: &str, port: u16, control: &RemoteControl) -> Result<Vec<SocketAddr>> {
        control.check()?;
        let (reply, receiver) = mpsc::sync_channel(1);
        let request = Request {
            host: host.into(),
            port,
            control: control.clone(),
            reply,
        };
        match self.sender.try_send(request) {
            Ok(()) => {}
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                return Err(RemoteFailure::ResolverBusy.into());
            }
        }
        loop {
            let remaining = control.remaining()?.min(Duration::from_millis(25));
            match receiver.recv_timeout(remaining) {
                Ok(result) => {
                    control.check()?;
                    return Ok(result?);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    control.check()?;
                    return Err(RemoteFailure::ResolverBusy.into());
                }
            }
        }
    }
}
pub(crate) fn resolve(host: &str, port: u16, control: &RemoteControl) -> Result<Vec<SocketAddr>> {
    control.check()?;
    if host.is_empty() || host.len() > 1024 || host.contains('\0') {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid IMAP host").into());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    static RESOLVER: LazyLock<io::Result<Resolver>> = LazyLock::new(|| {
        Resolver::new(|host, port| Ok((host, port).to_socket_addrs()?.take(64).collect()))
    });
    RESOLVER
        .as_ref()
        .map_err(|_| RemoteFailure::ResolverBusy)?
        .resolve(host, port, control)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Arc, time::Instant};
    #[test]
    fn stalled_resolver_has_bounded_callers_queue_and_worker_count() {
        let (entered, observed) = mpsc::sync_channel(1);
        let (release, wait) = mpsc::sync_channel(1);
        let resolver = Arc::new(
            Resolver::new(move |_, port| {
                entered.send(()).unwrap();
                wait.recv().unwrap();
                Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))])
            })
            .unwrap(),
        );
        let first = Arc::clone(&resolver);
        let started = Instant::now();
        let task = std::thread::spawn(move || {
            first
                .resolve(
                    "synthetic.invalid",
                    143,
                    &RemoteControl::new(Duration::from_millis(150)),
                )
                .unwrap_err()
                .downcast::<RemoteFailure>()
                .unwrap()
        });
        observed.recv_timeout(Duration::from_secs(1)).unwrap();
        let cancelled = RemoteControl::new(Duration::from_secs(2));
        resolver
            .sender
            .try_send(Request {
                host: "queued.invalid".into(),
                port: 143,
                control: cancelled.clone(),
                reply: mpsc::sync_channel(1).0,
            })
            .unwrap_or_else(|_| panic!("pending slot should be free"));
        cancelled.cancel();
        assert_eq!(*task.join().unwrap(), RemoteFailure::DeadlineExceeded);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(matches!(
            resolver
                .resolve(
                    "busy.invalid",
                    143,
                    &RemoteControl::new(Duration::from_secs(1))
                )
                .unwrap_err()
                .downcast_ref(),
            Some(RemoteFailure::ResolverBusy)
        ));
        release.send(()).unwrap(); // The only native call is allowed to finish; abandoned queue is skipped.
    }
}

#[cfg(test)]
mod cancellation_tests {
    use super::*;
    use std::{sync::Arc, time::Instant};
    #[test]
    fn cancelling_a_dns_caller_does_not_wait_for_the_native_resolver() {
        let (entered, observed) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let resolver = Arc::new(
            Resolver::new(move |_, port| {
                entered.send(()).unwrap();
                wait.recv().unwrap();
                Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))])
            })
            .unwrap(),
        );
        let control = RemoteControl::new(Duration::from_secs(5));
        let token = control.clone();
        let call = std::thread::spawn(move || {
            resolver
                .resolve("cancel.invalid", 143, &token)
                .unwrap_err()
                .downcast::<RemoteFailure>()
                .unwrap()
        });
        observed.recv_timeout(Duration::from_secs(1)).unwrap();
        let now = Instant::now();
        control.cancel();
        assert_eq!(*call.join().unwrap(), RemoteFailure::Cancelled);
        assert!(now.elapsed() < Duration::from_millis(250));
        release.send(()).unwrap();
    }
}
