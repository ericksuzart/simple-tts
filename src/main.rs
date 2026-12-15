//! Low-latency local Piper TTS (CLI client + persistent in-memory daemon + GNOME shortcuts).

mod daemon;
mod espeak;
mod piper;
mod player;
mod shortcuts;
mod text;

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use daemon::{MODEL_FILES, Request, rpc, runtime_dir, serve, start_daemon, wait_stopped};
use player::{executable_dir, read_selection};

fn usage() {
    eprintln!("Uso: tts [--dir DIR] {{pt|en [texto...]|stop|ping|check|shutdown|setup-shortcuts|remove-shortcuts}}");
}

fn main() -> ExitCode {
    let raw_args: Vec<String> = env::args().collect();
    if raw_args.len() < 2 || matches!(raw_args[1].as_str(), "-h" | "--help") {
        usage();
        return if raw_args.len() >= 2 { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }

    let exe = env::current_exe()
        .ok()
        .and_then(|p| std::fs::canonicalize(&p).ok().or(Some(p)))
        .unwrap_or_else(|| PathBuf::from(&raw_args[0]));

    let mut script_dir = executable_dir();
    let mut arg_idx = 1usize;
    if raw_args[arg_idx] == "--dir" {
        if raw_args.len() < 4 {
            usage();
            return ExitCode::FAILURE;
        }
        script_dir = PathBuf::from(&raw_args[arg_idx + 1]);
        arg_idx += 2;
    }

    let args = &raw_args[arg_idx..];
    let act = args[0].as_str();
    if matches!(act, "-h" | "--help") {
        usage();
        return ExitCode::SUCCESS;
    }

    if act == "setup-shortcuts" {
        return handle_setup_shortcuts(&args[1..], &exe);
    }
    if act == "remove-shortcuts" {
        return handle_remove_shortcuts(&args[1..], &exe);
    }

    let rdir = match runtime_dir(&script_dir) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("Erro: {e}");
            return ExitCode::FAILURE;
        }
    };

    if act == "--daemon" {
        if let Err(e) = serve(&rdir, &script_dir) {
            eprintln!("[tts] erro no daemon: {e}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }

    let sock = rdir.join("daemon.sock");

    if matches!(act, "stop" | "shutdown") {
        let req = Request { action: act.into(), lang: None, text: None };
        if let Some(resp) = rpc(&sock, &req, Duration::from_secs(2)) {
            if !resp.ok {
                eprintln!("Erro ({act}): {}", if resp.error.is_empty() { "falha" } else { &resp.error });
                return ExitCode::FAILURE;
            }
        }
        if act == "shutdown" && !wait_stopped(&rdir, Duration::from_secs(5)) {
            eprintln!("Erro (shutdown): daemon não liberou o lock.");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }

    let (timeout, req) = if matches!(act, "ping" | "check") {
        let t = if act == "check" { Duration::from_secs(60) } else { Duration::from_secs(2) };
        (t, Request { action: act.into(), lang: None, text: None })
    } else if MODEL_FILES.iter().any(|(k, _)| *k == act) {
        let text = if args.len() > 1 {
            args[1..].join(" ")
        } else {
            match read_selection() {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("Erro ao ler seleção: {e}");
                    return ExitCode::FAILURE;
                }
            }
        };
        if text.trim().is_empty() {
            return ExitCode::SUCCESS;
        }
        (
            Duration::from_secs(2),
            Request {
                action: "speak".into(),
                lang: Some(act.into()),
                text: Some(text),
            },
        )
    } else {
        eprintln!("Ação desconhecida: '{act}'. Use: pt, en, stop, ping, check, shutdown.");
        return ExitCode::FAILURE;
    };

    let mut resp = rpc(&sock, &req, timeout);
    if resp.is_none() {
        if !start_daemon(&rdir, &sock, &exe, &script_dir) {
            eprintln!("Erro: falha ao iniciar daemon (veja {})", rdir.join("daemon.log").display());
            return ExitCode::FAILURE;
        }
        resp = rpc(&sock, &req, timeout);
    }

    match resp {
        Some(r) if r.ok => ExitCode::SUCCESS,
        Some(r) => {
            eprintln!("Erro ({act}): {}", if r.error.is_empty() { "falha" } else { &r.error });
            ExitCode::FAILURE
        }
        None => {
            eprintln!("Erro ({act}): sem resposta");
            ExitCode::FAILURE
        }
    }
}

fn handle_setup_shortcuts(rest: &[String], default_exe: &PathBuf) -> ExitCode {
    let mut tts_bin = default_exe.clone();
    let mut pt_key = "<Control><Alt>r".to_string();
    let mut en_key = "<Shift><Alt>r".to_string();
    let mut stop_key = "<Control><Alt>s".to_string();

    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--tts-bin" if i + 1 < rest.len() => {
                tts_bin = PathBuf::from(&rest[i + 1]);
                i += 2;
            }
            "--pt-key" if i + 1 < rest.len() => {
                pt_key = rest[i + 1].clone();
                i += 2;
            }
            "--en-key" if i + 1 < rest.len() => {
                en_key = rest[i + 1].clone();
                i += 2;
            }
            "--stop-key" if i + 1 < rest.len() => {
                stop_key = rest[i + 1].clone();
                i += 2;
            }
            other => {
                eprintln!("Opção desconhecida em setup-shortcuts: {other}");
                return ExitCode::FAILURE;
            }
        }
    }

    match shortcuts::install(&tts_bin, &pt_key, &en_key, &stop_key) {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => ExitCode::from(code as u8),
    }
}

fn handle_remove_shortcuts(rest: &[String], default_exe: &PathBuf) -> ExitCode {
    let mut tts_bin = Some(default_exe.clone());
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--tts-bin" if i + 1 < rest.len() => {
                tts_bin = Some(PathBuf::from(&rest[i + 1]));
                i += 2;
            }
            other => {
                eprintln!("Opção desconhecida em remove-shortcuts: {other}");
                return ExitCode::FAILURE;
            }
        }
    }

    match shortcuts::remove(tts_bin.as_deref()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => ExitCode::from(code as u8),
    }
}
