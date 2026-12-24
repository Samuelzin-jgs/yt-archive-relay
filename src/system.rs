//! Integração com o sistema: agendador (systemd / launchd / Agendador de Tarefas),
//! conta do archive.org, navegadores e utilidades de processo.

use crate::config::Config;
use anyhow::{Context, Result, bail};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const NAME: &str = "yt-archive-relay";

/// `Command` que no Windows não abre janela de console.
pub fn cmd(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

/// Caminho estável do executável (dentro de um AppImage, o do próprio .AppImage).
pub fn self_exe() -> PathBuf {
    std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| PathBuf::from(NAME))
}

/// Apps abertos pelo Finder/menu recebem um PATH mínimo: inclui onde yt-dlp,
/// ffmpeg e ia costumam ser instalados.
pub fn augment_path() {
    let home = dirs::home_dir().unwrap_or_default();
    let mut extra: Vec<PathBuf> = vec![home.join(".local").join("bin")];
    if cfg!(target_os = "macos") {
        extra.push("/opt/homebrew/bin".into());
        extra.push("/usr/local/bin".into());
        extra.extend(glob_dirs(&home.join("Library/Python"), "bin"));
    }
    if cfg!(windows) {
        if let Some(d) = dirs::config_dir() {
            extra.extend(glob_dirs(&d.join("Python"), "Scripts"));
        }
        if let Some(d) = dirs::data_local_dir() {
            let py = d.join("Programs").join("Python");
            extra.extend(glob_dirs(&py, "Scripts"));
            extra.extend(glob_dirs(&py, ""));
        }
    }
    let mut paths: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    for e in extra {
        if e.is_dir() && !paths.contains(&e) {
            paths.push(e);
        }
    }
    if let Ok(joined) = std::env::join_paths(paths) {
        // SAFETY: chamado no início do main, antes de qualquer outra thread.
        unsafe { std::env::set_var("PATH", joined) };
    }
}

/// `<base>/*/<sub>` que existirem.
fn glob_dirs(base: &Path, sub: &str) -> Vec<PathBuf> {
    std::fs::read_dir(base)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path().join(sub)))
        .filter(|p| p.is_dir())
        .collect()
}

/// Procura um programa no PATH.
pub fn which(tool: &str) -> Option<PathBuf> {
    let exts: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat", ""] } else { &[""] };
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .flat_map(|d| exts.iter().map(move |e| d.join(format!("{tool}{e}"))))
        .find(|p| p.is_file())
}

fn python() -> Option<&'static str> {
    // no Windows, "python3" costuma ser só o atalho da Microsoft Store
    let order: &[&'static str] = if cfg!(windows) { &["python", "py", "python3"] } else { &["python3", "python"] };
    order.iter().copied().find(|p| which(p).is_some())
}

/// Programas necessários que não estão instalados.
pub fn missing_tools() -> Vec<&'static str> {
    let mut m: Vec<&'static str> = ["yt-dlp", "ffmpeg", "ia"].into_iter().filter(|t| which(t).is_none()).collect();
    if python().is_none() {
        m.push("python");
    }
    m
}

pub fn open_path(p: &Path) {
    let opener = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = Command::new(opener).arg(p).spawn();
}

