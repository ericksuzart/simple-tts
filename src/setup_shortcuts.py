#!/usr/bin/env python3
"""Register or remove dedicated GNOME custom keyboard shortcuts for simple-tts."""

from __future__ import annotations

import argparse
import ast
import json
import os
import re
import shlex
import shutil
import subprocess
import sys

BASE = "org.gnome.settings-daemon.plugins.media-keys"
ITEM = f"{BASE}.custom-keybinding"
PREFIX = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/"
OWNED = {"pt": f"{PREFIX}simple-tts-pt/", "en": f"{PREFIX}simple-tts-en/", "stop": f"{PREFIX}simple-tts-stop/"}
LEGACY_RE = re.compile(r"/custom\d+/?$")


def gget(*args: str) -> str:
    return subprocess.check_output(["gsettings", "get", *args], text=True).strip()


def gset(*args: str) -> None:
    subprocess.run(["gsettings", "set", *args], check=True)


def gstr(val: str) -> str:
    return json.dumps(val, ensure_ascii=False)


def get_paths() -> list[str]:
    raw = gget(BASE, "custom-keybindings")
    return list(ast.literal_eval(raw[4:] if raw.startswith("@as ") else raw))


def set_paths(paths: list[str]) -> None:
    gset(BASE, "custom-keybindings", "[" + ", ".join(gstr(p) for p in paths) + "]" if paths else "@as []")


def get_prop(path: str, prop: str) -> str:
    raw = gget(f"{ITEM}:{path}", prop)
    try:
        return str(ast.literal_eval(raw))
    except Exception:
        return raw.strip("'")


def targets_install(cmd: str, install_dir: str, exact: bool) -> bool:
    try:
        argv = shlex.split(cmd.strip())
    except ValueError:
        return False
    if not argv:
        return False
    exe = os.path.realpath(os.path.expanduser(argv[0]))
    if exe not in {os.path.realpath(os.path.join(install_dir, n)) for n in ("tts", "tts.sh")}:
        return False
    return (len(argv) == 2 and argv[1] in OWNED) if exact else True


def install(tts_bin: str, keys: dict[str, str]) -> None:
    tts_real = os.path.realpath(tts_bin)
    inst_dir = os.path.dirname(tts_real)
    desired = [(OWNED[k], f"{k} - tts", shlex.join([tts_real, k]), keys[k]) for k in ("pt", "en", "stop")]
    owned_set = set(OWNED.values())

    paths, migrated = [], False
    for p in get_paths():
        if p not in owned_set and LEGACY_RE.search(p) and targets_install(get_prop(p, "command"), inst_dir, exact=True):
            subprocess.run(["gsettings", "reset-recursively", f"{ITEM}:{p}"], check=False)
            migrated = True
        else:
            paths.append(p)

    bindings = {b.lower(): name for _, name, _, b in desired}
    for p in paths:
        if p in owned_set:
            old = get_prop(p, "command")
            if old and not targets_install(old, inst_dir, exact=False):
                print(f"  [aviso] Sobrescrevendo '{p}' de outra instalação ({old}).", file=sys.stderr)
        elif (b := get_prop(p, "binding").lower()) in bindings:
            print(f"  [aviso] Conflito de tecla {b}: '{get_prop(p, 'name')}' vs '{bindings[b]}'.", file=sys.stderr)

    changed = migrated
    for path, name, cmd, key in desired:
        if path not in paths:
            paths.append(path)
            changed = True
        for prop, val in (("name", name), ("command", cmd), ("binding", key)):
            gset(f"{ITEM}:{path}", prop, gstr(val))
        print(f"  [ok] {name:<10} ({key}) -> {cmd}")
    if changed:
        set_paths(paths)


def remove(tts_bin: str | None) -> None:
    inst_dir = os.path.dirname(os.path.realpath(tts_bin)) if tts_bin else None
    owned_set = set(OWNED.values())
    kept, removed = [], 0
    for p in get_paths():
        if p not in owned_set:
            kept.append(p)
            continue
        if inst_dir is not None:
            cmd = get_prop(p, "command")
            if cmd and not targets_install(cmd, inst_dir, exact=False):
                kept.append(p)
                continue
        subprocess.run(["gsettings", "reset-recursively", f"{ITEM}:{p}"], check=False)
        removed += 1
    if removed:
        set_paths(kept)
        print(f"  [ok] {removed} atalho(s) do simple-tts removido(s).")
    else:
        print("  [info] Nenhum atalho desta instalação encontrado no GNOME.")


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--tts-bin")
    ap.add_argument("--pt-key", default="<Control><Alt>r")
    ap.add_argument("--en-key", default="<Shift><Alt>r")
    ap.add_argument("--stop-key", default="<Control><Alt>s")
    ap.add_argument("--remove", action="store_true")
    args = ap.parse_args()

    if not shutil.which("gsettings"):
        sys.exit(2)
    try:
        if BASE not in subprocess.check_output(["gsettings", "list-schemas"], text=True).splitlines():
            sys.exit(2)
    except Exception:
        sys.exit(2)

    if args.remove:
        remove(args.tts_bin)
    elif args.tts_bin:
        install(args.tts_bin, {"pt": args.pt_key, "en": args.en_key, "stop": args.stop_key})
    else:
        ap.error("--tts-bin obrigatório")


if __name__ == "__main__":
    main()
