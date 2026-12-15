#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RAW_DIR="${SIMPLE_TTS_DIR:-$HOME/piper}"
PURGE=0

die()  { printf '  \033[1;31m[erro]\033[0m %s\n' "$*" >&2; exit 1; }
usage(){ echo "Uso: ./uninstall.sh [--dir DIR] [--purge]"; }
need() { [[ $# -ge 2 && -n "$2" && "$2" != -* ]] || { echo "Erro: '$1' requer valor." >&2; usage >&2; exit 1; }; }

while [[ $# -gt 0 ]]; do
    case "$1" in
        --dir) need "$@"; RAW_DIR="$2"; shift 2 ;;
        --purge) PURGE=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) echo "Opção desconhecida: $1" >&2; usage >&2; exit 1 ;;
    esac
done

command -v realpath >/dev/null 2>&1 || die "Comando 'realpath' não encontrado."
raw_abs="${RAW_DIR/#\~/$HOME}"
[[ "$raw_abs" != /* ]] && raw_abs="$PWD/$raw_abs"
raw_abs="${raw_abs%/}"
[[ -n "$raw_abs" && ! -L "$raw_abs" ]] || die "Diretório inválido ou symlink: '$RAW_DIR'."
dir="$(realpath -m "$raw_abs")"
home_real="$(realpath -m "$HOME")"
[[ -n "$dir" && "$dir" != "/" && "$dir" != "$home_real" && ! -L "$dir" ]] || die "Diretório inválido: '$dir'."
INSTALL_DIR="$dir"

state="$INSTALL_DIR/.simple-tts-state"
if [[ ! -f "$state" || -L "$state" ]] || ! grep -Fxq "simple-tts-install=1" "$state"; then
    die "Nenhuma instalação reconhecida do simple-tts em '$INSTALL_DIR' (marcador .simple-tts-state ausente)."
fi

echo "==> Encerrando daemon..."
if [[ -f "$INSTALL_DIR/tts" && ! -L "$INSTALL_DIR/tts" && -x "$INSTALL_DIR/tts" ]]; then
    "$INSTALL_DIR/tts" shutdown || die "Não foi possível encerrar o daemon em execução."
elif [[ -f "$INSTALL_DIR/tts.sh" && ! -L "$INSTALL_DIR/tts.sh" && -x "$INSTALL_DIR/tts.sh" ]]; then
    "$INSTALL_DIR/tts.sh" shutdown || die "Não foi possível encerrar o daemon legado."
fi

if grep -Fxq "shortcuts_installed=1" "$state"; then
    echo "==> Removendo atalhos do GNOME..."
    python3 "$REPO_DIR/src/setup_shortcuts.py" --remove --tts-bin "$INSTALL_DIR/tts" || true
fi

rm -f -- "$INSTALL_DIR/tts" "$INSTALL_DIR/tts.sh" "$INSTALL_DIR/tts_daemon.py" "$state"

if [[ "$PURGE" -eq 1 ]]; then
    echo "==> Removendo modelos e ambiente dedicados em $INSTALL_DIR..."
    for f in \
        pt_BR-faber-medium.onnx pt_BR-faber-medium.onnx.json \
        en_US-lessac-medium.onnx en_US-lessac-medium.onnx.json \
        .simple-tts-lock.sha256 .simple-tts-manifest; do
        [[ ! -L "$INSTALL_DIR/$f" ]] && rm -f -- "$INSTALL_DIR/$f"
    done
    if [[ -d "$INSTALL_DIR/.venv-simple-tts" && ! -L "$INSTALL_DIR/.venv-simple-tts" ]]; then
        rm -rf -- "$INSTALL_DIR/.venv-simple-tts"
    fi
    rmdir -- "$INSTALL_DIR" 2>/dev/null || true
else
    echo "  [info] Ambiente e modelos mantidos em $INSTALL_DIR (use --purge para removê-los)."
fi

echo "Desinstalação concluída."
