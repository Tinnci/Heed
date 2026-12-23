//! Parent-owned loopback channel: control stays independent of a busy stdio RPC.
use crate::protocol::{read_frame, write_response};
use serde_json::{Value, json};
use std::{
    io::Write,
    net::{Shutdown, SocketAddr, TcpStream},
    thread,
    time::Duration,
};

pub struct ControlChannel {
    socket: TcpStream,
    thread: Option<thread::JoinHandle<()>>,
}
impl Drop for ControlChannel {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(Shutdown::Both);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
pub fn start(
    mut response: impl FnMut(&[u8]) -> Value + Send + 'static,
) -> std::io::Result<Option<ControlChannel>> {
    let Some(address) = std::env::var_os("HEED_CONTROL_ADDRESS") else {
        return Ok(None);
    };
    let address: SocketAddr = address
        .to_str()
        .and_then(|a| a.parse().ok())
        .filter(|a: &SocketAddr| a.ip().is_loopback())
        .ok_or_else(|| std::io::Error::other("invalid parent control address"))?;
    let token = std::env::var("HEED_CONTROL_TOKEN").map_err(std::io::Error::other)?;
    if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(std::io::Error::other("invalid parent control token"));
    }
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(3))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    stream.write_all(token.as_bytes())?;
    // Parent owns this connected socket; Drop interrupts idle/partial reads.
    let socket = stream.try_clone()?;
    let thread = thread::spawn(move || {
        while let Ok(Some(frame)) = read_frame(&mut stream) {
            let request = serde_json::from_slice::<Value>(&frame).unwrap_or(Value::Null);
            let reply = if matches!(
                request["method"].as_str(),
                Some(
                    "cancel_remote_work"
                        | "cancel_index_jobs"
                        | "cancel_analysis_job"
                        | "get_analysis_status"
                        | "get_runtime_status"
                        | "get_background_indexing"
                        | "set_background_indexing"
                )
            ) {
                response(&frame)
            } else {
                json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32601,"message":"control method unavailable"}})
            };
            if write_response(&mut stream, &reply).is_err() {
                break;
            }
        }
    });
    Ok(Some(ControlChannel {
        socket,
        thread: Some(thread),
    }))
}
