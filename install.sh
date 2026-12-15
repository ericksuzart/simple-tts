#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RAW_DIR="${SIMPLE_TTS_DIR:-$HOME/piper}"

ORT_VERSION="1.32.0"
ESPEAK_WHL_VERSION="1.9.1"
VOICES_COMMIT="58a8b9408e89ae616f72cdef2df05ebce43aa58d"
VOICES_BASE="https://huggingface.co/rhasspy/piper-voices/resolve/${VOICES_COMMIT}"

MODELS=(
    "pt/pt_BR/cadu/medium/pt_BR-cadu-medium.onnx|d5a662e3f606d5a49dd29ba9ce90c304ae45dd9543f8b0c773bcb0de282499de"
    "pt/pt_BR/cadu/medium/pt_BR-cadu-medium.onnx.json|28c27ae86debf5e304176c5be533bbb3a483e456f42272eeb7dbfede48dae741"
    "en/en_US/ryan/medium/en_US-ryan-medium.onnx|33b53106e049f68a51f014e4fa10bf5a04e0f7d6668692dc05228cc4554c1d71"
    "en/en_US/ryan/medium/en_US-ryan-medium.onnx.json|d29061675e660113d51f81650e922134d94cab750271f9ce2bcb05121f925a60"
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

check_regular_dest() {
    local p="$1"
    [[ ! -L "$p" ]] || die "Destino inseguro (symlink): $p"
    [[ ! -e "$p" || -f "$p" ]] || die "Destino não é arquivo regular: $p"
}

check_dir_dest() {
    local p="$1"
    [[ ! -L "$p" ]] || die "Destino inseguro (symlink): $p"
    [[ ! -e "$p" || -d "$p" ]] || die "Destino não é diretório: $p"
}

check_owned_dir() {
    local p="$1"
    [[ -d "$p" && ! -L "$p" ]] || die "Diretório inválido: $p"
    [[ -O "$p" ]] || die "Diretório não pertence ao usuário atual: $p"
    local mode
    mode="$(stat -c '%a' "$p")"
    (( (8#$mode & 8#0022) == 0 )) || die "Diretório gravável por grupo/outros (inseguro): $p (modo $mode)"
}

check_owned_file() {
    local p="$1"
    [[ -f "$p" && ! -L "$p" && -O "$p" ]] || die "Arquivo inválido ou não pertence ao usuário atual: $p"
    local mode
    mode="$(stat -c '%a' "$p")"
    (( (8#$mode & 8#0022) == 0 )) || die "Arquivo gravável por grupo/outros (inseguro): $p (modo $mode)"
}

write_atomic() {
    local dest="$1" content="$2"
    check_regular_dest "$dest"
    local tmp
    tmp="$(mktemp "$INSTALL_DIR/.simple-tts-tmp.XXXXXX")"
    CLEANUP+=("$tmp")
    printf '%s\n' "$content" > "$tmp"
    mv -fT -- "$tmp" "$dest"
}

dir_tree_sha256() {
    local d="$1"
    # Reject any symlinks or special files inside the managed data tree.
    if [[ -n "$(find "$d" ! -type f ! -type d -print -quit)" ]]; then
        return 1
    fi
    (
        cd "$d"
        LC_ALL=C find . -type f -print | LC_ALL=C sort | while IFS= read -r f; do
            sha256sum -- "$f"
        done
    ) | sha256sum | awk '{print $1}'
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

case "$(uname -m)" in
    x86_64)
        ORT_ARCH="x64"
        ORT_SHA256="bb169b7e374731730d2ae406fb39de7be4b315f413a9132efe896261c31bb503"
        ORT_SO_SHA256="4213d6d8c42ac4754865849cb139d31fc39127db6a326babf90bbc81a6eb52fc"
        ESPEAK_WHL="piper_tts-${ESPEAK_WHL_VERSION}-cp39-abi3-manylinux_2_17_x86_64.manylinux2014_x86_64.manylinux_2_28_x86_64.whl"
        ESPEAK_WHL_SHA256="caf5a2daf52232266ba32e3f6084bec162ad1a56d81e72f5bae27bdee1ef5b63"
        ;;
    aarch64|arm64)
        ORT_ARCH="aarch64"
        ORT_SHA256="81a46251dd90da4122f4b9ceb4433f836fbc79ee1eddffca7c09033af81a1939"
        ORT_SO_SHA256=""
        ESPEAK_WHL="piper_tts-${ESPEAK_WHL_VERSION}-cp39-abi3-manylinux_2_17_aarch64.manylinux2014_aarch64.manylinux_2_28_aarch64.whl"
        ESPEAK_WHL_SHA256="3e836518b8d8d2567d639399b974a99f97c9d0e990c3ca79470c837e21201224"
        ;;
    *) die "Arquitetura não suportada: $(uname -m)" ;;
esac
ESPEAK_TREE_SHA256="a0ca9fade4c27391caa4f9aa162c8b8175cc4c5a707f1026c6571b7556c999e7"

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
command -v curl      >/dev/null 2>&1 || pkgs+=(curl)
command -v sha256sum >/dev/null 2>&1 || pkgs+=(coreutils)
command -v tar       >/dev/null 2>&1 || pkgs+=(tar)
command -v unzip     >/dev/null 2>&1 || pkgs+=(unzip)
has_espeak() {
    (command -v ldconfig >/dev/null 2>&1 && ldconfig -p 2>/dev/null || /sbin/ldconfig -p 2>/dev/null || true) | grep -q 'libespeak-ng\.so\.1' && return 0
    compgen -G '/usr/lib*/libespeak-ng.so.1*' >/dev/null 2>&1 && return 0
    compgen -G '/usr/lib/*-linux-gnu/libespeak-ng.so.1*' >/dev/null 2>&1 && return 0
    return 1
}
if ! has_espeak; then
    case "$pm" in apt-get) pkgs+=(libespeak-ng1) ;; dnf|pacman) pkgs+=(espeak-ng) ;; *) pkgs+=(libespeak-ng1) ;; esac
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
    ok "Dependências de sistema já instaladas."
else
    log "Instalando: ${pkgs[*]}"
    case "$pm" in
        apt-get) sudo apt-get update -qq && sudo apt-get install -y "${pkgs[@]}" ;;
        dnf)     sudo dnf install -y "${pkgs[@]}" ;;
        pacman)  sudo pacman -S --needed --noconfirm "${pkgs[@]}" ;;
        *)       die "Instale manualmente: ${pkgs[*]}" ;;
    esac
