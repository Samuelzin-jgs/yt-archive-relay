//! Integração com o sistema: timer do systemd, conta do archive.org e navegadores.

use crate::config::Config;
use anyhow::{Context, Result, bail};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub const UNIT: &str = "yt-archive-relay";

fn unit_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_default().join("systemd").join("user")
}

fn systemctl(args: &[&str]) -> Result<String> {
    let out = Command::new("systemctl").arg("--user").args(args).output()?;
    if !out.status.success() {
        bail!("systemctl {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Escreve (ou reescreve) o .service e o .timer do usuário.
pub fn install_units(cfg: &Config) -> Result<()> {
    let exe = std::env::current_exe()?;
    let dir = unit_dir();
    std::fs::create_dir_all(&dir)?;
    std::fs::create_dir_all(&cfg.output_dir)?;
    let log = cfg.log_path();
    std::fs::write(
        dir.join(format!("{UNIT}.service")),
        format!(
            "[Unit]\nDescription=YouTube -> archive.org relay\nWants=network-online.target\nAfter=network-online.target\n\n\
             [Service]\nType=oneshot\nEnvironment=\"PATH={path}\"\nExecStart=\"{exe}\" run\n\
             StandardOutput=append:{log}\nStandardError=append:{log}\n",
            path = std::env::var("PATH").unwrap_or_default(),
            exe = exe.display(),
            log = log.display(),
        ),
    )?;
    std::fs::write(
        dir.join(format!("{UNIT}.timer")),
        format!(
            "[Unit]\nDescription=Verifica o canal a cada {m} min\n\n[Timer]\nOnBootSec=5min\nOnUnitActiveSec={m}min\nPersistent=true\n\n\
             [Install]\nWantedBy=timers.target\n",
            m = cfg.interval_min.max(5),
        ),
    )?;
    systemctl(&["daemon-reload"])?;
    Ok(())
}

pub fn set_enabled(cfg: &Config, on: bool) -> Result<()> {
    let timer = format!("{UNIT}.timer");
    if on {
        install_units(cfg)?;
        systemctl(&["enable", "--now", &timer])?;
        systemctl(&["start", "--no-block", &format!("{UNIT}.service")])?;
    } else {
        systemctl(&["disable", "--now", &timer])?;
    }
    Ok(())
}

pub fn run_now(cfg: &Config) -> Result<()> {
    install_units(cfg)?;
    systemctl(&["start", "--no-block", &format!("{UNIT}.service")])?;
    Ok(())
}

pub fn stop_run() -> Result<()> {
    systemctl(&["stop", &format!("{UNIT}.service")])?;
    Ok(())
}

#[derive(Default, Clone, Debug)]
pub struct Status {
    pub enabled: bool,
    pub running: bool,
    pub next: String,
    pub last: String,
    pub linger: bool,
}

pub fn status() -> Status {
    let show = |unit: &str, props: &str| -> Vec<(String, String)> {
        systemctl(&["show", unit, "-p", props])
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split_once('=').map(|(a, b)| (a.to_string(), b.to_string())))
            .collect()
    };
    let get = |v: &[(String, String)], k: &str| {
        v.iter().find(|(a, _)| a == k).map(|(_, b)| b.clone()).unwrap_or_default()
    };
    let t = show(&format!("{UNIT}.timer"), "UnitFileState,ActiveState,NextElapseUSecRealtime,LastTriggerUSec");
    let s = show(&format!("{UNIT}.service"), "ActiveState");
    let user = std::env::var("USER").unwrap_or_default();
    let linger = Command::new("loginctl")
        .args(["show-user", &user, "-p", "Linger"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "Linger=yes")
        .unwrap_or(false);
    let clean = |v: String| if v.is_empty() || v == "n/a" { "—".into() } else { v };
    let sa = get(&s, "ActiveState");
    Status {
        enabled: get(&t, "UnitFileState") == "enabled" && get(&t, "ActiveState") == "active",
        running: sa == "activating" || sa == "active",
        next: clean(get(&t, "NextElapseUSecRealtime")),
        last: clean(get(&t, "LastTriggerUSec")),
        linger,
    }
}

pub fn set_linger(on: bool) -> Result<()> {
    let user = std::env::var("USER").unwrap_or_default();
    let st = Command::new("loginctl")
        .arg(if on { "enable-linger" } else { "disable-linger" })
        .arg(&user)
        .status()?;
    if !st.success() {
        bail!("loginctl falhou");
    }
    Ok(())
}

// ---------- archive.org ----------

fn ia_config_files() -> Vec<PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    let cfg = dirs::config_dir().unwrap_or_default();
    vec![cfg.join("internetarchive").join("ia.ini"), cfg.join("ia.ini"), home.join(".ia")]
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
    let mut child = Command::new("python3")
        .args([
            "-I",
            "-c",
            "import sys,json,internetarchive as ia\nd=json.load(sys.stdin)\nprint(ia.configure(d['u'],d['p']))",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("python3 não encontrado")?;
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
    let flat = home.join(".var").join("app");
    let candidates: Vec<(&str, &str, PathBuf, bool)> = vec![
        // (rótulo, tipo yt-dlp, pasta, precisa de caminho explícito)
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
    ];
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

pub fn open_path(p: &std::path::Path) {
    let _ = Command::new("xdg-open").arg(p).spawn();
}

/// Verifica se os programas necessários estão instalados.
pub fn missing_tools() -> Vec<&'static str> {
    ["yt-dlp", "ffmpeg", "ia", "python3"]
        .into_iter()
        .filter(|t| {
            Command::new("sh")
                .args(["-c", &format!("command -v {t}")])
                .stdout(Stdio::null())
                .status()
                .map(|s| !s.success())
                .unwrap_or(true)
        })
        .collect()
}