fn run_ok(c: &mut Command) -> Result<String> {
    let out = c.output().with_context(|| format!("{:?}", c.get_program()))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let out_s = String::from_utf8_lossy(&out.stdout);
        bail!("{:?}: {}", c.get_program(), if err.trim().is_empty() { out_s.trim() } else { err.trim() });
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

// ---------- agendador ----------

#[cfg(target_os = "linux")]
mod sched {
    use super::*;

    fn unit_dir() -> PathBuf {
        dirs::config_dir().unwrap_or_default().join("systemd").join("user")
    }

    fn systemctl(args: &[&str]) -> Result<String> {
        run_ok(Command::new("systemctl").arg("--user").args(args))
    }

    pub fn install(cfg: &Config) -> Result<()> {
        let dir = unit_dir();
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join(format!("{NAME}.service")),
            format!(
                "[Unit]\nDescription=YouTube -> archive.org relay\nWants=network-online.target\nAfter=network-online.target\n\n\
                 [Service]\nType=oneshot\nEnvironment=\"PATH={path}\"\nExecStart=\"{exe}\" run\n",
                path = std::env::var("PATH").unwrap_or_default(),
                exe = self_exe().display(),
            ),
        )?;
        std::fs::write(
            dir.join(format!("{NAME}.timer")),
            format!(
                "[Unit]\nDescription=Verifica o canal a cada {m} min\n\n[Timer]\nOnBootSec=5min\nOnUnitActiveSec={m}min\nPersistent=true\n\n\
                 [Install]\nWantedBy=timers.target\n",
                m = cfg.interval_min.max(5),
            ),
        )?;
        systemctl(&["daemon-reload"])?;
        Ok(())
    }

    pub fn enable(cfg: &Config) -> Result<()> {
        install(cfg)?;
        systemctl(&["enable", "--now", &format!("{NAME}.timer")])?;
        Ok(())
    }

    pub fn disable() -> Result<()> {
        systemctl(&["disable", "--now", &format!("{NAME}.timer")])?;
        Ok(())
    }

    pub fn is_enabled() -> bool {
        systemctl(&["is-enabled", &format!("{NAME}.timer")]).is_ok_and(|s| s.trim() == "enabled")
    }
}

#[cfg(target_os = "macos")]
mod sched {
    use super::*;
    const LABEL: &str = "io.github.samuelzin-jgs.yt-archive-relay";

    fn plist() -> PathBuf {
        dirs::home_dir().unwrap_or_default().join("Library/LaunchAgents").join(format!("{LABEL}.plist"))
    }

    fn domain() -> String {
        let uid = run_ok(Command::new("id").arg("-u")).unwrap_or_default();
        format!("gui/{}", uid.trim())
    }

    fn esc(s: &str) -> String {
        s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
    }

    pub fn install(cfg: &Config) -> Result<()> {
        let p = plist();
        std::fs::create_dir_all(p.parent().unwrap())?;
        std::fs::write(
            &p,
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key><array><string>{exe}</string><string>run</string></array>
  <key>StartInterval</key><integer>{secs}</integer>
  <key>RunAtLoad</key><true/>
  <key>EnvironmentVariables</key><dict><key>PATH</key><string>{path}</string></dict>
</dict></plist>
"#,
                exe = esc(&self_exe().display().to_string()),
                secs = cfg.interval_min.max(5) * 60,
                path = esc(&std::env::var("PATH").unwrap_or_default()),
            ),
        )?;
        Ok(())
    }

    pub fn enable(cfg: &Config) -> Result<()> {
        install(cfg)?;
        let _ = Command::new("launchctl").args(["bootout", &format!("{}/{LABEL}", domain())]).output();
        run_ok(Command::new("launchctl").args(["bootstrap", &domain()]).arg(plist()))?;
        Ok(())
    }

    pub fn disable() -> Result<()> {
        let _ = Command::new("launchctl").args(["bootout", &format!("{}/{LABEL}", domain())]).output();
        let p = plist();
        if p.exists() {
            std::fs::remove_file(p)?;
        }
        Ok(())
    }

    pub fn is_enabled() -> bool {
        plist().exists()
    }
}

#[cfg(windows)]
mod sched {
    use super::*;

    pub fn install(cfg: &Config) -> Result<()> {
        run_ok(cmd("schtasks").args(["/Create", "/F", "/SC", "MINUTE", "/MO"]).arg(cfg.interval_min.max(5).to_string()).args([
            "/TN",
            NAME,
            "/TR",
            &format!("\"{}\" run", self_exe().display()),
        ]))?;
        Ok(())
    }

    pub fn enable(cfg: &Config) -> Result<()> {
        install(cfg)
    }

    pub fn disable() -> Result<()> {
        run_ok(cmd("schtasks").args(["/Delete", "/F", "/TN", NAME]))?;
        Ok(())
    }

