//! Atualização automática pelas releases do GitHub.
//!
//! Sem API/JSON: https://github.com/REPO/releases/latest redireciona para
//! .../releases/tag/vX.Y.Z, e os arquivos ficam em .../releases/download/vX.Y.Z/NOME.
use crate::system::{cmd, self_exe};
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

const REPO: &str = "https://github.com/Samuelzin-jgs/yt-archive-relay";
const CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(6 * 3600);

/// Nome do arquivo da release para esta plataforma (os mesmos nomes do release.yml).
fn asset() -> Option<String> {
    let arch = match std::env::consts::ARCH {
        "aarch64" if !cfg!(target_os = "linux") => "arm64",
        a => a,
    };
    Some(match std::env::consts::OS {
        "linux" => format!("yt-archive-relay-linux-{arch}.AppImage"),
        "windows" => format!("yt-archive-relay-windows-{arch}.exe"),
        "macos" => format!("yt-archive-relay-macos-{arch}.zip"),
        _ => return None,
    })
}

fn parse(v: &str) -> Option<(u32, u32, u32)> {
    let mut it = v.trim().trim_start_matches('v').split('.').map(|x| x.parse().ok());
    Some((it.next()??, it.next()??, it.next()??))
}

/// Tag da release mais nova, se for mais nova que este executável.
pub fn newer() -> Result<Option<String>> {
    let out = cmd("curl")
        .args(["-sSI", "--max-time", "30", "-w", "\n%{redirect_url}", &format!("{REPO}/releases/latest")])
        .output()
        .context("curl não encontrado")?;
    let text = String::from_utf8_lossy(&out.stdout);
    let tag = text.trim_end().rsplit('/').next().unwrap_or("").to_string();
    let (Some(new), Some(cur)) = (parse(&tag), parse(env!("CARGO_PKG_VERSION"))) else {
        bail!("não consegui ler a versão mais nova no GitHub");
    };
    Ok((new > cur).then_some(tag))
}

/// Baixa e instala `tag` no lugar deste executável. O processo atual continua
/// rodando a versão velha; a próxima execução já usa a nova.
pub fn install(tag: &str) -> Result<()> {
    let name = asset().context("plataforma sem release")?;
    let exe = self_exe();
    if exe.components().any(|c| c.as_os_str() == "target") {
        bail!("executável de desenvolvimento (cargo), não atualizo");
    }
    // .app inteiro no macOS; senão o próprio executável (ou o .AppImage)
    let target = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).map(Path::to_path_buf).unwrap_or(exe.clone());
    let dir = target.parent().context("pasta do executável")?;
    let tmp = dir.join(format!(".{name}.novo"));
    let _ = std::fs::remove_file(&tmp);
    let st = cmd("curl")
        .args(["-fsSL", "--max-time", "900", "-o"])
        .arg(&tmp)
        .arg(format!("{REPO}/releases/download/{tag}/{name}"))
        .status()?;
    if !st.success() {
        let _ = std::fs::remove_file(&tmp);
        bail!("download de {name} falhou");
    }
    let r = put_in_place(&tmp, &target, tag);
    let _ = std::fs::remove_file(&tmp);
    r
}

fn put_in_place(tmp: &Path, target: &Path, tag: &str) -> Result<()> {
    if target.extension().is_some_and(|e| e == "app") {
        let unz = tmp.with_extension("dir");
        let _ = std::fs::remove_dir_all(&unz);
        let ok = cmd("ditto").args(["-x", "-k"]).arg(tmp).arg(&unz).status()?.success();
        let new_app = std::fs::read_dir(&unz)?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "app"));
        let r = (|| {
            let new_app = new_app.filter(|_| ok).context("zip da release sem .app")?;
            verify(&new_app.join("Contents/MacOS/yt-archive-relay"), tag)?;
            let old = target.with_extension("app.old");
            let _ = std::fs::remove_dir_all(&old);
            std::fs::rename(target, &old)?;
            if let Err(e) = std::fs::rename(&new_app, target) {
                std::fs::rename(&old, target)?;
                return Err(e.into());
            }
            let _ = std::fs::remove_dir_all(&old);
            Ok(())
        })();
        let _ = std::fs::remove_dir_all(&unz);
        return r;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(tmp, std::fs::Permissions::from_mode(0o755))?;
    }
    verify(tmp, tag)?;
    // no Windows não dá para sobrescrever o .exe em uso, mas dá para renomear
    if cfg!(windows) {
        let old = old_exe(target);
        let _ = std::fs::remove_file(&old);
        std::fs::rename(target, &old)?;
        if let Err(e) = std::fs::rename(tmp, target) {
            std::fs::rename(&old, target)?;
            return Err(e.into());
        }
    } else {
        std::fs::rename(tmp, target)?;
    }
    Ok(())
}

fn old_exe(exe: &Path) -> PathBuf {
    exe.with_extension("old.exe")
}

/// O arquivo baixado tem que rodar e dizer a versão esperada antes de trocar.
fn verify(bin: &Path, tag: &str) -> Result<()> {
    let out = cmd(&bin.to_string_lossy()).arg("--version").output().context("versão nova não executa")?;
    let v = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() || !v.contains(tag.trim_start_matches('v')) {
        bail!("versão baixada não confere ({})", v.trim());
    }
    Ok(())
}

/// Checa e instala se houver versão nova, no máximo a cada 6 h (usado pela rodada).
/// Devolve a tag instalada.
pub fn auto() -> Result<Option<String>> {
    let _ = std::fs::remove_file(old_exe(&self_exe()));
    let mark = crate::config::config_path().with_file_name(".ultima-checagem-update");
    if let Ok(t) = std::fs::metadata(&mark).and_then(|m| m.modified()) {
        if t.elapsed().unwrap_or_default() < CHECK_EVERY {
            return Ok(None);
        }
    }
    let _ = std::fs::write(&mark, "");
    match newer()? {
        Some(tag) => install(&tag).map(|_| Some(tag)),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compares_versions() {
        assert!(parse("v0.10.0") > parse("0.9.9"));
        assert_eq!(parse("v1.2"), None);
        assert!(asset().is_some());
    }
}
