//! Register or remove dedicated GNOME custom keyboard shortcuts for simple-tts via `gsettings`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::player::which;

const BASE: &str = "org.gnome.settings-daemon.plugins.media-keys";
const ITEM: &str = "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding";
const PREFIX: &str = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/";

fn owned_entries() -> [(&'static str, String); 3] {
    [
        ("pt", format!("{PREFIX}simple-tts-pt/")),
        ("en", format!("{PREFIX}simple-tts-en/")),
        ("stop", format!("{PREFIX}simple-tts-stop/")),
    ]
}

fn gnome_available() -> bool {
    if which("gsettings").is_none() {
        return false;
    }
    let Ok(out) = Command::new("gsettings").arg("list-schemas").output() else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    String::from_utf8_lossy(&out.stdout).lines().any(|l| l.trim() == BASE)
}

fn gget(args: &[&str]) -> Result<String, String> {
    let out = Command::new("gsettings")
        .arg("get")
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn gset(args: &[&str]) -> Result<(), String> {
    let status = Command::new("gsettings")
        .arg("set")
        .args(args)
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("gsettings set falhou ({status})"));
    }
    Ok(())
}

fn greset_recursively(schema_path: &str) -> Result<(), String> {
    let status = Command::new("gsettings")
        .args(["reset-recursively", schema_path])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("gsettings reset-recursively falhou para '{schema_path}' ({status})"));
    }
    Ok(())
}

fn gstr(val: &str) -> String {
    serde_json::to_string(val).expect("string JSON serialization")
}

/// Parse a GVariant single- or double-quoted string literal (as returned by `gsettings get`).
fn parse_gvariant_str(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        if let Ok(parsed) = serde_json::from_str::<String>(s) {
            return parsed;
        }
    }
    if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        let mut out = String::new();
        let mut chars = s[1..s.len() - 1].chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('\\') => out.push('\\'),
                    Some('\'') => out.push('\''),
                    Some('"') => out.push('"'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(c);
            }
        }
        return out;
    }
    s.to_string()
}

/// Parse a GVariant string array like `@as []` or `['/a/', '/b/']`.
fn parse_gvariant_array(raw: &str) -> Vec<String> {
    let s = raw.trim();
    let body = s.strip_prefix("@as").map(str::trim).unwrap_or(s);
    let inner = body.strip_prefix('[').and_then(|b| b.strip_suffix(']')).unwrap_or("").trim();
    if inner.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut chars = inner.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c == '\'' || c == '"' {
            let quote = c;
            let mut token = String::new();
            token.push(chars.next().unwrap());
            while let Some(ch) = chars.next() {
                token.push(ch);
                if ch == '\\' {
                    if let Some(esc) = chars.next() {
                        token.push(esc);
                    }
                } else if ch == quote {
                    break;
                }
            }
            out.push(parse_gvariant_str(&token));
        } else {
            chars.next();
        }
    }
    out
}

fn get_paths() -> Result<Vec<String>, String> {
    Ok(parse_gvariant_array(&gget(&[BASE, "custom-keybindings"])?))
}

fn set_paths(paths: &[String]) -> Result<(), String> {
    let val = if paths.is_empty() {
        "@as []".to_string()
    } else {
        let joined = paths.iter().map(|p| gstr(p)).collect::<Vec<_>>().join(", ");
        format!("[{joined}]")
    };
    gset(&[BASE, "custom-keybindings", &val])
}

fn get_prop(path: &str, prop: &str) -> Result<String, String> {
    let schema = format!("{ITEM}:{path}");
    gget(&[&schema, prop]).map(|r| parse_gvariant_str(&r))
}

fn is_legacy_custom_path(path: &str) -> bool {
    let trimmed = path.trim_end_matches('/');
    let Some(last) = trimmed.rsplit('/').next() else {
        return false;
    };
    let Some(digits) = last.strip_prefix("custom") else {
        return false;
    };
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b'@' | b':' | b'+' | b'='))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