    pub fn is_enabled() -> bool {
        run_ok(cmd("schtasks").args(["/Query", "/TN", NAME])).is_ok()
    }
}

/// Reescreve o agendamento (ex.: mudou o intervalo) se ele estiver ligado.
pub fn refresh_schedule(cfg: &Config) -> Result<()> {
    if sched::is_enabled() { sched::install(cfg) } else { Ok(()) }
}

pub fn set_enabled(cfg: &Config, on: bool) -> Result<()> {
    if on {
        sched::enable(cfg)?;
        run_now(cfg)
    } else {
        sched::disable()
    }
}

/// Põe o processo num grupo próprio, para poder parar ele junto com os filhos.
pub fn own_group(c: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000 | 0x0000_0200); // sem janela, novo grupo
    }
}

fn lock_path(cfg: &Config) -> PathBuf {
    cfg.output_dir.join(".relay.lock")
}

/// Uma rodada está em andamento? (a rodada segura a trava do arquivo)
pub fn is_running(cfg: &Config) -> bool {
    let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).open(lock_path(cfg)) else { return false };
    f.try_lock().is_err()
}

/// Dispara uma rodada agora (todos os canais), em segundo plano e independente da interface.
pub fn run_now(cfg: &Config) -> Result<()> {
    let chans = cfg.channel_cfgs();
    if chans.iter().all(is_running) {
        return Ok(());
    }
    let mut c = Command::new(self_exe());
    c.arg("run").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    own_group(&mut c);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000 | 0x0000_0200 | 0x0000_0008); // + desanexado
    }
    c.spawn().context("não consegui iniciar a rodada")?;
    Ok(())
}

/// Interrompe as rodadas em andamento de todos os canais.
pub fn stop_run(cfg: &Config) -> Result<()> {
    for ch in cfg.channel_cfgs() {
        stop_channel(&ch)?;
    }
    Ok(())
}

/// Interrompe a rodada de um canal (com o yt-dlp/ia que ela abriu).
fn stop_channel(cfg: &Config) -> Result<()> {
    let pid = std::fs::read_to_string(lock_path(cfg)).unwrap_or_default();
    let pid = pid.trim();
    if pid.is_empty() || !is_running(cfg) {
        return Ok(());
    }
    if cfg!(windows) {
        run_ok(cmd("taskkill").args(["/PID", pid, "/T", "/F"]))?;
    } else {
        // a rodada é líder do próprio grupo (systemd/launchd/run_now)
        run_ok(Command::new("kill").args(["-TERM", "--", &format!("-{pid}")]))
            .or_else(|_| run_ok(Command::new("kill").args(["-TERM", pid])))?;
    }
    Ok(())
}

#[derive(Default, Clone, Debug)]
pub struct Status {
    pub enabled: bool,
    pub running: bool,
    pub next: String,
    pub last: String,
    pub linger: Option<bool>,
}

/// Início da última rodada, lido do log.
fn last_start(cfg: &Config) -> Option<chrono::NaiveDateTime> {
    let mark = std::fs::read_to_string(cfg.output_dir.join(".ultima-rodada")).unwrap_or_default();
    if let Ok(t) = chrono::NaiveDateTime::parse_from_str(mark.trim(), "%Y-%m-%d %H:%M:%S") {
        return Some(t);
    }
    // versões antigas não gravavam .ultima-rodada: procura no fim do log
    let data = std::fs::read(cfg.log_path()).ok()?;
    let tail = &data[data.len().saturating_sub(512 * 1024)..];
    String::from_utf8_lossy(tail).lines().rev().find_map(|l| {
        let rest = l.strip_prefix("[relay ")?;
        let (ts, msg) = rest.split_once("] ")?;
        msg.starts_with("início").then(|| chrono::NaiveDateTime::parse_from_str(ts, "%Y-%m-%d %H:%M:%S").ok())?
    })
}

