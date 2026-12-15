//! Unix-socket daemon, private runtime directory, flock locking, streaming playback, and RPC client.

use std::collections::HashMap;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::piper::PiperVoice;
use crate::player::{player_cmds, probe_player, terminate_child};
use crate::text::chunk_text;

const MAX_REQ_BYTES: usize = 1_000_000;
const MAX_CONCURRENT_CONNS: usize = 8;
const REQ_READ_DEADLINE: Duration = Duration::from_secs(2);

pub const MODEL_FILES: [(&str, &str); 2] = [
    ("pt", "pt_BR-cadu-medium.onnx"),
    ("en", "en_US-ryan-medium.onnx"),
];

static SIGNAL_STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_signal(_sig: libc::c_int) {
    SIGNAL_STOP.store(true, Ordering::SeqCst);
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Reply {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

impl Reply {
    fn ok() -> Self {
        Self { ok: true, error: String::new() }
    }
    fn err(msg: impl Into<String>) -> Self {
        Self { ok: false, error: msg.into() }
    }
}

fn idle_timeout_secs() -> u64 {
    match env::var("SIMPLE_TTS_IDLE_TIMEOUT") {
        Ok(raw) => match raw.trim().parse::<u64>() {
            Ok(v) if v > 0 => v,
            _ => {
                eprintln!("[tts] SIMPLE_TTS_IDLE_TIMEOUT inválido ({raw:?}); usando 600s.");
                600
            }
        },
        Err(_) => 600,
    }
}

fn private_dir(path: &Path) -> Result<PathBuf, String> {
    let uid = unsafe { libc::geteuid() };
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(path).map_err(|e| format!("mkdir {}: {e}", path.display()))?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("chmod {}: {e}", path.display()))?;
            fs::symlink_metadata(path).map_err(|e| format!("lstat {}: {e}", path.display()))?
        }
        Err(e) => return Err(format!("lstat {}: {e}", path.display())),
    };

    if meta.file_type().is_symlink() || !meta.is_dir() || meta.uid() != uid {
        return Err(format!("Diretório de runtime inseguro: {}", path.display()));
    }
    if meta.mode() & 0o077 != 0 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("chmod {}: {e}", path.display()))?;
        let recheck = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if recheck.mode() & 0o077 != 0 {
            return Err(format!("Não foi possível restringir permissões de: {}", path.display()));
        }
    }
    Ok(path.to_path_buf())
}

pub fn runtime_dir(install_dir: &Path) -> Result<PathBuf, String> {
    let uid = unsafe { libc::geteuid() };
    let mut base: Option<PathBuf> = None;
    if let Ok(xdg) = env::var("XDG_RUNTIME_DIR") {
        let p = PathBuf::from(&xdg);
        if let Ok(meta) = fs::symlink_metadata(&p) {
            if !meta.file_type().is_symlink() && meta.is_dir() && meta.uid() == uid && (meta.mode() & 0o077 == 0) {
                base = Some(p.join("simple-tts"));
            }
        }
    }
    let root = private_dir(&base.unwrap_or_else(|| PathBuf::from(format!("/tmp/simple-tts-{uid}"))))?;
    let real = fs::canonicalize(install_dir).unwrap_or_else(|_| install_dir.to_path_buf());
    let digest = Sha256::digest(real.to_string_lossy().as_bytes());
    let scope = format!(
        "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5]
    );
    private_dir(&root.join(scope))
}

struct VoiceSlotInner {
    voice: Option<PiperVoice>,
    last_used: Instant,
}

struct VoiceSlot {
    model_path: PathBuf,
    script_dir: PathBuf,
    idle_timeout: Duration,
    stop_ev: Arc<AtomicBool>,
    inner: Mutex<VoiceSlotInner>,
}

