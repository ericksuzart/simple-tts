# simple-tts

Leitor TTS offline para Linux com **Piper (`piper-tts` 1.9.1)** em memória e atalhos automáticos no **GNOME**.

## Requisitos

- Linux (`x86_64` ou `aarch64`), Python 3.12+ com `venv`/`ensurepip`
- Wayland (`wl-clipboard`) ou X11 (`xsel` / `xclip`)
- Áudio PipeWire (`pw-cat`) ou ALSA (`aplay`)
- GNOME (`gsettings`) para atalhos automáticos (opcional)

## Instalação

```bash
git clone https://github.com/ericksuzart/simple-tts.git
cd simple-tts
./install.sh
```

Os pacotes Python e modelos baixados possuem versão fixa e verificação **SHA-256** (dependências de sistema usam o gerenciador da distribuição):
- Pacotes Python em [`requirements.lock`](requirements.lock) (`piper-tts==1.9.1`, `onnxruntime==1.32.0`, `numpy==2.5.5`, `flatbuffers==26.12.11`, `packaging==26.4`, `pathvalidate==3.3.1`, `protobuf==7.37.0`), instalados em `~/piper/.venv-simple-tts` com `--require-hashes --no-deps --only-binary=:all:`.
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
- `./uninstall.sh [--dir DIR] [--purge]` (`--purge` remove apenas `.venv-simple-tts` e os modelos gerenciados)

## Arquitetura

- Um único executável [`src/tts`](src/tts) atua como cliente e daemon (`--daemon`), mantendo `PiperVoice` em memória (sem arquivos `.wav` temporários) com threads do ONNX Runtime ajustadas aos núcleos físicos (`SIMPLE_TTS_THREADS`) e descarregamento automático após 10 min sem uso (`SIMPLE_TTS_IDLE_TIMEOUT`).
- Comunicação via socket Unix (`0600`) com lock exclusivo (`flock`) em diretório privado (`0700`) isolado por diretório de instalação.
- Textos longos são divididos em trechos (primeiro trecho curto de até 60 caracteres) com streaming imediato por sub-frase para `pw-cat` (fallback para `aplay`), reduzindo a latência até o primeiro áudio.
