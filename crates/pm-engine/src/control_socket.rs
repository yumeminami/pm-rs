//! One bounded listener thread; only the owner receiving Work may change state.
use pm_ctl::{Request, Response};
use std::{
    fs, io,
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
        net::UnixListener as StdListener,
    },
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
        Arc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tokio::{
    net::{UnixListener, UnixStream},
    sync::oneshot,
    task::JoinSet,
};

pub struct Work {
    pub request: Request,
    pub uid: u32,
    pub deadline: Instant,
    pub reply: oneshot::Sender<Response>,
}
pub struct Server {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}
impl Drop for Server {
    fn drop(&mut self) {
        // Flag carries no other data; join supplies the cleanup happens-before.
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}
struct BoundPath {
    path: PathBuf,
    device: u64,
    inode: u64,
}
impl Drop for BoundPath {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.path).is_ok_and(|m| {
            m.dev() == self.device && m.ino() == self.inode && m.file_type().is_socket()
        }) {
            let _ = fs::remove_file(&self.path);
        }
    }
}
fn invalid(text: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, text)
}
async fn bind(path: &Path, uid: u32) -> io::Result<(UnixListener, BoundPath)> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid("control socket parent"))?;
    let directory = fs::symlink_metadata(parent)?;
    if !directory.is_dir() || directory.uid() != uid || directory.permissions().mode() & 0o022 != 0
    {
        return Err(invalid(
            "control directory must be owned and not group/other writable",
        ));
    }
    match fs::symlink_metadata(path) {
        Ok(m) => {
            if !m.file_type().is_socket() || m.uid() != uid {
                return Err(invalid("foreign control socket path"));
            }
            // Account lock is already held. Only connection-refused proves stale.
            match tokio::time::timeout(Duration::from_millis(300), UnixStream::connect(path)).await
            {
                Ok(Err(e)) if e.kind() == io::ErrorKind::ConnectionRefused => {
                    fs::remove_file(path)?
                }
                _ => return Err(invalid("control socket may be live")),
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = StdListener::bind(path)?;
    let metadata = fs::symlink_metadata(path)?;
    let cleanup = BoundPath {
        path: path.into(),
        device: metadata.dev(),
        inode: metadata.ino(),
    };
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    Ok((UnixListener::from_std(listener)?, cleanup))
}
async fn respond(socket: &mut UnixStream, response: Response) -> io::Result<()> {
    let bytes =
        serde_json::to_vec(&response).map_err(|_| invalid("control response serialization"))?;
    let bytes = if bytes.len() > pm_ctl::RESPONSE_LIMIT {
        serde_json::to_vec(&Response::error(&response.request_id, "response-limit"))
            .map_err(|_| invalid("control response serialization"))?
    } else {
        bytes
    };
    tokio::time::timeout(
        pm_ctl::FRAME_TIMEOUT,
        pm_ctl::write_frame(socket, &bytes, pm_ctl::RESPONSE_LIMIT),
    )
    .await
    .map_err(|_| invalid("control write timeout"))?
}
async fn connection(
    mut socket: UnixStream,
    uid: u32,
    sender: SyncSender<Work>,
    wake: Option<std::thread::Thread>,
) -> io::Result<()> {
    let bytes = tokio::time::timeout(
        pm_ctl::FRAME_TIMEOUT,
        pm_ctl::read_frame(&mut socket, pm_ctl::REQUEST_LIMIT),
    )
    .await
    .map_err(|_| invalid("control read timeout"))??;
    let request: Request = match serde_json::from_slice(&bytes) {
        Ok(r) => r,
        Err(_) => {
            return respond(&mut socket, Response::error("invalid", "malformed-request")).await
        }
    };
    if !request.validate() {
        return respond(&mut socket, Response::error("invalid", "invalid-request")).await;
    }
    let request_id = request.request_id.clone();
    let (reply, response) = oneshot::channel();
    let deadline = Instant::now()
        .checked_add(pm_ctl::QUEUE_TIMEOUT)
        .ok_or_else(|| invalid("control deadline"))?;
    if sender
        .try_send(Work {
            request,
            uid,
            deadline,
            reply,
        })
        .is_err()
    {
        return respond(
            &mut socket,
            Response::error(&request_id, "queue-unavailable"),
        )
        .await;
    }
    if let Some(wake) = wake {
        wake.unpark();
    }
    let response = match tokio::time::timeout(pm_ctl::CLIENT_TIMEOUT, response).await {
        Ok(Ok(r)) => r,
        _ => Response::error(&request_id, "outcome-unknown-inspect-before-retry"),
    };
    respond(&mut socket, response).await
}
async fn listen(
    path: PathBuf,
    stop: Arc<AtomicBool>,
    sender: SyncSender<Work>,
    ready: SyncSender<io::Result<u32>>,
    wake: Option<std::thread::Thread>,
) {
    let setup = match pm_ctl::own_uid() {
        Ok(uid) => bind(&path, uid).await.map(|socket| (uid, socket)),
        Err(e) => Err(e),
    };
    let (uid, (listener, _cleanup)) = match setup {
        Ok(s) => s,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    if ready.send(Ok(uid)).is_err() {
        return;
    }
    let mut tasks = JoinSet::new();
    while !stop.load(Ordering::Relaxed) {
        while tasks.try_join_next().is_some() {}
        match tokio::time::timeout(Duration::from_millis(50), listener.accept()).await {
            Ok(Ok((socket, _))) => {
                if tasks.len() < pm_ctl::CLIENT_LIMIT
                    && socket.peer_cred().is_ok_and(|c| c.uid() == uid)
                {
                    tasks.spawn(connection(socket, uid, sender.clone(), wake.clone()));
                }
            }
            Ok(Err(_)) => return,
            Err(_) => {}
        }
    }
    // Allow a SHUTDOWN response to drain; stalled peers cannot delay exit forever.
    let _ = tokio::time::timeout(pm_ctl::FRAME_TIMEOUT, async {
        while tasks.join_next().await.is_some() {}
    })
    .await;
}
pub fn start(path: &Path) -> io::Result<(Server, Receiver<Work>, u32)> {
    start_notifying(path, None)
}
pub fn start_notifying(
    path: &Path,
    wake: Option<std::thread::Thread>,
) -> io::Result<(Server, Receiver<Work>, u32)> {
    let stop = Arc::new(AtomicBool::new(false));
    let shared_stop = Arc::clone(&stop);
    let path = path.to_owned();
    let (sender, receiver) = mpsc::sync_channel(pm_ctl::QUEUE_LIMIT);
    let (ready, started) = mpsc::sync_channel(1);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let join = std::thread::Builder::new()
        .name("pm-control".into())
        .spawn(move || runtime.block_on(listen(path, shared_stop, sender, ready, wake)))?;
    let server = Server {
        stop,
        join: Some(join),
    };
    let uid = started
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| invalid("control listener startup"))??;
    Ok((server, receiver, uid))
}