pub fn status(cfg: &Config) -> Status {
    let enabled = sched::is_enabled();
    let chans = cfg.channel_cfgs();
    let last = chans.iter().filter_map(last_start).max();
    let fmt = |t: chrono::NaiveDateTime| t.format("%d/%m %H:%M").to_string();
    let next = match (enabled, last) {
        (true, Some(t)) => format!("~{}", fmt(t + chrono::Duration::minutes(cfg.interval_min.max(5) as i64))),
        (true, None) => "em breve".into(),
        _ => "—".into(),
    };
    Status {
        enabled,
        running: chans.iter().any(is_running),
        next,
        last: last.map(fmt).unwrap_or_else(|| "—".into()),
        linger: linger(),
    }
}

/// Rodar sem estar logado (só Linux/systemd).
fn linger() -> Option<bool> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let user = std::env::var("USER").unwrap_or_default();
    let out = Command::new("loginctl").args(["show-user", &user, "-p", "Linger"]).output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim() == "Linger=yes")
}

pub fn set_linger(on: bool) -> Result<()> {
    let user = std::env::var("USER").unwrap_or_default();
    run_ok(Command::new("loginctl").arg(if on { "enable-linger" } else { "disable-linger" }).arg(&user))?;
    Ok(())
}

// ---------- archive.org ----------

/// Mesma ordem de busca da biblioteca `internetarchive`.
fn ia_config_files() -> Vec<PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
    let mut v: Vec<PathBuf> = std::env::var_os("IA_CONFIG_FILE").map(PathBuf::from).into_iter().collect();
    v.extend([xdg.join("internetarchive").join("ia.ini"), home.join(".config").join("ia.ini"), home.join(".ia")]);
    v
}

/// Conta logada no `ia`, se houver.
pub fn archive_account() -> Option<String> {
    for p in ia_config_files() {
        let Ok(s) = std::fs::read_to_string(&p) else { continue };
        let mut has_key = false;
        let mut user = None;
        for line in s.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            if k == "access" && !v.is_empty() {
                has_key = true;
            }
            if k == "logged-in-user" {
                user = Some(v.split(';').next().unwrap_or(v).replace("%40", "@"));
            }
        }
        if has_key {
            return Some(user.unwrap_or_else(|| "(conta configurada)".into()));
        }
    }
    None
}

