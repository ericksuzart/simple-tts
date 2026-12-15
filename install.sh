#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RAW_DIR="${SIMPLE_TTS_DIR:-$HOME/piper}"
LOCK_FILE="$REPO_DIR/requirements.lock"

PIPER_VERSION="1.9.1"
VOICES_COMMIT="58a8b9408e89ae616f72cdef2df05ebce43aa58d"
VOICES_BASE="https://huggingface.co/rhasspy/piper-voices/resolve/${VOICES_COMMIT}"

MODELS=(
    "pt/pt_BR/faber/medium/pt_BR-faber-medium.onnx|75e913eb463db0b6ac7ddf68d3e4c9ac19ace36dc3b710a81039b448352b8ffc"
    "pt/pt_BR/faber/medium/pt_BR-faber-medium.onnx.json|6b6801319e5a70aa4d75c63343515f55d1cd671ecd1ac511586bc16216812261"
    "en/en_US/lessac/medium/en_US-lessac-medium.onnx|5efe09e69902187827af646e1a6e9d269dee769f9877d17b16b1b46eeaaf019f"
    "en/en_US/lessac/medium/en_US-lessac-medium.onnx.json|efe19c417bed055f2d69908248c6ba650fa135bc868b0e6abb3da181dab690a0"
)

FORCE=0
SETUP_SHORTCUTS=1
PT_KEY="<Control><Alt>r"
EN_KEY="<Shift><Alt>r"
STOP_KEY="<Control><Alt>s"
CLEANUP=()

trap 'for p in "${CLEANUP[@]}"; do [[ -n "$p" ]] && rm -rf -- "$p"; done' EXIT
log()  { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
ok()   { printf '  \033[1;32m[ok]\033[0m %s\n' "$*"; }
warn() { printf '  \033[1;33m[aviso]\033[0m %s\n' "$*"; }
die()  { printf '  \033[1;31m[erro]\033[0m %s\n' "$*" >&2; exit 1; }
usage(){ echo "Uso: ./install.sh [--dir DIR] [--force] [--no-shortcuts] [--pt-key K] [--en-key K] [--stop-key K]"; }
need() { [[ $# -ge 2 && -n "$2" && "$2" != -* ]] || { echo "Erro: '$1' requer valor." >&2; usage >&2; exit 1; }; }

write_atomic() {
    local dest="$1" content="$2"
    [[ ! -L "$dest" ]] || die "Destino inseguro (symlink): $dest"
    local tmp
    tmp="$(mktemp "$INSTALL_DIR/.simple-tts-tmp.XXXXXX")"
    CLEANUP+=("$tmp")
    printf '%s\n' "$content" > "$tmp"
    mv -f -- "$tmp" "$dest"
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --dir) need "$@"; RAW_DIR="$2"; shift 2 ;;
        --force) FORCE=1; shift ;;
        --no-shortcuts) SETUP_SHORTCUTS=0; shift ;;
        --pt-key) need "$@"; PT_KEY="$2"; shift 2 ;;
        --en-key) need "$@"; EN_KEY="$2"; shift 2 ;;
        --stop-key) need "$@"; STOP_KEY="$2"; shift 2 ;;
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

log "Verificando dependências..."
pm=""
for cand in apt-get dnf pacman; do command -v "$cand" >/dev/null 2>&1 && { pm="$cand"; break; }; done

pkgs=()
command -v python3   >/dev/null 2>&1 || pkgs+=("$([[ "$pm" == "pacman" ]] && echo python || echo python3)")
command -v curl      >/dev/null 2>&1 || pkgs+=(curl)
command -v sha256sum >/dev/null 2>&1 || pkgs+=(coreutils)
if ! command -v python3 >/dev/null 2>&1 || ! python3 -m ensurepip --version >/dev/null 2>&1; then
    case "$pm" in apt-get) pkgs+=(python3-venv) ;; dnf) pkgs+=(python3-pip) ;; pacman) pkgs+=(python-pip) ;; *) pkgs+=(python3-venv) ;; esac
fi
if [[ -n "${WAYLAND_DISPLAY:-}" ]]; then
    command -v wl-paste >/dev/null 2>&1 || pkgs+=(wl-clipboard)
else
    command -v xsel >/dev/null 2>&1 || command -v xclip >/dev/null 2>&1 || pkgs+=(xsel)
fi
if ! command -v pw-cat >/dev/null 2>&1 && ! command -v aplay >/dev/null 2>&1; then
    case "$pm" in apt-get) pkgs+=(pipewire-bin alsa-utils) ;; dnf) pkgs+=(pipewire-utils alsa-utils) ;; *) pkgs+=(pipewire alsa-utils) ;; esac
fi

if [[ ${#pkgs[@]} -eq 0 ]]; then
    ok "Dependências já instaladas."
else
    log "Instalando: ${pkgs[*]}"
    case "$pm" in
        apt-get) sudo apt-get update -qq && sudo apt-get install -y "${pkgs[@]}" ;;
        dnf)     sudo dnf install -y "${pkgs[@]}" ;;
        pacman)  sudo pacman -S --needed --noconfirm "${pkgs[@]}" ;;
        *)       die "Instale manualmente: ${pkgs[*]}" ;;
    esac
fi

