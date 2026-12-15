#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RAW_DIR="${SIMPLE_TTS_DIR:-$HOME/piper}"
PURGE=0

die()  { printf '  \033[1;31m[erro]\033[0m %s\n' "$*" >&2; exit 1; }
usage(){ echo "Uso: ./uninstall.sh [--dir DIR] [--purge]"; }
need() { [[ $# -ge 2 && -n "$2" && "$2" != -* ]] || { echo "Erro: '$1' requer valor." >&2; usage >&2; exit 1; }; }

is_trusted_bin() {
    local p="$1"
    [[ -f "$p" && ! -L "$p" && -x "$p" && -O "$p" ]] || return 1
    local mode
    mode="$(stat -c '%a' "$p")"
    (( (8#$mode & 8#0022) == 0 ))
}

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

[[ -d "$INSTALL_DIR" && ! -L "$INSTALL_DIR" && -O "$INSTALL_DIR" ]] || die "Diretório inválido ou não pertence ao usuário atual: '$INSTALL_DIR'."
dir_mode="$(stat -c '%a' "$INSTALL_DIR")"
(( (8#$dir_mode & 8#0022) == 0 )) || die "Diretório gravável por grupo/outros (inseguro): '$INSTALL_DIR' (modo $dir_mode)."

state="$INSTALL_DIR/.simple-tts-state"
if [[ ! -f "$state" || -L "$state" || ! -O "$state" ]]; then
    die "Nenhuma instalação reconhecida do simple-tts em '$INSTALL_DIR' (marcador .simple-tts-state ausente ou inválido)."
fi
state_mode="$(stat -c '%a' "$state")"
(( (8#$state_mode & 8#0022) == 0 )) || die "Arquivo de estado gravável por grupo/outros (inseguro): '$state' (modo $state_mode)."
grep -Fxq "simple-tts-install=1" "$state" || die "Marcador simple-tts-install=1 ausente em '$state'."

CTRL_BIN=""
if is_trusted_bin "$REPO_DIR/target/release/tts"; then
    CTRL_BIN="$REPO_DIR/target/release/tts"
elif is_trusted_bin "$INSTALL_DIR/tts"; then
    CTRL_BIN="$INSTALL_DIR/tts"
fi

echo "==> Encerrando daemon..."
if [[ -n "$CTRL_BIN" ]]; then
    "$CTRL_BIN" --dir "$INSTALL_DIR" shutdown || die "Não foi possível encerrar o daemon em execução."
elif [[ -e "$INSTALL_DIR/tts" ]]; then
    die "Executável '$INSTALL_DIR/tts' não passou na verificação de propriedade/permissões."
fi

if grep -Fxq "shortcuts_installed=1" "$state"; then
    echo "==> Removendo atalhos do GNOME..."
    [[ -n "$CTRL_BIN" ]] || die "Binário indisponível para remover atalhos do GNOME; estado preservado."
    rc=0
    "$CTRL_BIN" remove-shortcuts --tts-bin "$INSTALL_DIR/tts" || rc=$?
    if [[ "$rc" -ne 0 ]]; then
        die "Falha ao remover atalhos do GNOME (código $rc); estado preservado para nova tentativa."
    fi
fi

declare -A ALLOWED_MODELS=(
    ["pt_BR-cadu-medium.onnx"]=1
    ["pt_BR-cadu-medium.onnx.json"]=1
    ["en_US-ryan-medium.onnx"]=1
    ["en_US-ryan-medium.onnx.json"]=1
)
owned_files=()
while IFS= read -r line; do
    if [[ "$line" == owned_file=* ]]; then
        f="${line#owned_file=}"
        [[ -n "${ALLOWED_MODELS[$f]:-}" ]] && owned_files+=("$f")
    fi
done < "$state"

[[ ! -L "$INSTALL_DIR/tts" ]] && rm -f -- "$INSTALL_DIR/tts"
rm -f -- "$state"

if [[ "$PURGE" -eq 1 ]]; then
    echo "==> Removendo modelos gerenciados e runtime dedicados em $INSTALL_DIR..."
    for f in \
        .libonnxruntime-simple-tts.so .libonnxruntime-simple-tts.sha256 \
        .espeak-ng-data-simple-tts.sha256 \
        "${owned_files[@]}"; do
        [[ -f "$INSTALL_DIR/$f" && ! -L "$INSTALL_DIR/$f" ]] && rm -f -- "$INSTALL_DIR/$f"
    done
    if [[ -d "$INSTALL_DIR/.espeak-ng-data-simple-tts" && ! -L "$INSTALL_DIR/.espeak-ng-data-simple-tts" ]]; then
        rm -rf -- "$INSTALL_DIR/.espeak-ng-data-simple-tts"
    fi
    rmdir -- "$INSTALL_DIR" 2>/dev/null || true
else
    echo "  [info] Runtime e modelos mantidos em $INSTALL_DIR (use --purge para removê-los)."
fi

echo "Desinstalação concluída."