impl VoiceSlot {
    fn new(model_path: PathBuf, script_dir: PathBuf, stop_ev: Arc<AtomicBool>, idle_timeout: Duration) -> Self {
        Self {
            model_path,
            script_dir,
            idle_timeout,
            stop_ev,
            inner: Mutex::new(VoiceSlotInner {
                voice: None,
                last_used: Instant::now(),
            }),
        }
    }

    fn synthesize_stream<F>(&self, text: &str, cancel: Option<&Arc<AtomicBool>>, mut on_chunk: F) -> Result<(), String>
    where
        F: FnMut(u32, u16, Vec<u8>) -> bool,
    {
        let mut guard = self.inner.lock().map_err(|_| "voice lock envenenado".to_string())?;
        let is_cancelled = || {
            self.stop_ev.load(Ordering::SeqCst)
                || cancel.is_some_and(|c| c.load(Ordering::SeqCst))
        };
        if is_cancelled() {
            return Ok(());
        }
        guard.last_used = Instant::now();
        if guard.voice.is_none() {
            guard.voice = Some(PiperVoice::load(&self.model_path, &self.script_dir)?);
        }
        let voice = guard.voice.as_mut().expect("voice loaded");
        let res = voice.synthesize_stream(text, is_cancelled, |rate, ch, pcm| on_chunk(rate, ch, pcm));
        guard.last_used = Instant::now();
        res
    }

    fn unload(&self, idle_only: bool) {
        if let Ok(mut guard) = self.inner.lock() {
            if guard.voice.is_none() {
                return;
            }
            if !idle_only || guard.last_used.elapsed() > self.idle_timeout {
                guard.voice = None;
            }
        }
    }
}

/// Non-blocking handle to a running audio player process.
/// `ChildStdin` is owned exclusively by the consumer thread, and `child` mutex is only ever held
/// for non-blocking `try_wait()` or termination, preventing both deadlocks and PID-reuse races.
struct PlayerHandle {
    child: Mutex<Child>,
}

impl PlayerHandle {
    fn new(child: Child) -> Self {
        Self { child: Mutex::new(child) }
    }

    fn terminate_now(&self) {
        if let Ok(mut guard) = self.child.lock() {
            terminate_child(&mut guard, Duration::from_millis(300));
        }
    }

    fn try_wait(&self) -> Option<std::process::ExitStatus> {
        let mut guard = self.child.lock().ok()?;
        guard.try_wait().ok().flatten()
    }