/// Faz login no archive.org usando a biblioteca `internetarchive`. A senha vai
/// pelo stdin (nunca na linha de comando) e não é guardada: só as chaves S3.
pub fn archive_login(email: &str, password: &str) -> Result<String> {
    let py = python().context("Python não encontrado")?;
    let mut child = cmd(py)
        .args([
            "-I",
            "-c",
            "import sys,json,internetarchive as ia\nd=json.load(sys.stdin)\nprint(ia.configure(d['u'],d['p']))",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("não consegui rodar o Python")?;
    let payload = serde_json::json!({"u": email, "p": password}).to_string();
    child.stdin.take().unwrap().write_all(payload.as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("erro desconhecido");
        bail!("{line}");
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn archive_logout() -> Result<()> {
    for p in ia_config_files() {
        if p.exists() {
            std::fs::remove_file(&p)?;
        }
    }
    Ok(())
}

// ---------- navegadores ----------

/// Navegadores encontrados, como (nome, valor para --cookies-from-browser).
pub fn detect_browsers() -> Vec<(String, String)> {
    let home = dirs::home_dir().unwrap_or_default();
    let cfg = dirs::config_dir().unwrap_or_default();
    let local = dirs::data_local_dir().unwrap_or_default();
    // (rótulo, tipo yt-dlp, pasta, precisa de caminho explícito)
    let candidates: Vec<(&str, &str, PathBuf, bool)> = if cfg!(windows) {
        vec![
            ("Firefox", "firefox", cfg.join("Mozilla/Firefox"), false),
            ("Chrome", "chrome", local.join("Google/Chrome/User Data"), false),
            ("Edge", "edge", local.join("Microsoft/Edge/User Data"), false),
            ("Brave", "brave", local.join("BraveSoftware/Brave-Browser/User Data"), false),
            ("Chromium", "chromium", local.join("Chromium/User Data"), false),
            ("Vivaldi", "vivaldi", local.join("Vivaldi/User Data"), false),
            ("Opera", "opera", cfg.join("Opera Software/Opera Stable"), false),
            ("LibreWolf", "firefox", cfg.join("librewolf"), true),
            ("Waterfox", "firefox", cfg.join("Waterfox"), true),
        ]
    } else if cfg!(target_os = "macos") {
        // no macOS, config_dir = ~/Library/Application Support
        vec![
            ("Safari", "safari", home.join("Library/Containers/com.apple.Safari"), false),
            ("Firefox", "firefox", cfg.join("Firefox"), false),
            ("Chrome", "chrome", cfg.join("Google/Chrome"), false),
            ("Chromium", "chromium", cfg.join("Chromium"), false),
            ("Helium", "chromium", cfg.join("net.imput.helium"), true),
            ("Brave", "brave", cfg.join("BraveSoftware/Brave-Browser"), false),
            ("Edge", "edge", cfg.join("Microsoft Edge"), false),
            ("Vivaldi", "vivaldi", cfg.join("Vivaldi"), false),
            ("Opera", "opera", cfg.join("com.operasoftware.Opera"), false),
            ("LibreWolf", "firefox", cfg.join("librewolf"), true),
            ("Zen", "firefox", cfg.join("zen"), true),
        ]
    } else {
        let flat = home.join(".var").join("app");
        vec![
            ("Firefox", "firefox", home.join(".mozilla/firefox"), false),
            ("Firefox", "firefox", cfg.join("mozilla/firefox"), false),
            ("Firefox (Flatpak)", "firefox", flat.join("org.mozilla.firefox/.mozilla/firefox"), true),
            ("LibreWolf", "firefox", home.join(".librewolf"), true),
            ("LibreWolf (Flatpak)", "firefox", flat.join("io.gitlab.librewolf-community/.librewolf"), true),
            ("Waterfox (Flatpak)", "firefox", flat.join("net.waterfox.waterfox/.waterfox"), true),
            ("Zen", "firefox", home.join(".zen"), true),
            ("Chrome", "chrome", cfg.join("google-chrome"), false),
            ("Chrome (Flatpak)", "chrome", flat.join("com.google.Chrome/config/google-chrome"), true),
            ("Chromium", "chromium", cfg.join("chromium"), false),
            ("Helium", "chromium", cfg.join("net.imput.helium"), true),
            ("Chromium (Flatpak)", "chromium", flat.join("org.chromium.Chromium/config/chromium"), true),
            ("Brave", "brave", cfg.join("BraveSoftware/Brave-Browser"), false),
            ("Brave (Flatpak)", "brave", flat.join("com.brave.Browser/config/BraveSoftware/Brave-Browser"), true),
            ("Edge", "edge", cfg.join("microsoft-edge"), false),
            ("Edge (Flatpak)", "edge", flat.join("com.microsoft.Edge/config/microsoft-edge"), true),
            ("Vivaldi", "vivaldi", cfg.join("vivaldi"), false),
            ("Opera", "opera", cfg.join("opera"), false),
        ]
    };
    let mut out: Vec<(String, String)> = Vec::new();
    for (label, kind, dir, explicit) in candidates {
        if !dir.is_dir() {
            continue;
        }
        let value = if explicit { format!("{kind}:{}", dir.display()) } else { kind.to_string() };
        if !out.iter().any(|(_, v)| *v == value) {
            out.push((label.to_string(), value));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_start_reads_log() {
        let dir = std::env::temp_dir().join("yt-archive-relay-log-test");
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = Config { output_dir: dir.clone(), ..Default::default() };
        std::fs::write(
            cfg.log_path(),
            "[relay 2026-12-20 10:00:00] início — canal x\nlixo\n[relay 2026-12-21 08:30:05] início — canal x\n[relay 2026-12-21 09:00:00] fim\n",
        )
        .unwrap();
        let t = last_start(&cfg).unwrap();
        assert_eq!(t.format("%Y-%m-%d %H:%M:%S").to_string(), "2026-12-21 08:30:05");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