fi

command -v cargo >/dev/null 2>&1 || die "Toolchain Rust (cargo) não encontrado. Instale via https://rustup.rs"

log "Compilando simple-tts (Rust release --locked)..."
cargo build --manifest-path "$REPO_DIR/Cargo.toml" --release --locked
BUILT_BIN="$REPO_DIR/target/release/tts"
[[ -f "$BUILT_BIN" && -x "$BUILT_BIN" ]] || die "Binário compilado ausente: $BUILT_BIN"
ok "Binário compilado: $BUILT_BIN"

if [[ ! -e "$INSTALL_DIR" ]]; then
    mkdir -p -- "$INSTALL_DIR"
    chmod 755 -- "$INSTALL_DIR"
fi
check_owned_dir "$INSTALL_DIR"

state="$INSTALL_DIR/.simple-tts-state"
check_regular_dest "$state"
had_shortcuts=0
declare -A prev_owned=()
if [[ -f "$state" ]]; then
    check_owned_file "$state"
    if grep -Fxq "simple-tts-install=1" "$state"; then
        grep -Fxq "shortcuts_installed=1" "$state" && had_shortcuts=1
        while IFS= read -r line; do
            if [[ "$line" == owned_file=* ]]; then
                f="${line#owned_file=}"
                [[ -n "$f" && "$f" != */* && "$f" != "." && "$f" != ".." ]] && prev_owned["$f"]=1
            fi
        done < "$state"
        # Shut down any previous daemon using the freshly built binary (never execute untrusted pre-existing binaries).
        "$BUILT_BIN" --dir "$INSTALL_DIR" shutdown || die "Daemon anterior não encerrou."
    fi
fi

log "Verificando ONNX Runtime ${ORT_VERSION} (${ORT_ARCH})..."
ort_so="$INSTALL_DIR/.libonnxruntime-simple-tts.so"
ort_stamp="$INSTALL_DIR/.libonnxruntime-simple-tts.sha256"
check_regular_dest "$ort_so"
check_regular_dest "$ort_stamp"

ort_valid=0
if [[ "$FORCE" -eq 0 && -s "$ort_so" ]]; then
    actual_ort_sha="$(sha256sum "$ort_so" | awk '{print $1}')"
    if [[ -n "$ORT_SO_SHA256" ]]; then
        [[ "$actual_ort_sha" == "$ORT_SO_SHA256" ]] && ort_valid=1
    elif [[ -f "$ort_stamp" ]]; then
        rec_pkg="$(awk -F= '$1=="pkg"{print $2}' "$ort_stamp")"
        rec_file="$(awk -F= '$1=="file"{print $2}' "$ort_stamp")"
        [[ "$rec_pkg" == "$ORT_SHA256" && -n "$rec_file" && "$actual_ort_sha" == "$rec_file" ]] && ort_valid=1
    fi
fi

if [[ "$ort_valid" -eq 1 ]]; then
    ok "ONNX Runtime ${ORT_VERSION} verificado (SHA-256 ok)."
else
    ort_tgz="$(mktemp "$INSTALL_DIR/.ort.XXXXXX.tgz")"
    ort_dir="$(mktemp -d "$INSTALL_DIR/.ort-extract.XXXXXX")"
    CLEANUP+=("$ort_tgz" "$ort_dir")
    echo "  Baixando onnxruntime-linux-${ORT_ARCH}-${ORT_VERSION}.tgz..."
    curl -fL --progress-bar -o "$ort_tgz" \
        "https://github.com/microsoft/onnxruntime/releases/download/v${ORT_VERSION}/onnxruntime-linux-${ORT_ARCH}-${ORT_VERSION}.tgz"
    [[ "$(sha256sum "$ort_tgz" | awk '{print $1}')" == "$ORT_SHA256" ]] || die "SHA-256 inválido: ONNX Runtime ${ORT_VERSION}"
    tar -xzf "$ort_tgz" -C "$ort_dir" --strip-components=2 \
        "onnxruntime-linux-${ORT_ARCH}-${ORT_VERSION}/lib/libonnxruntime.so.${ORT_VERSION}"
    extracted_so="$ort_dir/libonnxruntime.so.${ORT_VERSION}"
    [[ -f "$extracted_so" && ! -L "$extracted_so" ]] || die "libonnxruntime.so ausente no pacote."
    chmod 755 -- "$extracted_so"
    file_sha="$(sha256sum "$extracted_so" | awk '{print $1}')"
    [[ -z "$ORT_SO_SHA256" || "$file_sha" == "$ORT_SO_SHA256" ]] || die "SHA-256 inesperado para libonnxruntime.so extraído."
    mv -fT -- "$extracted_so" "$ort_so"
    write_atomic "$ort_stamp" $'pkg='"$ORT_SHA256"$'\nfile='"$file_sha"
    ok "ONNX Runtime ${ORT_VERSION} instalado e verificado."
fi

log "Verificando dados fonéticos espeak-ng (piper v${ESPEAK_WHL_VERSION})..."
espeak_dir="$INSTALL_DIR/.espeak-ng-data-simple-tts"
espeak_stamp="$INSTALL_DIR/.espeak-ng-data-simple-tts.sha256"
check_dir_dest "$espeak_dir"
check_regular_dest "$espeak_stamp"

espeak_valid=0
if [[ "$FORCE" -eq 0 && -d "$espeak_dir" ]]; then
    actual_tree="$(dir_tree_sha256 "$espeak_dir" || true)"
    [[ -n "$actual_tree" && "$actual_tree" == "$ESPEAK_TREE_SHA256" ]] && espeak_valid=1
fi

if [[ "$espeak_valid" -eq 1 ]]; then
    ok "espeak-ng-data verificado (SHA-256 ok)."
else
    espeak_whl="$(mktemp "$INSTALL_DIR/.espeak.XXXXXX.whl")"
    espeak_tmp="$(mktemp -d "$INSTALL_DIR/.espeak-extract.XXXXXX")"
    CLEANUP+=("$espeak_whl" "$espeak_tmp")
    echo "  Baixando dados fonéticos (piper v${ESPEAK_WHL_VERSION})..."
    curl -fL --progress-bar -o "$espeak_whl" \
        "https://github.com/OHF-Voice/piper1-gpl/releases/download/v${ESPEAK_WHL_VERSION}/${ESPEAK_WHL}"
    [[ "$(sha256sum "$espeak_whl" | awk '{print $1}')" == "$ESPEAK_WHL_SHA256" ]] || die "SHA-256 inválido: ${ESPEAK_WHL}"
    unzip -q "$espeak_whl" 'piper_tts/espeak-ng-data/*' -d "$espeak_tmp"
    new_data="$espeak_tmp/piper_tts/espeak-ng-data"
    [[ -d "$new_data" && ! -L "$new_data" ]] || die "espeak-ng-data ausente no pacote."
    tree_sha="$(dir_tree_sha256 "$new_data")" || die "Árvore espeak-ng-data contém entradas inválidas."
    [[ "$tree_sha" == "$ESPEAK_TREE_SHA256" ]] || die "SHA-256 inesperado na árvore espeak-ng-data."

    # Safe directory swap with backup rollback on failure.
    if [[ -d "$espeak_dir" ]]; then
        espeak_bak="$(mktemp -d "$INSTALL_DIR/.espeak-bak.XXXXXX")"
        rmdir -- "$espeak_bak"
        mv -T -- "$espeak_dir" "$espeak_bak"
        if mv -T -- "$new_data" "$espeak_dir"; then
            rm -rf -- "$espeak_bak"
        else
            mv -T -- "$espeak_bak" "$espeak_dir" || true
            die "Falha ao substituir $espeak_dir"
        fi
    else
        mv -T -- "$new_data" "$espeak_dir"
    fi
    write_atomic "$espeak_stamp" $'pkg='"$ESPEAK_WHL_SHA256"$'\ntree='"$tree_sha"
    ok "espeak-ng-data instalado e verificado."
fi

log "Verificando modelos de voz (${VOICES_COMMIT:0:12})..."
declare -A owned_models=()
for spec in "${MODELS[@]}"; do
    rel="${spec%|*}"
    sha="${spec#*|}"
    base="$(basename "$rel")"
    dest="$INSTALL_DIR/$base"
    check_regular_dest "$dest"
    if [[ "$FORCE" -eq 0 && -s "$dest" && "$(sha256sum "$dest" | awk '{print $1}')" == "$sha" ]]; then
        [[ -n "${prev_owned[$base]:-}" ]] && owned_models["$base"]=1
        ok "Verificado: $base"
        continue
    fi
    tmp="$(mktemp "$INSTALL_DIR/.download.XXXXXX")"
    CLEANUP+=("$tmp")
    echo "  Baixando $base..."
    curl -fL --progress-bar -o "$tmp" "$VOICES_BASE/$rel"
    [[ "$(sha256sum "$tmp" | awk '{print $1}')" == "$sha" ]] || die "SHA-256 inválido: $base"
    mv -fT -- "$tmp" "$dest"
    owned_models["$base"]=1
    ok "Baixado e verificado: $base"
done

log "Instalando executável em $INSTALL_DIR..."
check_regular_dest "$INSTALL_DIR/tts"
tts_tmp="$(mktemp "$INSTALL_DIR/.tts.XXXXXX")"
CLEANUP+=("$tts_tmp")
install -m 755 -- "$BUILT_BIN" "$tts_tmp"
mv -fT -- "$tts_tmp" "$INSTALL_DIR/tts"
ok "tts instalado."

shortcuts_val="$had_shortcuts"
if [[ "$SETUP_SHORTCUTS" -eq 0 ]]; then
    warn "Atalhos pulados (--no-shortcuts)."
else
    log "Configurando atalhos no GNOME..."
    if "$INSTALL_DIR/tts" setup-shortcuts --tts-bin "$INSTALL_DIR/tts" --pt-key "$PT_KEY" --en-key "$EN_KEY" --stop-key "$STOP_KEY"; then
        shortcuts_val=1
    else
        warn "GNOME indisponível. Configure manualmente: $INSTALL_DIR/tts {pt|en|stop}"
    fi
fi

state_body=$'simple-tts-install=1\nshortcuts_installed='"$shortcuts_val"
for base in "${!owned_models[@]}"; do
    state_body+=$'\nowned_file='"$base"
done
write_atomic "$state" "$state_body"

log "Validando síntese (PT-BR e EN-US) e player..."
"$INSTALL_DIR/tts" check || die "Falha na validação. Veja daemon.log."
ok "Tudo validado! Engine: simple-tts (Rust) + ONNX Runtime ${ORT_VERSION} | Dir: $INSTALL_DIR"