fn shell_split(cmd: &str) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut chars = cmd.trim().chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' | '\n' => {
                if in_token {
                    args.push(std::mem::take(&mut cur));
                    in_token = false;
                }
            }
            '\'' => {
                in_token = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(ch) => cur.push(ch),
                        None => return None,
                    }
                }
            }
            '"' => {
                in_token = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(esc @ ('"' | '\\' | '$' | '`')) => cur.push(esc),
                            Some(other) => {
                                cur.push('\\');
                                cur.push(other);
                            }
                            None => return None,
                        },
                        Some(ch) => cur.push(ch),
                        None => return None,
                    }
                }
            }
            '\\' => {
                in_token = true;
                cur.push(chars.next()?);
            }
            other => {
                in_token = true;
                cur.push(other);
            }
        }
    }
    if in_token {
        args.push(cur);
    }
    Some(args)
}

fn expand_tilde(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(p)
}

fn targets_install(cmd: &str, install_dir: &Path, exact: bool) -> bool {
    let Some(argv) = shell_split(cmd) else {
        return false;
    };
    if argv.is_empty() {
        return false;
    }
    let exe_p = expand_tilde(&argv[0]);
    let exe = fs::canonicalize(&exe_p).unwrap_or(exe_p);
    let target = fs::canonicalize(install_dir.join("tts")).unwrap_or_else(|_| install_dir.join("tts"));
    if exe != target {
        return false;
    }
    if exact {
        argv.len() == 2 && matches!(argv[1].as_str(), "pt" | "en" | "stop")
    } else {
        true
    }
}

pub fn install(tts_bin: &Path, pt_key: &str, en_key: &str, stop_key: &str) -> Result<(), i32> {
    if !gnome_available() {
        return Err(2);
    }
    let tts_real = fs::canonicalize(tts_bin).unwrap_or_else(|_| tts_bin.to_path_buf());
    let inst_dir = tts_real.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
    let tts_str = tts_real.to_string_lossy();

    let owned = owned_entries();
    let owned_set: HashSet<String> = owned.iter().map(|(_, p)| p.clone()).collect();
    let keys = HashMap::from([("pt", pt_key), ("en", en_key), ("stop", stop_key)]);

    let desired: Vec<(String, String, String, String)> = owned
        .iter()
        .map(|(k, path)| {
            let name = format!("{k} - tts");
            let cmd = format!("{} {k}", shell_quote(&tts_str));
            let key = keys[k].to_string();
            (path.clone(), name, cmd, key)
        })
        .collect();

    let existing = get_paths().map_err(|_| 1)?;
    let mut paths = Vec::new();
    let mut legacy_to_reset = Vec::new();
    for p in existing {
        if !owned_set.contains(&p)
            && is_legacy_custom_path(&p)
            && get_prop(&p, "command").is_ok_and(|c| targets_install(&c, &inst_dir, true))
        {
            legacy_to_reset.push(p);
        } else {
            paths.push(p);
        }
    }

    let bindings: HashMap<String, String> = desired
        .iter()
        .map(|(_, name, _, key)| (key.to_ascii_lowercase(), name.clone()))
        .collect();
    for p in &paths {
        if owned_set.contains(p) {
            if let Ok(old) = get_prop(p, "command") {
                if !old.is_empty() && !targets_install(&old, &inst_dir, false) {
                    eprintln!("  [aviso] Sobrescrevendo '{p}' de outra instalação ({old}).");
                }
            }
        } else if let Ok(b) = get_prop(p, "binding") {
            let low = b.to_ascii_lowercase();
            if let Some(target_name) = bindings.get(&low) {
                let other_name = get_prop(p, "name").unwrap_or_default();
                eprintln!("  [aviso] Conflito de tecla {low}: '{other_name}' vs '{target_name}'.");
            }
        }
    }

    // Write new shortcuts and publish custom-keybindings BEFORE resetting legacy entries.
    let mut changed = !legacy_to_reset.is_empty();
    for (path, name, cmd, key) in desired {
        if !paths.contains(&path) {
            paths.push(path.clone());
            changed = true;
        }
        let schema = format!("{ITEM}:{path}");
        for (prop, val) in [("name", &name), ("command", &cmd), ("binding", &key)] {
            gset(&[&schema, prop, &gstr(val)]).map_err(|e| {
                eprintln!("  [erro] {e}");
                1
            })?;
        }
        println!("  [ok] {name:<10} ({key}) -> {cmd}");
    }
    if changed {
        set_paths(&paths).map_err(|e| {
            eprintln!("  [erro] {e}");
            1
        })?;
    }
    for p in legacy_to_reset {
        if let Err(e) = greset_recursively(&format!("{ITEM}:{p}")) {
            eprintln!("  [aviso] {e}");
        }
    }
    Ok(())
}

