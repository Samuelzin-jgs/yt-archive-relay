# yt-archive-relay

Espelha automaticamente um canal do YouTube no [archive.org](https://archive.org):
cada vídeo novo é baixado **na melhor qualidade disponível**, com o **áudio original**
(nunca a dublagem automática do YouTube), e enviado como um item próprio no archive.org.

Interface gráfica em Rust ([egui](https://github.com/emilk/egui)) para ligar/desligar o relay,
escolher o navegador dos cookies e configurar a conta do archive.org.

## Recursos

- **Liga/desliga** com um clique (usa um timer do systemd do usuário, roda em segundo plano).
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

## Requisitos

Linux com systemd, e no `PATH`:

- [`yt-dlp`](https://github.com/yt-dlp/yt-dlp) e `ffmpeg`
- [`internetarchive`](https://github.com/jjjake/internetarchive) (comando `ia` + módulo Python)
- Rust (para compilar)

No Arch: `sudo pacman -S yt-dlp ffmpeg python-internetarchive rust`

## Instalação

```bash
git clone https://github.com/Samuelzin-jgs/yt-archive-relay
cd yt-archive-relay
./install.sh
```

Instala em `~/.local/bin/yt-archive-relay` e cria o atalho no menu de aplicativos.

## Uso

Abra **YT → archive.org relay** no menu (ou rode `yt-archive-relay`), preencha a URL do canal,
escolha o navegador, faça login no archive.org e clique em **Ligar relay**.

Pelo terminal:

```text
yt-archive-relay          abre a interface
yt-archive-relay on       liga o relay
yt-archive-relay off      desliga o relay
yt-archive-relay run      faz uma rodada agora (download + envio) e sai
yt-archive-relay check    testa cookies, conta e programas
```

Configuração em `~/.config/yt-archive-relay/config.toml`; log em `<pasta dos vídeos>/relay.log`.

Cada vídeo vira `https://archive.org/details/<prefixo>-<id do vídeo>`.

> Use apenas com conteúdo que você tem direito de redistribuir.

## Licença

MIT