    fn wait_or_cancel(&self, cancel: &AtomicBool, stop_ev: &AtomicBool) {
        loop {
            if self.try_wait().is_some() {
                return;
            }
            if cancel.load(Ordering::SeqCst) || stop_ev.load(Ordering::SeqCst) {
                self.terminate_now();
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

struct PlaybackState {
    cancel_ev: Option<Arc<AtomicBool>>,
    player: Option<Arc<PlayerHandle>>,
}

struct Daemon {
    sock_path: PathBuf,
    lock_path: PathBuf,
    stop_ev: Arc<AtomicBool>,
    voices: Arc<HashMap<String, Arc<VoiceSlot>>>,
    state: Arc<Mutex<PlaybackState>>,
    active_conns: Arc<AtomicUsize>,
}

impl Daemon {
    fn new(rdir: &Path, script_dir: &Path) -> Self {
        let stop_ev = Arc::new(AtomicBool::new(false));
        let timeout = Duration::from_secs(idle_timeout_secs());
        let mut voices = HashMap::new();
        for (lang, file) in MODEL_FILES {
            let p = script_dir.join(file);
            let cfg = PathBuf::from(format!("{}.json", p.display()));
            if p.is_file() && cfg.is_file() {
                voices.insert(
                    lang.to_string(),
                    Arc::new(VoiceSlot::new(p, script_dir.to_path_buf(), stop_ev.clone(), timeout)),
                );
            }
        }
        Self {
            sock_path: rdir.join("daemon.sock"),
            lock_path: rdir.join("daemon.lock"),
            stop_ev,
            voices: Arc::new(voices),
            state: Arc::new(Mutex::new(PlaybackState {
                cancel_ev: None,
                player: None,
            })),
            active_conns: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn stop_playback(&self, new_cancel: Option<Arc<AtomicBool>>) {
        let prev_player = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ev) = st.cancel_ev.take() {
                ev.store(true, Ordering::SeqCst);
            }
            let prev_player = st.player.take();
            st.cancel_ev = new_cancel;
            prev_player
        };
        if let Some(handle) = prev_player {
            handle.terminate_now();
        }
    }

    fn speak(&self, lang: &str, text: &str) -> Reply {
        let Some(slot) = self.voices.get(lang).cloned() else {
            return Reply::err(format!("modelo indisponível para idioma '{lang}'"));
        };
        let chunks = chunk_text(text);
        if chunks.is_empty() {
            return Reply::ok();
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.stop_playback(Some(cancel.clone()));

        let stop_ev = self.stop_ev.clone();
        let state = self.state.clone();
        thread::spawn(move || run_job(stop_ev, state, cancel, slot, chunks));
        Reply::ok()
    }

    fn check(&self) -> Reply {
        if let Err(e) = probe_player() {
            return Reply::err(e);
        }
        let missing: Vec<&str> = MODEL_FILES
            .iter()
            .filter(|(k, _)| !self.voices.contains_key(*k))
            .map(|(k, _)| *k)
            .collect();
        if !missing.is_empty() {
            return Reply::err(format!("modelos ausentes: {}", missing.join(", ")));
        }
        for (lang, slot) in self.voices.iter() {
            let mut got_audio = false;
            match slot.synthesize_stream("ok.", None, |rate, ch, pcm| {
                if rate > 0 && ch > 0 && !pcm.is_empty() {
                    got_audio = true;
                }
                true
            }) {
                Ok(()) if got_audio => {}
                Ok(()) => return Reply::err(format!("síntese vazia ({lang})")),
                Err(e) => return Reply::err(format!("falha ao sintetizar '{lang}': {e}")),
            }
        }
        Reply::ok()
    }

    fn handle_conn(&self, stream: &mut UnixStream) -> Option<Reply> {
        let deadline = Instant::now() + REQ_READ_DEADLINE;
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
        let mut buf = Vec::new();
        let mut tmp = [0u8; 65536];
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Some(Reply::err("timeout na leitura da solicitação"));
            }
            let _ = stream.set_read_timeout(Some(rem));
            match stream.read(&mut tmp) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.len() > MAX_REQ_BYTES {
                        return Some(Reply::err("solicitação excede 1 MB"));
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Some(Reply::err(format!("erro de leitura: {e}"))),
            }
        }
        if buf.is_empty() {
            return None;
        }
        let req: Request = match serde_json::from_slice(&buf) {
            Ok(r) => r,
            Err(_) => return Some(Reply::err("JSON inválido")),
        };
        let reply = match req.action.as_str() {
            "ping" => Reply::ok(),
            "stop" => {
                self.stop_playback(None);
                Reply::ok()
            }
            "shutdown" => {
                self.stop_ev.store(true, Ordering::SeqCst);
                Reply::ok()
            }
            "check" => self.check(),
            "speak" => {
                let lang = req.lang.as_deref().unwrap_or("pt");
                let text = req.text.as_deref().unwrap_or("");
                self.speak(lang, text)
            }
            other => Reply::err(format!("ação desconhecida: {other}")),
        };
        Some(reply)
    }

    fn serve(self: Arc<Self>) -> Result<(), String> {
        unsafe {
            libc::umask(0o077);
        }
        let lock_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(&self.lock_path)
            .map_err(|e| format!("falha ao abrir lock {}: {e}", self.lock_path.display()))?;

        let rc = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            return Ok(());
        }

        if self.sock_path.exists() {
            let _ = fs::remove_file(&self.sock_path);
        }
        let listener = UnixListener::bind(&self.sock_path)
            .map_err(|e| format!("bind {}: {e}", self.sock_path.display()))?;
        let _ = fs::set_permissions(&self.sock_path, fs::Permissions::from_mode(0o600));
        let _ = listener.set_nonblocking(true);

        SIGNAL_STOP.store(false, Ordering::SeqCst);
        unsafe {
            libc::signal(libc::SIGTERM, handle_signal as *const () as libc::sighandler_t);
            libc::signal(libc::SIGINT, handle_signal as *const () as libc::sighandler_t);
        }

        // Background idle reaper
        let voices_reap = self.voices.clone();
        let stop_reap = self.stop_ev.clone();
        thread::spawn(move || {
            let mut waited = 0u32;
            while !stop_reap.load(Ordering::SeqCst) && !SIGNAL_STOP.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(250));
                waited += 1;
                if waited >= 120 {
                    waited = 0;
                    for slot in voices_reap.values() {
                        slot.unload(true);
                    }
                }
            }
        });

        let listener_fd = listener.as_raw_fd();
        while !self.stop_ev.load(Ordering::SeqCst) && !SIGNAL_STOP.load(Ordering::SeqCst) {
            let mut pfd = libc::pollfd {
                fd: listener_fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let prc = unsafe { libc::poll(&mut pfd, 1, 250) };
            if prc == 0 {
                continue;
            }
            if prc < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let cur = self.active_conns.fetch_add(1, Ordering::SeqCst);
                    if cur >= MAX_CONCURRENT_CONNS {
                        self.active_conns.fetch_sub(1, Ordering::SeqCst);
                        let _ = send_reply(&mut stream, &Reply::err("servidor ocupado"));
                        continue;
                    }
                    let daemon = self.clone();
                    thread::spawn(move || {
                        if let Some(reply) = daemon.handle_conn(&mut stream) {
                            let _ = send_reply(&mut stream, &reply);
                        }
                        daemon.active_conns.fetch_sub(1, Ordering::SeqCst);
                    });
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => continue,
                Err(_) => break,
            }
        }

        self.stop_ev.store(true, Ordering::SeqCst);
        self.stop_playback(None);
        for slot in self.voices.values() {
            slot.unload(false);
        }
        drop(listener);
        let _ = fs::remove_file(&self.sock_path);
        unsafe {
            libc::flock(lock_file.as_raw_fd(), libc::LOCK_UN);
        }
        drop(lock_file);
        Ok(())
    }
}