pub fn remove(tts_bin: Option<&Path>) -> Result<(), i32> {
    if !gnome_available() {
        return Err(2);
    }
    let inst_dir = tts_bin.map(|p| {
        let real = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        real.parent().unwrap_or_else(|| Path::new(".")).to_path_buf()
    });
    let owned_set: HashSet<String> = owned_entries().into_iter().map(|(_, p)| p).collect();

    let existing = get_paths().map_err(|e| {
        eprintln!("  [erro] {e}");
        1
    })?;
    let mut kept = Vec::new();
    let mut to_reset = Vec::new();
    for p in existing {
        if !owned_set.contains(&p) {
            kept.push(p);
            continue;
        }
        if let Some(ref dir) = inst_dir {
            match get_prop(&p, "command") {
                Ok(cmd) if cmd.is_empty() || targets_install(&cmd, dir, false) => {}
                Ok(_) => {
                    kept.push(p);
                    continue;
                }
                Err(e) => {
                    eprintln!("  [erro] Falha ao ler '{p}': {e}");
                    return Err(1);
                }
            }
        }
        to_reset.push(p);
    }

    // Reset keys BEFORE removing paths from `custom-keybindings`, so a failed reset is always
    // retried on the next invocation. Also check any owned path already absent from the list
    // whose dconf keys still point to this installation.
    let mut extra_resets = Vec::new();
    for p in &owned_set {
        if !to_reset.contains(p) && !kept.contains(p) {
            if let Ok(cmd) = get_prop(p, "command") {
                if !cmd.is_empty() && inst_dir.as_ref().is_none_or(|dir| targets_install(&cmd, dir, false)) {
                    extra_resets.push(p.clone());
                }
            }
        }
    }

    if to_reset.is_empty() && extra_resets.is_empty() {
        println!("  [info] Nenhum atalho desta instalação encontrado no GNOME.");
        return Ok(());
    }

    for p in to_reset.iter().chain(extra_resets.iter()) {
        greset_recursively(&format!("{ITEM}:{p}")).map_err(|e| {
            eprintln!("  [erro] {e}");
            1
        })?;
    }
    if !to_reset.is_empty() {
        set_paths(&kept).map_err(|e| {
            eprintln!("  [erro] {e}");
            1
        })?;
    }
    println!("  [ok] {} atalho(s) do simple-tts removido(s).", to_reset.len() + extra_resets.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_quote_and_split_roundtrip() {
        let tricky = "/home/josé/o'connor \"dir\"/tts";
        let cmd = format!("{} pt", shell_quote(tricky));
        let argv = shell_split(&cmd).expect("split");
        assert_eq!(argv, vec![tricky, "pt"]);
    }

    #[test]
    fn gvariant_array_and_string_parsing() {
        assert!(parse_gvariant_array("@as []").is_empty());
        let arr = parse_gvariant_array("['/a/custom0/', \"/b/simple-tts-pt/\"]");
        assert_eq!(arr, vec!["/a/custom0/", "/b/simple-tts-pt/"]);
        assert_eq!(parse_gvariant_str("'it\\'s ok'"), "it's ok");
    }

    #[test]
    fn legacy_custom_path_detection() {
        assert!(is_legacy_custom_path("/org/.../custom0/"));
        assert!(is_legacy_custom_path("/org/.../custom12"));
        assert!(!is_legacy_custom_path("/org/.../simple-tts-pt/"));
        assert!(!is_legacy_custom_path("/org/.../custom/"));
    }
}