py_ver="$(python3 --version 2>&1)"
[[ "$py_ver" =~ ^Python[[:space:]]+([0-9]+)\.([0-9]+) ]] || die "Versão Python desconhecida: $py_ver"
(( BASH_REMATCH[1] > 3 || (BASH_REMATCH[1] == 3 && BASH_REMATCH[2] >= 12) )) || die "Python 3.12+ obrigatório ($py_ver)."
python3 -m ensurepip --version >/dev/null 2>&1 || die "Módulo Python venv/ensurepip indisponível."

state="$INSTALL_DIR/.simple-tts-state"
had_shortcuts=0
if [[ -f "$state" && ! -L "$state" ]]; then
    grep -Fxq "shortcuts_installed=1" "$state" && had_shortcuts=1
    if [[ -f "$INSTALL_DIR/tts" && ! -L "$INSTALL_DIR/tts" && -x "$INSTALL_DIR/tts" ]]; then
        "$INSTALL_DIR/tts" shutdown || die "Daemon anterior não encerrou."
    elif [[ -f "$INSTALL_DIR/tts.sh" && ! -L "$INSTALL_DIR/tts.sh" && -x "$INSTALL_DIR/tts.sh" ]]; then
        "$INSTALL_DIR/tts.sh" shutdown || die "Daemon legado não encerrou."
    fi
fi

log "Verificando piper-tts ${PIPER_VERSION} (requirements.lock)..."
[[ -f "$LOCK_FILE" ]] || die "Arquivo ausente: $LOCK_FILE"
mkdir -p -- "$INSTALL_DIR"
venv="$INSTALL_DIR/.venv-simple-tts"
stamp="$INSTALL_DIR/.simple-tts-lock.sha256"
lock_sha="$(sha256sum "$LOCK_FILE" | awk '{print $1}')"
[[ ! -L "$venv" && ! -L "$stamp" ]] || die "Caminho inseguro (symlink) em $INSTALL_DIR."

if [[ "$FORCE" -eq 0 && -x "$venv/bin/piper" && -f "$stamp" && "$(cat "$stamp")" == "$lock_sha" ]] && "$venv/bin/piper" --help >/dev/null 2>&1; then
    ok "Ambiente piper-tts ${PIPER_VERSION} já verificado."
else
    rm -rf -- "$venv"
    rm -f -- "$stamp"
    if ! python3 -m venv "$venv" \
        || ! "$venv/bin/pip" install --disable-pip-version-check --no-input --require-hashes --no-deps --only-binary=:all: -r "$LOCK_FILE" \
        || ! "$venv/bin/piper" --help >/dev/null 2>&1; then
        rm -rf -- "$venv"
        die "Falha ao instalar piper-tts ${PIPER_VERSION}."
    fi
    write_atomic "$stamp" "$lock_sha"
    ok "piper-tts ${PIPER_VERSION} instalado e verificado."
fi

log "Verificando modelos de voz (${VOICES_COMMIT:0:12})..."
for spec in "${MODELS[@]}"; do
    rel="${spec%|*}"
    sha="${spec#*|}"
    dest="$INSTALL_DIR/$(basename "$rel")"
    [[ ! -L "$dest" ]] || die "Destino inseguro (symlink): $dest"
    if [[ "$FORCE" -eq 0 && -s "$dest" && "$(sha256sum "$dest" | awk '{print $1}')" == "$sha" ]]; then
        ok "Verificado: $(basename "$dest")"
        continue
    fi
    tmp="$(mktemp "$INSTALL_DIR/.download.XXXXXX")"
    CLEANUP+=("$tmp")
    echo "  Baixando $(basename "$dest")..."
    curl -fL --progress-bar -o "$tmp" "$VOICES_BASE/$rel"
    [[ "$(sha256sum "$tmp" | awk '{print $1}')" == "$sha" ]] || die "SHA-256 inválido: $(basename "$dest")"
    mv -f -- "$tmp" "$dest"
    ok "Baixado e verificado: $(basename "$dest")"
done

log "Instalando executável em $INSTALL_DIR..."
[[ ! -L "$INSTALL_DIR/tts" ]] || die "Destino inseguro (symlink): $INSTALL_DIR/tts"
install -m 755 -- "$REPO_DIR/src/tts" "$INSTALL_DIR/tts"
rm -f -- "$INSTALL_DIR/tts_daemon.py" "$INSTALL_DIR/.simple-tts-manifest"
ok "tts instalado."

shortcuts_val="$had_shortcuts"
if [[ "$SETUP_SHORTCUTS" -eq 0 ]]; then
    warn "Atalhos pulados (--no-shortcuts)."
else
    log "Configurando atalhos no GNOME..."
    if python3 "$REPO_DIR/src/setup_shortcuts.py" --tts-bin "$INSTALL_DIR/tts" --pt-key "$PT_KEY" --en-key "$EN_KEY" --stop-key "$STOP_KEY"; then
        shortcuts_val=1
        rm -f -- "$INSTALL_DIR/tts.sh"
    else
        warn "GNOME indisponível. Configure manualmente: $INSTALL_DIR/tts {pt|en|stop}"
    fi
fi
write_atomic "$state" $'simple-tts-install=1\nshortcuts_installed='"$shortcuts_val"

log "Validando síntese (PT-BR e EN-US) e player..."
"$INSTALL_DIR/tts" check || die "Falha na validação. Veja daemon.log."
ok "Tudo validado! Engine: piper-tts ${PIPER_VERSION} | Dir: $INSTALL_DIR"