fn send_reply(stream: &mut UnixStream, reply: &Reply) -> std::io::Result<()> {
    let data = serde_json::to_vec(reply).unwrap_or_else(|_| b"{\"ok\":false,\"error\":\"encode\"}".to_vec());
    stream.write_all(&data)?;
    stream.flush()
}

fn start_player(
    stop_ev: &Arc<AtomicBool>,
    state: &Arc<Mutex<PlaybackState>>,
    cancel: &Arc<AtomicBool>,
    rate: u32,
    ch: u16,
    pcm: &[u8],
) -> Option<(Arc<PlayerHandle>, ChildStdin)> {
    for (prog, args) in player_cmds(rate, ch) {
        if cancel.load(Ordering::SeqCst) || stop_ev.load(Ordering::SeqCst) {
            return None;
        }
        let spawned = Command::new(&prog)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                eprintln!("[tts] player '{prog}' falhou: {e}");
                continue;
            }
        };
        let Some(mut stdin) = child.stdin.take() else {
            terminate_child(&mut child, Duration::from_millis(200));
            continue;
        };

        let handle = Arc::new(PlayerHandle::new(child));

        // Register BEFORE first write so `stop_playback` can terminate the process even if write blocks.
        {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            if cancel.load(Ordering::SeqCst) || stop_ev.load(Ordering::SeqCst) {
                drop(st);
                drop(stdin);
                handle.terminate_now();
                return None;
            }
            st.player = Some(handle.clone());
        }

        if let Err(e) = stdin.write_all(pcm).and_then(|_| stdin.flush()) {
            eprintln!("[tts] player '{prog}' falhou na escrita inicial: {e}");
            drop(stdin);
            handle.terminate_now();
            clear_player_if_same(state, &handle);
            continue;
        }

        thread::sleep(Duration::from_millis(20));
        if cancel.load(Ordering::SeqCst) || stop_ev.load(Ordering::SeqCst) {
            drop(stdin);
            handle.terminate_now();
            clear_player_if_same(state, &handle);
            return None;
        }

        if let Some(status) = handle.try_wait() {
            if !status.success() {
                eprintln!("[tts] player '{prog}' encerrou com erro ({status}).");
                clear_player_if_same(state, &handle);
                continue;
            }
        }

        return Some((handle, stdin));
    }
    None
}

