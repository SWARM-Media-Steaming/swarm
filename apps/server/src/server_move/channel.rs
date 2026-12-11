//! The encrypted connection between the two computers.
//!
//! Nothing here is a home-made protocol. [SPAKE2] turns the code into a
//! 32-byte key that only someone who knew the code during this very
//! connection can hold, and leaves nothing a code can be guessed from
//! afterwards. That key is the pre-shared key of a [Noise] `NNpsk0` session,
//! which authenticates both ends and encrypts everything that follows. Magic
//! Wormhole's dilated connections use the same combination.
//!
//! The source proves the code first, so the destination can count wrong
//! guesses and gives nothing away to a wrong one.
//!
//! [SPAKE2]: https://docs.rs/spake2
//! [Noise]: https://noiseprotocol.org/noise.html

use super::wire::Message;
use super::{Code, MoveError, Tuning};
use sha2::{Digest, Sha256};
use snow::StatelessTransportState;
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};

/// Sent first, so two versions that cannot talk find out straight away.
const MAGIC: [u8; 8] = *b"SWARMMV1";
const NOISE: &str = "Noise_NNpsk0_25519_ChaChaPoly_SHA256";
const SOURCE: &[u8] = b"swarm server move: source";
const DESTINATION: &[u8] = b"swarm server move: destination";
const SPAKE_LEN: usize = 33;
/// File data per frame. Together with [`QUEUE`] this bounds memory use.
pub(super) const CHUNK: usize = 60 * 1024;
const QUEUE: usize = 8;

const CONTROL: u8 = 0;
const DATA: u8 = 1;
const PING: u8 = 2;

pub(super) enum Frame {
    Message(Message),
    Data(Vec<u8>),
}

enum Outgoing {
    Frame(u8, Vec<u8>),
    Flush(oneshot::Sender<()>),
}

pub(super) struct Channel {
    /// Names this connection at the SWARM service. Both ends derive the same
    /// value; nobody else can, and it reveals nothing about the keys.
    pub session: String,
    pub tx: Sender,
    pub rx: Receiver,
}

#[derive(Clone)]
pub(super) struct Sender(mpsc::Sender<Outgoing>);

impl Sender {
    pub async fn message(&self, message: &Message) -> Result<(), MoveError> {
        let body = serde_json::to_vec(message).expect("messages serialize");
        if body.len() > CHUNK {
            return Err(MoveError::failed(
                "A message to the other computer is too long.",
            ));
        }
        self.send(Outgoing::Frame(CONTROL, body)).await
    }

    pub async fn data(&self, data: Vec<u8>) -> Result<(), MoveError> {
        debug_assert!(data.len() <= CHUNK);
        self.send(Outgoing::Frame(DATA, data)).await
    }

    async fn send(&self, outgoing: Outgoing) -> Result<(), MoveError> {
        self.0.send(outgoing).await.map_err(|_| MoveError::Lost)
    }

    /// Wait until everything sent so far has left this computer.
    pub async fn flush(&self) -> Result<(), MoveError> {
        let (done, wait) = oneshot::channel();
        self.send(Outgoing::Flush(done)).await?;
        wait.await.map_err(|_| MoveError::Lost)
    }
}

pub(super) struct Receiver {
    frames: mpsc::Receiver<Result<Frame, MoveError>>,
    reader: tokio::task::JoinHandle<()>,
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

impl Receiver {
    pub async fn frame(&mut self) -> Result<Frame, MoveError> {
        match self.frames.recv().await {
            Some(Ok(Frame::Message(Message::Abort { reason }))) => Err(MoveError::Stopped(reason)),
            Some(frame) => frame,
            None => Err(MoveError::Lost),
        }
    }

