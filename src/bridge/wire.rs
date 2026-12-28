//! One authenticated loopback stream. Each request consumes at most one
//! latest frame, so a paused debugger cannot build a queue of old pictures.
use super::process::Endpoint;
use crate::{
    receiver::{Event, QualityMode, QualityTier},
    video::FrameInfo,
};
use anyhow::{ensure, Result};
use hmac::{Hmac, Mac};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{net::Ipv4Addr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

pub const IO_TIMEOUT: Duration = Duration::from_secs(5);
const MAGIC: &[u8] = b"LumaPort/1";
const HEADER_LIMIT: usize = 16 * 1024;
const SOCKET_BUFFER: usize = 8 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
pub enum Request {
    Next {
        quality: QualityMode,
        confirm: Option<u64>,
    },
    Stop,
}

#[derive(Serialize, Deserialize)]
pub struct Snapshot {
    pub session: u64,
    pub compatibility: bool,
    pub confirmed: bool,
    pub phase: Event,
    pub model: Option<String>,
    pub quality: QualityMode,
    pub tier: QualityTier,
    pub frame: Option<FrameInfo>,
}

// The nonce on each end prevents reusing a captured handshake. No MCP,
// pairing or board credential is needed by the local transport.
fn proof(token: &str, role: u8, client: &[u8], server: &[u8]) -> Hmac<sha2::Sha256> {
    let mut mac = Hmac::new_from_slice(token.as_bytes()).expect("HMAC key");
    mac.update(MAGIC);
    mac.update(&[role]);
    mac.update(client);
    mac.update(server);
    mac
}

pub async fn connect(endpoint: &Endpoint) -> Result<TcpStream> {
    timeout(IO_TIMEOUT, async {
        let mut io = TcpStream::connect((Ipv4Addr::LOCALHOST, endpoint.port)).await?;
        io.set_nodelay(true)?;
        // A portrait frame spans several MiB. Larger buffers reduce wakeups
        // on Windows. The protocol still allows only one frame in flight.
        let _ = socket2::SockRef::from(&io).set_recv_buffer_size(SOCKET_BUFFER);
        let client = rand::random::<[u8; 16]>();
        io.write_all(&client).await?;
        let mut reply = [0; 48];
        io.read_exact(&mut reply).await?;
        let (server, signature) = reply.split_at(16);
        proof(&endpoint.token, b'S', &client, server).verify_slice(signature)?;
        let mac = proof(&endpoint.token, b'C', &client, server);
        io.write_all(&mac.finalize().into_bytes()).await?;
        Ok(io)
    })
    .await?
}

pub async fn authenticate(io: &mut TcpStream, token: &str) -> Result<()> {
    io.set_nodelay(true)?;
    let mut client = [0; 16];
    io.read_exact(&mut client).await?;
    let server = rand::random::<[u8; 16]>();
    let mac = proof(token, b'S', &client, &server);
    io.write_all(&server).await?;
    io.write_all(&mac.finalize().into_bytes()).await?;
    let mut signature = [0; 32];
    io.read_exact(&mut signature).await?;
    proof(token, b'C', &client, &server).verify_slice(&signature)?;
    let _ = socket2::SockRef::from(&*io).set_send_buffer_size(SOCKET_BUFFER);
    Ok(())
}

pub async fn send(io: &mut TcpStream, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() <= HEADER_LIMIT, "receiver header too large");
    io.write_u32(bytes.len() as u32).await?;
    io.write_all(&bytes).await?;
    Ok(())
}

pub async fn read<T: DeserializeOwned>(io: &mut TcpStream) -> Result<T> {
    let n = io.read_u32().await? as usize;
    ensure!(n <= HEADER_LIMIT, "invalid receiver header");
    let mut bytes = vec![0; n];
    io.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub async fn pixels(io: &mut TcpStream, frame: &FrameInfo) -> Result<Vec<u8>> {
    let (w, h) = frame.size;
    ensure!(
        (1..=4096).contains(&w) && (1..=4096).contains(&h) && w * h <= 4096 * 2160,
        "invalid receiver dimensions"
    );
    let len = (w * h * 3) as usize;
    let mut rgb = Vec::with_capacity(len);
    let mut body = io.take(len as u64);
    while rgb.len() < len {
        ensure!(
            body.read_buf(&mut rgb).await? != 0,
            "incomplete receiver frame"
        );
    }
    Ok(rgb)
}