fn clear_player_if_same(state: &Arc<Mutex<PlaybackState>>, handle: &Arc<PlayerHandle>) {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    if st.player.as_ref().is_some_and(|p| Arc::ptr_eq(p, handle)) {
        st.player = None;
    }
}

fn run_job(
    stop_ev: Arc<AtomicBool>,
    state: Arc<Mutex<PlaybackState>>,
    cancel: Arc<AtomicBool>,
    slot: Arc<VoiceSlot>,
    chunks: Vec<String>,
) {
    let (tx, rx) = mpsc::sync_channel::<Option<(u32, u16, Vec<u8>)>>(4);
    let cancel_p = cancel.clone();
    let stop_p = stop_ev.clone();

    let prod = thread::spawn(move || {
        'outer: for c in chunks {
            if cancel_p.load(Ordering::SeqCst) || stop_p.load(Ordering::SeqCst) {
                break;
            }
            let res = slot.synthesize_stream(&c, Some(&cancel_p), |rate, ch, pcm| {
                let mut item = Some((rate, ch, pcm));
                while !cancel_p.load(Ordering::SeqCst) && !stop_p.load(Ordering::SeqCst) {
                    match tx.try_send(item.take()) {
                        Ok(()) => return true,
                        Err(mpsc::TrySendError::Full(returned)) => {
                            item = returned;
                            thread::sleep(Duration::from_millis(15));
                        }
                        Err(mpsc::TrySendError::Disconnected(_)) => return false,
                    }
                }
                false
            });
            if let Err(e) = res {
                eprintln!("[tts] erro na síntese: {e}");
                break 'outer;
            }
        }
        let _ = tx.try_send(None);
    });

    let mut player: Option<(Arc<PlayerHandle>, ChildStdin)> = None;
    loop {
        if cancel.load(Ordering::SeqCst) || stop_ev.load(Ordering::SeqCst) {
            break;
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(Some((rate, ch, pcm))) => {
                if pcm.is_empty() {
                    continue;
                }
                if let Some((_, ref mut stdin)) = player {
                    if let Err(e) = stdin.write_all(&pcm).and_then(|_| stdin.flush()) {
                        if !cancel.load(Ordering::SeqCst) && !stop_ev.load(Ordering::SeqCst) {
                            eprintln!("[tts] falha ao escrever no player: {e}");
                        }
                        break;
                    }
                } else {
                    player = start_player(&stop_ev, &state, &cancel, rate, ch, &pcm);
                    if player.is_none() {
                        break;
                    }
                }
            }
            Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
        }
    }

    if let Some((handle, stdin)) = player {
        // Close stdin so player finishes draining normally unless cancelled.
        drop(stdin);
        let is_current = {
            let st = state.lock().unwrap_or_else(|e| e.into_inner());
            !cancel.load(Ordering::SeqCst)
                && !stop_ev.load(Ordering::SeqCst)
                && st.cancel_ev.as_ref().is_some_and(|c| Arc::ptr_eq(c, &cancel))
        };
        if is_current {
            handle.wait_or_cancel(&cancel, &stop_ev);
        } else {
            handle.terminate_now();
        }
        clear_player_if_same(&state, &handle);
    }
    cancel.store(true, Ordering::SeqCst);
    let _ = prod.join();
}

