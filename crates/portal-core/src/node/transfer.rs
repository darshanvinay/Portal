//! Sending and receiving files.
//!
//! Each transfer has its own connection, so a large file doesn't hold up the
//! clipboard, and closing the connection is all it takes to cancel.

use std::{future::Future, path::PathBuf, sync::atomic::Ordering};

use iroh::endpoint::ConnectionError;
use serde::{Deserialize, Serialize};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncWriteExt},
    task::spawn_blocking,
};

use super::*;
use crate::{
    files::{self, Entry, Incoming, Selection},
    protocol::FILE_ALPN,
};

const CHUNK: usize = 256 * 1024;
/// How often to report progress.
const REPORT_EVERY: Duration = Duration::from_millis(300);
/// The other device may first ask its user for access to the download folder.
const READY_TIME: Duration = Duration::from_secs(120);

const CLOSE_CANCELLED: VarInt = VarInt::from_u32(2);
const CLOSE_FAILED: VarInt = VarInt::from_u32(3);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transfer {
    pub id: u64,
    pub sending: bool,
    /// The other device's name.
    pub peer: String,
    /// The first file or folder.
    pub name: String,
    /// How many files and folders the user chose.
    pub items: usize,
    /// In bytes.
    pub total: u64,
    pub done: u64,
    /// Links and special files, which can't be sent.
    pub skipped: usize,
    pub state: TransferState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferState {
    /// Listing the files, or waiting for the other device.
    Starting,
    Moving,
    /// Holds the saved files, on the device that received them.
    Done(Vec<PathBuf>),
    Cancelled,
    Failed(String),
}

/// A transfer that is still running.
pub(super) struct Running {
    peer: EndpointId,
    /// Dropping this cancels the transfer.
    _cancel: oneshot::Sender<()>,
}

/// The first message, from the device that sends the files. After the other one
/// answers `Ready`, each file follows as its bytes and then its checksum.
#[derive(Serialize, Deserialize)]
struct Offer {
    entries: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Answer {
    Ready,
    Saved,
    Failed { error: String },
}

/// Keeps the window up to date on one transfer.
struct Reporter {
    node: Node,
    transfer: Mutex<Transfer>,
    reported: Mutex<Instant>,
}

impl Reporter {
    fn update(&self, change: impl FnOnce(&mut Transfer)) {
        let mut transfer = lock(&self.transfer);
        change(&mut transfer);
        *lock(&self.reported) = Instant::now();
        self.node.emit(Event::Transfer(transfer.clone()));
    }

    fn moved(&self, bytes: usize) {
        lock(&self.transfer).done += bytes as u64;
        if lock(&self.reported).elapsed() >= REPORT_EVERY {
            self.update(|_| {});
        }
    }
}

impl Node {
    /// Starts sending files and folders to a device. Progress and problems
    /// arrive as [`Event::Transfer`].
    pub fn send_files(&self, id: EndpointId, paths: Vec<PathBuf>) -> Result<()> {
        let peer = self.0.trust.get(id)?.context("that device is not paired")?;
        let name = paths
            .first()
            .and_then(|p| p.file_name())
            .context("there is nothing to send")?
            .to_string_lossy()
            .into_owned();
        let transfer = self.transfer(true, peer.name.clone(), name, paths.len());
        let node = self.clone();
        self.0.runtime.spawn(async move {
            let conn = Mutex::new(None);
            let work = node.send_all(&peer, &paths, &transfer, &conn);
            node.supervise(id, &transfer, &conn, work).await;
        });
        Ok(())
    }

    pub fn cancel_transfer(&self, id: u64) {
        lock(&self.0.transfers).remove(&id);
    }

    pub(super) fn cancel_transfers_with(&self, peer: EndpointId) {
        lock(&self.0.transfers).retain(|_, t| t.peer != peer);
    }

    /// Cancels every transfer and waits until unfinished files are gone.
    pub(super) async fn stop_transfers(&self) {
        lock(&self.0.transfers).clear();
        let _ = timeout(Duration::from_secs(3), async {
            // Lets the transfers notice first.
            sleep(Duration::from_millis(100)).await;
            while !files::all_cleaned_up() {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
    }

    pub(super) async fn answer_files(&self, conn: &Connection) -> Result<()> {
        let id = conn.remote_id();
        let peer = self.0.trust.get(id)?.context("not a paired device")?;
        let (send, recv, offer) = timeout(NETWORK_TIMEOUT, async {
            let (send, mut recv) = conn.accept_bi().await?;
            let offer = read_frame::<Offer>(&mut recv).await?;
            anyhow::Ok((send, recv, offer))
        })
        .await??;
        let total = files::check(&offer.entries)?;
        let mut names = files::top_level(&offer.entries);
        let name = names.next().unwrap_or_default().to_owned();
        let transfer = self.transfer(false, peer.name, name, 1 + names.count());
        lock(&transfer.transfer).total = total;

        let shared = Mutex::new(Some(conn.clone()));
        let work = self.receive_all(conn, send, recv, &offer.entries, &transfer);
        self.supervise(id, &transfer, &shared, work).await;
        Ok(())
    }

    fn transfer(&self, sending: bool, peer: String, name: String, items: usize) -> Reporter {
        Reporter {
            node: self.clone(),
            transfer: Mutex::new(Transfer {
                id: self.0.next_transfer.fetch_add(1, Ordering::Relaxed),
                sending,
                peer,
                name,
                items,
                total: 0,
                done: 0,
                skipped: 0,
                state: TransferState::Starting,
            }),
            reported: Mutex::new(Instant::now()),
        }
    }

    /// Runs a transfer until it ends or is cancelled, and reports the outcome.
    async fn supervise(
        &self,
        peer: EndpointId,
        transfer: &Reporter,
        conn: &Mutex<Option<Connection>>,
        work: impl Future<Output = Result<Vec<PathBuf>>>,
    ) {
        let id = lock(&transfer.transfer).id;
        let (_cancel, cancelled) = oneshot::channel();
        lock(&self.0.transfers).insert(id, Running { peer, _cancel });
        // Checked after the insert, so that `remove` can't run in between and
        // miss this transfer.
        if !matches!(self.0.trust.get(peer), Ok(Some(_))) {
            self.cancel_transfer(id);
        }
        transfer.update(|_| {});

        let result = {
            tokio::pin!(work);
            tokio::select! {
                result = &mut work => Some(result),
                _ = cancelled => {
                    // Closed before `work` and its streams are dropped, because
                    // otherwise the other device sees a failure instead.
                    if let Some(conn) = &*lock(conn) {
                        conn.close(CLOSE_CANCELLED, b"cancelled");
                    }
                    None
                }
            }
        };
        let conn = lock(conn).take();
        let closed = conn.as_ref().and_then(Connection::close_reason);
        let (state, code) = match result {
            Some(Ok(saved)) => (TransferState::Done(saved), CLOSE_DONE),
            None => (TransferState::Cancelled, CLOSE_CANCELLED),
            Some(Err(e)) => {
                tracing::info!("transfer failed: {e:#}");
                match closed {
                    Some(ConnectionError::ApplicationClosed(c))
                        if c.error_code == CLOSE_CANCELLED =>
                    {
                        (TransferState::Cancelled, CLOSE_CANCELLED)
                    }
                    Some(ConnectionError::ApplicationClosed(_)) => (
                        TransferState::Failed("the other device stopped the transfer".into()),
                        CLOSE_FAILED,
                    ),
                    Some(ConnectionError::LocallyClosed) | None => {
                        (TransferState::Failed(format!("{e:#}")), CLOSE_FAILED)
                    }
                    Some(_) => (
                        TransferState::Failed("the connection was lost".into()),
                        CLOSE_FAILED,
                    ),
                }
            }
        };
        if let Some(conn) = conn {
            conn.close(code, b"ended");
        }
        self.cancel_transfer(id);
        transfer.update(|t| t.state = state);
    }

    async fn send_all(
        &self,
        peer: &Peer,
        paths: &[PathBuf],
        transfer: &Reporter,
        shared: &Mutex<Option<Connection>>,
    ) -> Result<Vec<PathBuf>> {
        ensure!(
            lock(&self.0.sessions).contains_key(&peer.id),
            "{} is offline",
            peer.name
        );
        let paths = paths.to_vec();
        let Selection {
            entries,
            sources,
            skipped,
        } = spawn_blocking(move || files::select(&paths)).await??;
        let total = files::check(&entries)?;
        transfer.update(|t| {
            t.total = total;
            t.skipped = skipped;
        });

        let conn = timeout(
            NETWORK_TIMEOUT,
            self.0.endpoint.connect(peer.addr.clone(), FILE_ALPN),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .with_context(|| {
            format!(
                "could not reach {}. Check that it has the latest version of Portal",
                peer.name
            )
        })?;
        *lock(shared) = Some(conn.clone());

        let (mut send, mut recv) = conn.open_bi().await?;
        let offer = Offer { entries };
        write_frame(&mut send, &offer).await?;
        let answer = timeout(READY_TIME, read_frame(&mut recv))
            .await
            .context("the other device did not answer")??;
        match answer {
            Answer::Ready => {}
            Answer::Failed { error } => bail!(from_peer(&error)),
            Answer::Saved => bail!("unexpected answer"),
        }
        transfer.update(|t| t.state = TransferState::Moving);

        let upload = async {
            let mut buffer = vec![0; CHUNK];
            for (entry, source) in offer.entries.iter().zip(&sources) {
                if let Some(size) = entry.size {
                    send_file(&mut send, source, size, &mut buffer, transfer)
                        .await
                        .with_context(|| format!("could not send {}", entry.path))?;
                }
            }
            send.finish()?;
            anyhow::Ok(())
        };
        let answer = read_frame(&mut recv);
        tokio::pin!(answer);
        // Listens while sending, because the other device may run into a problem.
        let answer = tokio::select! {
            answer = &mut answer => answer?,
            result = upload => {
                if result.is_err() && conn.close_reason().is_none() {
                    // Closed before the streams are dropped, for the same reason
                    // as in `supervise`.
                    conn.close(CLOSE_FAILED, b"failed");
                }
                result?;
                answer.await?
            }
        };
        match answer {
            Answer::Saved => Ok(Vec::new()),
            Answer::Failed { error } => bail!(from_peer(&error)),
            Answer::Ready => bail!("unexpected answer"),
        }
    }

    async fn receive_all(
        &self,
        conn: &Connection,
        mut send: SendStream,
        mut recv: RecvStream,
        entries: &[Entry],
        transfer: &Reporter,
    ) -> Result<Vec<PathBuf>> {
        let result = self.save_all(&mut send, &mut recv, entries, transfer).await;
        let answer = match &result {
            Ok(_) => Answer::Saved,
            Err(e) => Answer::Failed {
                error: format!("{e:#}"),
            },
        };
        // The files are safe by now, so a problem here doesn't undo that.
        let told = async {
            write_frame(&mut send, &answer).await?;
            send.finish()?;
            // The sender closes the connection once it has read the answer.
            conn.closed().await;
            anyhow::Ok(())
        };
        let _ = timeout(NETWORK_TIMEOUT, told).await;
        result
    }

    async fn save_all(
        &self,
        send: &mut SendStream,
        recv: &mut RecvStream,
        entries: &[Entry],
        transfer: &Reporter,
    ) -> Result<Vec<PathBuf>> {
        let folder = self.0.downloads.clone();
        let total = lock(&transfer.transfer).total;
        let incoming = spawn_blocking(move || Incoming::new(&folder, total)).await??;
        write_frame(send, &Answer::Ready).await?;
        transfer.update(|t| t.state = TransferState::Moving);

        let mut buffer = vec![0; CHUNK];
        for entry in entries {
            match entry.size {
                None => incoming.add_folder(&entry.path)?,
                Some(size) => {
                    let (path, file) = incoming.add_file(&entry.path)?;
                    save_file(recv, file.into(), size, &mut buffer, transfer).await?;
                    files::mark_as_downloaded(&path);
                }
            }
        }
        spawn_blocking(move || incoming.finish()).await?
    }
}

async fn send_file(
    send: &mut SendStream,
    source: &PathBuf,
    size: u64,
    buffer: &mut [u8],
    transfer: &Reporter,
) -> Result<()> {
    let mut file = File::open(source).await?;
    let mut checksum = blake3::Hasher::new();
    let mut left = size;
    while left > 0 {
        let n = file.read(chunk(buffer, left)).await?;
        ensure!(n > 0, "the file changed while it was being sent");
        checksum.update(&buffer[..n]);
        send.write_all(&buffer[..n]).await?;
        left -= n as u64;
        transfer.moved(n);
    }
    send.write_all(checksum.finalize().as_bytes()).await?;
    Ok(())
}

async fn save_file(
    recv: &mut RecvStream,
    mut file: File,
    size: u64,
    buffer: &mut [u8],
    transfer: &Reporter,
) -> Result<()> {
    let mut checksum = blake3::Hasher::new();
    let mut left = size;
    while left > 0 {
        let n = recv
            .read(chunk(buffer, left))
            .await?
            .context("the file ended early")?;
        checksum.update(&buffer[..n]);
        file.write_all(&buffer[..n])
            .await
            .context("could not write to the disk")?;
        left -= n as u64;
        transfer.moved(n);
    }
    // Writing happens in the background, and this waits for any error.
    file.flush().await.context("could not write to the disk")?;
    let mut expected = [0; blake3::OUT_LEN];
    recv.read_exact(&mut expected).await?;
    ensure!(checksum.finalize() == expected, "a file arrived damaged");
    Ok(())
}

fn chunk(buffer: &mut [u8], left: u64) -> &mut [u8] {
    let len = left.min(buffer.len() as u64) as usize;
    &mut buffer[..len]
}

/// An error message from the other device, tidied for display.
fn from_peer(error: &str) -> String {
    let error: String = error
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect();
    format!("the other device said: {error}")
}
