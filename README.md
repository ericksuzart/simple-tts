# simple-tts

Leitor TTS offline para Linux escrito em **Rust** usando modelos **Piper VITS**
via **ONNX Runtime 1.32.0** em memória, com atalhos automáticos no **GNOME**.

## Requisitos

- Linux (`x86_64` ou `aarch64`), toolchain **Rust / Cargo** (para compilar)
- `libespeak-ng1` (fonemização IPA via FFI dinâmico)
- Wayland (`wl-clipboard`) ou X11 (`xsel` / `xclip`)
- Áudio PipeWire (`pw-cat`) ou ALSA (`aplay`)
- GNOME (`gsettings`) para atalhos automáticos (opcional)

## Instalação

```bash
git clone https://github.com/ericksuzart/simple-tts.git
cd simple-tts
./install.sh
```

Todos os artefatos possuem versão fixa e verificação **SHA-256** (no download e na revalidação dos arquivos instalados; dependências de sistema usam o gerenciador da distribuição):
- Crates Rust travadas em [`Cargo.lock`](Cargo.lock) (`cargo build --release --locked`), gerando um único binário nativo (~1 MB).
- `libonnxruntime.so` **1.32.0** oficial (`microsoft/onnxruntime`) verificada por SHA-256.
- Dados fonéticos `espeak-ng-data` da release oficial `OHF-Voice/piper1-gpl v1.9.1` verificados por SHA-256.
- Modelos `pt_BR-cadu-medium` e `en_US-ryan-medium` fixados no commit `58a8b9408e89ae616f72cdef2df05ebce43aa58d` de `rhasspy/piper-voices`.

## Atalhos padrão

| Ação                     | Teclas            | Comando            |
| :----------------------- | :---------------- | :----------------- |
| Ler seleção em **PT-BR** | `Ctrl + Alt + R`  | `~/piper/tts pt`   |
| Ler seleção em **EN-US** | `Shift + Alt + R` | `~/piper/tts en`   |
| Parar leitura            | `Ctrl + Alt + S`  | `~/piper/tts stop` |

## Uso e opções

```bash
~/piper/tts pt "Olá, teste."
~/piper/tts en "Hello, test."
~/piper/tts stop
~/piper/tts check
```

- `./install.sh [--dir DIR] [--force] [--no-shortcuts] [--pt-key K] [--en-key K] [--stop-key K]`
- `./uninstall.sh [--dir DIR] [--purge]` (`--purge` remove apenas o runtime dedicado e os modelos instalados pelo `simple-tts`)

### Variáveis de ambiente

- `SIMPLE_TTS_DIR`: diretório padrão de instalação usado por `install.sh` / `uninstall.sh` (padrão: `~/piper`).
- `SIMPLE_TTS_THREADS`: inteiro positivo para `intra_op_num_threads` do ONNX Runtime, limitado às CPUs disponíveis (padrão: núcleos físicos detectados, entre 1 e 8).
- `SIMPLE_TTS_IDLE_TIMEOUT`: tempo de inatividade em segundos (inteiro positivo) antes de descarregar as vozes da RAM (padrão: `600`).
- `ESPEAK_DATA_PATH`: diretório alternativo opcional de `espeak-ng-data`.
- `ORT_DYLIB_PATH`: caminho alternativo opcional para `libonnxruntime.so`.

## Arquitetura

- Um único binário Rust [`src/main.rs`](src/main.rs) atua como cliente CLI nativo, daemon persistente (`--daemon`) e configurador de atalhos GNOME (`setup-shortcuts` / `remove-shortcuts`).
- O cliente CLI não carrega ONNX Runtime nem `libespeak-ng`; apenas o daemon carrega `.libonnxruntime-simple-tts.so` dinamicamente (`ort` `load-dynamic`) e mantém as sessões em memória.
- Comunicação via socket Unix (`0600`) com `poll()`, prazo absoluto por requisição, lock exclusivo (`flock`) em diretório privado (`0700`) isolado por diretório de instalação.
- Textos longos são divididos em trechos (primeiro trecho de até 60 caracteres) com streaming imediato por frase para `pw-cat` (fallback para `aplay`) e cancelamento não-bloqueante.