pub fn serve(rdir: &Path, script_dir: &Path) -> Result<(), String> {
    Arc::new(Daemon::new(rdir, script_dir)).serve()
}

pub fn rpc(sock: &Path, req: &Request, timeout: Duration) -> Option<Reply> {
    let mut stream = match UnixStream::connect(sock) {
        Ok(s) => s,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => return None,
        Err(e) => return Some(Reply::err(e.to_string())),
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let payload = match serde_json::to_vec(req) {
        Ok(v) => v,
        Err(e) => return Some(Reply::err(e.to_string())),
    };
    if let Err(e) = stream.write_all(&payload) {
        return Some(Reply::err(e.to_string()));
    }
    let _ = stream.shutdown(std::net::Shutdown::Write);

    let mut buf = Vec::new();
    if let Err(e) = stream.read_to_end(&mut buf) {
        return Some(Reply::err(e.to_string()));
    }
    if buf.is_empty() {
        return Some(Reply::err("sem resposta"));
    }
    match serde_json::from_slice::<Reply>(&buf) {
        Ok(r) => Some(r),
        Err(e) => Some(Reply::err(format!("resposta JSON inválida: {e}"))),
    }
}

pub fn start_daemon(rdir: &Path, sock: &Path, exe: &Path, script_dir: &Path) -> bool {
    let log_path = rdir.join("daemon.log");
    let log_file = match OpenOptions::new().create(true).append(true).mode(0o600).open(&log_path) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let _ = fs::set_permissions(&log_path, fs::Permissions::from_mode(0o600));

    let mut cmd = Command::new(exe);
    cmd.arg("--dir")
        .arg(script_dir)
        .arg("--daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log_file));
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    if cmd.spawn().is_err() {
        return false;
    }

    let deadline = Instant::now() + Duration::from_secs(3);
    let ping = Request { action: "ping".into(), lang: None, text: None };
    while Instant::now() < deadline {
        if let Some(r) = rpc(sock, &ping, Duration::from_millis(500)) {
            if r.ok {
                return true;
            }
        }
        thread::sleep(Duration::from_millis(2));
    }
    false
}

pub fn wait_stopped(rdir: &Path, timeout: Duration) -> bool {
    let lock = rdir.join("daemon.lock");
    let deadline = Instant::now() + timeout;
    while lock.exists() && Instant::now() < deadline {
        let f = match File::options().read(true).write(true).open(&lock) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::NotFound => return true,
            Err(_) => {
                thread::sleep(Duration::from_millis(25));
                continue;
            }
        };
        let rc = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            unsafe {
                libc::flock(f.as_raw_fd(), libc::LOCK_UN);
            }
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    !lock.exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_player_is_cancelled_without_deadlock() {
        // Simulate a player that consumes stdin and lingers for 5 seconds.
        let child = Command::new("sh")
            .args(["-c", "cat >/dev/null; sleep 5"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn slow player");
        let mut child = child;
        let stdin = child.stdin.take().expect("stdin");
        let handle = Arc::new(PlayerHandle::new(child));
        let cancel = Arc::new(AtomicBool::new(false));
        let stop_ev = Arc::new(AtomicBool::new(false));

        let h_wait = handle.clone();
        let c_wait = cancel.clone();
        let s_wait = stop_ev.clone();
        let waiter = thread::spawn(move || {
            drop(stdin);
            h_wait.wait_or_cancel(&c_wait, &s_wait);
        });

        thread::sleep(Duration::from_millis(50));
        let t0 = Instant::now();
        cancel.store(true, Ordering::SeqCst);
        handle.terminate_now();
        waiter.join().expect("waiter joined");
        assert!(t0.elapsed() < Duration::from_secs(1), "cancel took {:?}", t0.elapsed());
    }
}
