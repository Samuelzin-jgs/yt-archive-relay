# yt-archive-relay

Espelha automaticamente um canal do YouTube no [archive.org](https://archive.org):
cada vídeo novo é baixado **na melhor qualidade disponível**, com o **áudio original**
(nunca a dublagem automática do YouTube), e enviado como um item próprio no archive.org.

Interface gráfica em Rust ([egui](https://github.com/emilk/egui)) para ligar/desligar o relay,
escolher o navegador dos cookies e configurar a conta do archive.org.

## Recursos

- **Liga/desliga** com um clique: roda em segundo plano pelo agendador do sistema
  (systemd no Linux, launchd no macOS, Agendador de Tarefas no Windows).
- **Vários canais** ao mesmo tempo: cada canal roda em paralelo, com pasta própria
  (padrão `~/Videos/yt-archive-relay/yt/<canal>`), log, barra de
  sincronização e itens próprios no archive.org (`<prefixo>-<id do vídeo>`).
- **Resincronização**: o que já está no archive.org (com vídeo) não é baixado nem enviado de novo.
- **Envios simultâneos** ao archive.org (padrão 3): ele limita a velocidade por conexão,
  então enviar vários vídeos ao mesmo tempo aproveita muito melhor a sua internet.
- **Melhor qualidade sempre**: maior resolução, fps e HDR; só formatos DASH, então o
  360p de reserva que o YouTube entrega quando limita a conexão é recusado e o vídeo
  é tentado de novo na próxima rodada. Sem recodificar (só junta vídeo + áudio em `.mkv`).
- **Áudio original** em vez das faixas dubladas automaticamente.
- **Cookies do navegador** (Firefox, Chrome, Chromium, Helium, Brave, Edge, LibreWolf, Waterfox,
  versões Flatpak…) lidos a cada rodada, para passar pela verificação anti-robô.
- **Conta do archive.org** configurada pela interface (a senha não é salva — só as chaves S3 do `ia`).
- Metadados completos: título, descrição, data original, tags, link do vídeo, thumbnail,
  legendas e o `.info.json` do yt-dlp.
- **Barra de sincronização**: quantos vídeos do canal já estão no archive.org (atualiza a cada rodada e a cada 15 min).
- **Anti-bloqueio**: limite de vídeos por rodada (padrão 10), pausas longas entre downloads, e a rodada para sozinha se o YouTube pedir verificação anti-robô 3x seguidas.
- **Libera espaço** (opcional): apaga o vídeo local depois que o MD5 do arquivo no archive.org confere com o local.
- Retoma de onde parou (`baixados.txt` / `enviados.txt`) e nunca envia duas vezes.
- Opção de continuar rodando mesmo sem estar logado no PC (`loginctl enable-linger`).
- **Atualização automática** (a partir da 0.3.0): baixa a release nova do GitHub, confere se ela roda e
  troca o executável sozinha (checa ao abrir o app e, nas rodadas, no máximo a cada 6 h). Pode desligar nas configurações
  ou atualizar na mão com `yt-archive-relay update`.

> **Dica (Linux): upload bem mais rápido com BBR.** O archive.org fica longe (~180 ms) e o controle de
> congestionamento padrão (cubic) derruba a velocidade a cada pacote perdido. Ligando o BBR, cada envio
> passou de ~200 KB/s para ~9 MB/s nos nossos testes:
>
> ```
> printf 'tcp_bbr\n' | sudo tee /etc/modules-load.d/bbr.conf
> printf 'net.core.default_qdisc = fq\nnet.ipv4.tcp_congestion_control = bbr\n' | sudo tee /etc/sysctl.d/99-bbr.conf
> sudo modprobe tcp_bbr && sudo sysctl --system
> ```

## Download

Baixe na [página de releases](https://github.com/Samuelzin-jgs/yt-archive-relay/releases/latest):

| Sistema | x86_64 (Intel/AMD) | ARM64 |
|---|---|---|
| **Linux** (AppImage) | `yt-archive-relay-linux-x86_64.AppImage` | `yt-archive-relay-linux-aarch64.AppImage` |
| **Windows** (.exe portátil) | `yt-archive-relay-windows-x86_64.exe` | `yt-archive-relay-windows-arm64.exe` |
| **macOS** (.app) | `yt-archive-relay-macos-x86_64.zip` | `yt-archive-relay-macos-arm64.zip` (Apple Silicon) |

- **Linux:** `chmod +x yt-archive-relay-*.AppImage` e abra. O agendamento usa o systemd do usuário.
- **Windows:** é um `.exe` único, sem instalação. O agendamento usa o Agendador de Tarefas
  (roda enquanto você estiver logado).
- **macOS:** descompacte e arraste para Aplicativos. O app não é assinado pela Apple: na primeira vez,
  clique com o botão direito → **Abrir**, ou rode `xattr -dr com.apple.quarantine "/Applications/YT Archive Relay.app"`.
  O agendamento usa o launchd.

## Requisitos

O app usa estes programas, que precisam estar instalados:

- [`yt-dlp`](https://github.com/yt-dlp/yt-dlp) e [`ffmpeg`](https://ffmpeg.org)
- Python 3 com a biblioteca [`internetarchive`](https://github.com/jjjake/internetarchive) (comando `ia`)

| Sistema | Como instalar |
|---|---|
| Arch Linux | `sudo pacman -S yt-dlp ffmpeg python-internetarchive` |
| Debian/Ubuntu | `sudo apt install ffmpeg pipx && pipx install yt-dlp && pipx install internetarchive` |
| macOS ([Homebrew](https://brew.sh)) | `brew install yt-dlp ffmpeg internetarchive` |
| Windows | `winget install yt-dlp.yt-dlp Gyan.FFmpeg Python.Python.3.13` e depois `pip install internetarchive` |

A interface avisa se faltar algum deles.

## Compilar do código

Requer Rust.

```bash
git clone https://github.com/Samuelzin-jgs/yt-archive-relay
cd yt-archive-relay
./install.sh   # Linux: compila e instala em ~/.local
```

## Uso

Abra **YT → archive.org relay** no menu (ou rode `yt-archive-relay`), preencha a URL do canal,
escolha o navegador, faça login no archive.org e clique em **Ligar relay**.

Pelo terminal:

```text
yt-archive-relay          abre a interface
yt-archive-relay on       liga o relay
yt-archive-relay off      desliga o relay
yt-archive-relay run      faz uma rodada agora (download + envio) e sai
yt-archive-relay now      dispara uma rodada em segundo plano
yt-archive-relay stop     interrompe a rodada em andamento
yt-archive-relay check    testa cookies, conta e programas
yt-archive-relay update   instala a versão mais nova do GitHub
```

Configuração em `config.toml` na pasta de configuração do sistema
(`~/.config/yt-archive-relay/` no Linux, `~/Library/Application Support/yt-archive-relay/` no macOS,
`%APPDATA%\yt-archive-relay\` no Windows); log em `<pasta dos vídeos>/relay.log`.
No Windows os comandos de terminal não mostram saída (o .exe é um app gráfico); veja o log.

Cada vídeo vira `https://archive.org/details/<prefixo>-<id do vídeo>`.

> Use apenas com conteúdo que você tem direito de redistribuir.

## Licença

MIT
