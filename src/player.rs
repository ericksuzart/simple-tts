//! Audio player selection (`pw-cat` / `aplay`), process termination, and bounded clipboard reading.

use std::env;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const MAX_SELECTION_BYTES: u64 = 1_000_000;
const MAX_STDERR_BYTES: u64 = 65_536;

pub fn which(bin: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let full = dir.join(bin);
        if let Ok(meta) = std::fs::metadata(&full) {
            if meta.is_file() && (meta.permissions().mode() & 0o111 != 0) {
                return Some(full);
            }
        }
    }
    None
}

pub fn player_cmds(rate: u32, ch: u16) -> Vec<(String, Vec<String>)> {
    let mut cmds = Vec::new();
    let r = rate.to_string();
    let c = ch.to_string();
    if which("pw-cat").is_some() {
        cmds.push((
            "pw-cat".to_string(),
            vec![
                "-p".into(),
                "--rate".into(),
                r.clone(),
                "--channels".into(),
                c.clone(),
                "--format".into(),
                "s16".into(),
                "--latency".into(),
                "30ms".into(),
                "-P".into(),
                "node.name=piper-tts".into(),
                "-".into(),
            ],
        ));
    }
    if which("aplay").is_some() {
        cmds.push((
            "aplay".to_string(),
            vec![
                "-q".into(),
                "-B".into(),
                "50000".into(),
                "-r".into(),
                r,
                "-c".into(),
                c,
                "-f".into(),
                "S16_LE".into(),
                "-t".into(),
                "raw".into(),
                "-".into(),
            ],
        ));
    }
    cmds
}

pub fn terminate_child(child: &mut Child, timeout: Duration) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    let pid = child.id() as libc::pid_t;
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub fn probe_player() -> Result<(), String> {
    let cmds = player_cmds(22050, 1);
    if cmds.is_empty() {
        return Err("nenhum player encontrado (pw-cat ou aplay)".to_string());
    }
    let silence = vec![0u8; 882]; // 20 ms at 22050 Hz, s16 mono
    let mut last_err = String::new();
    for (prog, args) in cmds {
        match run_with_input_timeout(&prog, &args, &silence, Duration::from_secs(3)) {
            Ok(0) => return Ok(()),
            Ok(rc) => last_err = format!("{prog} código {rc}"),
            Err(e) => last_err = format!("{prog}: {e}"),
        }
    }
    Err(format!("nenhum player funcional ({last_err})"))
}

fn run_with_input_timeout(prog: &str, args: &[String], input: &[u8], timeout: Duration) -> Result<i32, String> {
    let mut child = Command::new(prog)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input);
        let _ = stdin.flush();
    }

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.code().unwrap_or(-1)),
            Ok(None) => {
                if Instant::now() >= deadline {
                    terminate_child(&mut child, Duration::from_millis(200));
                    return Err("timeout".to_string());
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

pub fn read_selection() -> Result<String, String> {
    let wayland = env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let has_x11 = env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());

    let mut cmds: Vec<(&str, Vec<&str>)> = Vec::new();
    if wayland && which("wl-paste").is_some() {
        cmds.push(("wl-paste", vec!["--primary", "--no-newline"]));
    }
    if !wayland || has_x11 {
        if which("xsel").is_some() {
            cmds.push(("xsel", vec!["-o"]));
        }
        if which("xclip").is_some() {
            cmds.push(("xclip", vec!["-o", "-selection", "primary"]));
        }
    }
    if cmds.is_empty() {
        return Err(format!(
            "instale {}",
            if wayland { "wl-clipboard" } else { "xsel ou xclip" }
        ));
    }

    let mut had_ok = false;
    let mut last_err = String::new();
    for (prog, args) in cmds {
        match run_capture_timeout(prog, &args, Duration::from_millis(800)) {
            Ok((0, stdout, _)) => {
                had_ok = true;
                let text = stdout.trim();
                if !text.is_empty() {
                    return Ok(text.to_string());
                }
            }
            Ok((_, _, stderr)) => {
                let err = stderr.trim();
                let low = err.to_ascii_lowercase();
                if err.is_empty() || low.contains("nothing is copied") || low.contains("no selection") {
                    had_ok = true;
                } else {
                    last_err = format!("{prog}: {err}");
                }
            }
            Err(e) => {
                last_err = format!("{prog}: {e}");
            }
        }
    }

    if had_ok {
        Ok(String::new())
    } else {
        Err(if last_err.is_empty() {
            "falha ao ler seleção".to_string()
        } else {
            last_err
        })
    }
}

fn spawn_bounded_reader<R: Read + Send + 'static>(pipe: Option<R>, limit: u64) -> mpsc::Receiver<(Vec<u8>, bool)> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = Vec::new();
        let mut truncated = false;
        if let Some(p) = pipe {
            let _ = p.take(limit + 1).read_to_end(&mut buf);
            if (buf.len() as u64) > limit {
                buf.truncate(limit as usize);
                truncated = true;
            }
        }
        let _ = tx.send((buf, truncated));
    });
    rx
}

fn run_capture_timeout(prog: &str, args: &[&str], timeout: Duration) -> Result<(i32, String, String), String> {
    let mut child = Command::new(prog)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;

    let out_rx = spawn_bounded_reader(child.stdout.take(), MAX_SELECTION_BYTES);
    let err_rx = spawn_bounded_reader(child.stderr.take(), MAX_STDERR_BYTES);

    let deadline = Instant::now() + timeout;
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(-1),
            Ok(None) => {
                if Instant::now() >= deadline {
                    terminate_child(&mut child, Duration::from_millis(100));
                    return Err("timeout".to_string());
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => return Err(e.to_string()),
        }
    };

    let rem_out = deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(50));
    let (out_bytes, truncated) = out_rx
        .recv_timeout(rem_out)
        .map_err(|_| "timeout ao ler stdout".to_string())?;
    if truncated {
        return Err("seleção excede 1 MB".to_string());
    }

    let rem_err = deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(20));
    let err_bytes = err_rx.recv_timeout(rem_err).map(|(b, _)| b).unwrap_or_default();

    Ok((
        code,
        String::from_utf8_lossy(&out_bytes).into_owned(),
        String::from_utf8_lossy(&err_bytes).into_owned(),
    ))
}

pub fn executable_dir() -> PathBuf {
    let exe = env::current_exe().unwrap_or_else(|_| PathBuf::from("tts"));
    let real = std::fs::canonicalize(&exe).unwrap_or(exe);
    real.parent().unwrap_or_else(|| Path::new(".")).to_path_buf()
}
