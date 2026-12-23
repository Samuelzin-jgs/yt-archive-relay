#!/usr/bin/env bash
# Compila e instala em ~/.local (sem precisar de root).
set -euo pipefail
cd "$(dirname "$0")"
cargo build --release
install -Dm755 target/release/yt-archive-relay "$HOME/.local/bin/yt-archive-relay"
install -Dm644 packaging/yt-archive-relay.desktop "$HOME/.local/share/applications/yt-archive-relay.desktop"
install -Dm644 assets/icon.png "$HOME/.local/share/icons/hicolor/512x512/apps/yt-archive-relay.png"
# se o relay já estiver instalado, reescreve as units para apontar pro binário novo
if systemctl --user cat yt-archive-relay.service >/dev/null 2>&1; then
  sed -i "s|^ExecStart=.*|ExecStart=\"$HOME/.local/bin/yt-archive-relay\" run|" "$HOME/.config/systemd/user/yt-archive-relay.service"
  sed -i "/^Standard/d" "$HOME/.config/systemd/user/yt-archive-relay.service"
  systemctl --user daemon-reload
fi
echo "Instalado: $HOME/.local/bin/yt-archive-relay"