    pub async fn message(&mut self) -> Result<Message, MoveError> {
        match self.frame().await? {
            Frame::Message(message) => Ok(message),
            Frame::Data(_) => Err(unexpected()),
        }
    }
}

pub(super) fn unexpected() -> MoveError {
    MoveError::failed("The other computer sent something unexpected.")
}

fn secure_failure<E>(_: E) -> MoveError {
    MoveError::failed("A secure connection could not be set up.")
}

/// Source: prove the code to the destination at the other end of `stream`.
pub(super) async fn connect(
    mut stream: TcpStream,
    code: &Code,
    tuning: &Tuning,
) -> Result<Channel, MoveError> {
    let handshake = async {
        let (spake, ours) = Spake2::<Ed25519Group>::start_a(
            &Password::new(code.secret()),
            &Identity::new(SOURCE),
            &Identity::new(DESTINATION),
        );
        stream.write_all(&MAGIC).await?;
        stream.write_all(&ours).await?;
        let mut theirs = [0u8; SPAKE_LEN];
        stream.read_exact(&mut theirs).await?;
        let key = spake.finish(&theirs).map_err(secure_failure)?;
        let prologue = [&MAGIC[..], &ours, &theirs].concat();
        let mut noise = noise(&key, &prologue)
            .build_initiator()
            .map_err(secure_failure)?;
        let mut buffer = [0u8; 1024];
        let n = noise
            .write_message(&[], &mut buffer)
            .map_err(secure_failure)?;
        write_frame(&mut stream, &buffer[..n]).await?;
        let reply = read_frame(&mut stream).await?;
        if reply.is_empty() {
            let left = stream.read_u8().await?;
            return Ok(Err(MoveError::WrongCode { left }));
        }
        noise
            .read_message(&reply, &mut buffer)
            .map_err(secure_failure)?;
        Ok::<_, Broken>(Ok(noise))
    };
    let noise = match tokio::time::timeout(tuning.handshake, handshake).await {
        Ok(Ok(noise)) => noise?,
        Ok(Err(Broken::Refused(error))) => return Err(error),
        Ok(Err(Broken::Io)) | Err(_) => {
            return Err(MoveError::failed(
                "The other computer did not answer. Check that it is still showing a code.",
            ))
        }
    };
    start(stream, noise, tuning)
}

/// Destination: check the code of whoever connected. A wrong guess takes one
/// off `attempts` before anything about it is checked.
pub(super) async fn accept(
    mut stream: TcpStream,
    code: &Code,
    attempts: &mut u8,
    tuning: &Tuning,
) -> Result<Channel, MoveError> {
    let handshake = async {
        let mut magic = [0u8; MAGIC.len()];
        stream.read_exact(&mut magic).await?;
        let mut theirs = [0u8; SPAKE_LEN];
        if magic != MAGIC {
            return Err(Broken::Io);
        }
        stream.read_exact(&mut theirs).await?;
        let (spake, ours) = Spake2::<Ed25519Group>::start_b(
            &Password::new(code.secret()),
            &Identity::new(SOURCE),
            &Identity::new(DESTINATION),
        );
        stream.write_all(&ours).await?;
        let key = spake.finish(&theirs).map_err(secure_failure)?;
        let prologue = [&MAGIC[..], &theirs, &ours].concat();
        let mut noise = noise(&key, &prologue)
            .build_responder()
            .map_err(secure_failure)?;
        let proof = read_frame(&mut stream).await?;
        // Whoever stops before this point has learned nothing about the code.
        if *attempts == 0 {
            return Err(Broken::Refused(MoveError::TooManyAttempts));
        }
        *attempts -= 1;
        let mut buffer = [0u8; 1024];
        if noise.read_message(&proof, &mut buffer).is_err() {
            stream.write_all(&[0, 0, *attempts]).await?;
            return Err(Broken::Refused(MoveError::WrongCode { left: *attempts }));
        }
        let n = noise
            .write_message(&[], &mut buffer)
            .map_err(secure_failure)?;
        write_frame(&mut stream, &buffer[..n]).await?;
        Ok::<_, Broken>(noise)
    };
    let noise = match tokio::time::timeout(tuning.handshake, handshake).await {
        Ok(Ok(noise)) => noise,
        Ok(Err(Broken::Refused(error))) => return Err(error),
        Ok(Err(Broken::Io)) | Err(_) => return Err(MoveError::Lost),
    };
    start(stream, noise, tuning)
}

/// Why a handshake stopped: the connection itself, or a decision.
enum Broken {
    Io,
    Refused(MoveError),
}

impl From<std::io::Error> for Broken {
    fn from(_: std::io::Error) -> Self {
        Self::Io
    }
}

impl From<MoveError> for Broken {
    fn from(error: MoveError) -> Self {
        Self::Refused(error)
    }
}

/// Binds the session to the key and to both SPAKE2 messages.
fn noise<'a>(key: &'a [u8], prologue: &'a [u8]) -> snow::Builder<'a> {
    snow::Builder::new(NOISE.parse().expect("a valid Noise pattern"))
        .psk(0, key)
        .prologue(prologue)
}

fn start(
    stream: TcpStream,
    noise: snow::HandshakeState,
    tuning: &Tuning,
) -> Result<Channel, MoveError> {
    let mut session = Sha256::new();
    session.update(b"swarm-move-session-v1");
    session.update(noise.get_handshake_hash());
    let noise = Arc::new(
        noise
            .into_stateless_transport_mode()
            .map_err(secure_failure)?,
    );
    let _ = stream.set_nodelay(true);
    let (read, write) = stream.into_split();
    let (tx, outgoing) = mpsc::channel(QUEUE);
    let (incoming, frames) = mpsc::channel(QUEUE);
    // Runs until every `Sender` is gone, so a last message still gets out.
    tokio::spawn(write_frames(
        write,
        Arc::clone(&noise),
        outgoing,
        tuning.keepalive,
        tuning.silence,
    ));
    let read = tokio::io::BufReader::with_capacity(2 * CHUNK, read);
    let reader = tokio::spawn(read_frames(read, noise, incoming, tuning.silence));
    Ok(Channel {
        session: hex::encode(session.finalize()),
        tx: Sender(tx),
        rx: Receiver { frames, reader },
    })
}

async fn write_frames(
    mut stream: impl AsyncWrite + Unpin,
    noise: Arc<StatelessTransportState>,
    mut outgoing: mpsc::Receiver<Outgoing>,
    keepalive: Duration,
    patience: Duration,
) {
    let mut nonce = 0u64;
    let mut frame = vec![0u8; 2 + CHUNK + 64];
    loop {
        let (kind, body) = match tokio::time::timeout(keepalive, outgoing.recv()).await {
            Ok(Some(Outgoing::Frame(kind, body))) => (kind, body),
            Ok(Some(Outgoing::Flush(done))) => {
                if stream.flush().await.is_ok() {
                    let _ = done.send(());
                }
                continue;
            }
            Ok(None) => break,
            Err(_) => (PING, Vec::new()),
        };
        let mut plain = Vec::with_capacity(body.len() + 1);
        plain.push(kind);
        plain.extend_from_slice(&body);
        let Ok(n) = noise.write_message(nonce, &plain, &mut frame[2..]) else {
            return;
        };
        nonce += 1;
        frame[..2].copy_from_slice(&(n as u16).to_be_bytes());
        let sent = tokio::time::timeout(patience, stream.write_all(&frame[..2 + n])).await;
        if !matches!(sent, Ok(Ok(()))) {
            return;
        }
    }
    let _ = stream.shutdown().await;
}

async fn read_frames(
    mut stream: impl AsyncRead + Unpin,
    noise: Arc<StatelessTransportState>,
    incoming: mpsc::Sender<Result<Frame, MoveError>>,
    silence: Duration,
) {
    let mut nonce = 0u64;
    loop {
        let sealed = match tokio::time::timeout(silence, read_frame(&mut stream)).await {
            Ok(Ok(sealed)) => sealed,
            _ => break,
        };
        let mut plain = vec![0u8; sealed.len()];
        // Anything altered, replayed, dropped or reordered fails here.
        let Ok(n) = noise.read_message(nonce, &sealed, &mut plain) else {
            break;
        };
        nonce += 1;
        plain.truncate(n);
        let frame = match plain.first() {
            Some(&PING) => continue,
            Some(&DATA) => Frame::Data(plain.split_off(1)),
            Some(&CONTROL) => match serde_json::from_slice(&plain[1..]) {
                Ok(message) => Frame::Message(message),
                Err(_) => break,
            },
            _ => break,
        };
        if incoming.send(Ok(frame)).await.is_err() {
            return;
        }
    }
    let _ = incoming.send(Err(MoveError::Lost)).await;
}

async fn write_frame(stream: &mut (impl AsyncWrite + Unpin), frame: &[u8]) -> std::io::Result<()> {
    let len = u16::try_from(frame.len()).map_err(std::io::Error::other)?;
    stream.write_u16(len).await?;
    stream.write_all(frame).await
}

async fn read_frame(stream: &mut (impl AsyncRead + Unpin)) -> std::io::Result<Vec<u8>> {
    let len = stream.read_u16().await?;
    let mut frame = vec![0u8; len as usize];
    stream.read_exact(&mut frame).await?;
    Ok(frame)
}
