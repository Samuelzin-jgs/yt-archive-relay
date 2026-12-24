//! Uma passada do relay: baixa vídeos novos com o yt-dlp e envia ao archive.org com o `ia`.

use crate::config::Config;
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;

use crate::system::cmd;

/// Sempre a melhor qualidade: só formatos DASH (nunca o progressivo de 360p
/// que o YouTube entrega quando limita a conexão) e o áudio original em vez
/// das dublagens automáticas.
pub const FORMAT: &str = "bv*[acodec=none]+ba[format_note*=original]/bv*[acodec=none]+ba";
pub const SORT: &str = "lang,res,fps,hdr:12,vcodec:av01,acodec,size";
pub const OUTPUT_TEMPLATE: &str = "%(upload_date)s - %(title).150B [%(id)s]/%(id)s.%(ext)s";

const VIDEO_EXT: &[&str] = &["mkv", "mp4", "webm"];

pub fn now() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Log da rodada: o relay escreve direto no relay.log (funciona igual com
/// systemd, launchd e o Agendador de Tarefas, que não redirecionam a saída).
static LOG: OnceLock<fs::File> = OnceLock::new();

fn log_line(msg: &str) {
    println!("{msg}");
    if let Some(mut f) = LOG.get() {
        let _ = writeln!(f, "{msg}");
    }
}

/// Saída para os programas filhos (yt-dlp, ia): o log, ou o terminal.
fn child_out() -> Stdio {
    LOG.get().and_then(|f| f.try_clone().ok()).map(Stdio::from).unwrap_or_else(Stdio::inherit)
}

macro_rules! log {
    ($($t:tt)*) => { log_line(&format!("[relay {}] {}", now(), format!($($t)*))) };
}

pub fn run_once(cfg: &Config) -> Result<()> {
    if cfg.channel_url.trim().is_empty() {
        bail!("nenhum canal configurado");
    }
    fs::create_dir_all(&cfg.output_dir)
        .with_context(|| format!("criando {}", cfg.output_dir.display()))?;

    let lock = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(cfg.output_dir.join(".relay.lock"))?;
    if let Ok(f) = OpenOptions::new().create(true).append(true).open(cfg.log_path()) {
        let _ = LOG.set(f);
    }
    if lock.try_lock().is_err() {
        log!("outra execução já está rodando; saindo");
        return Ok(());
    }
    // o PID na trava permite à interface interromper a rodada
    let _ = (&lock).set_len(0);
    let _ = writeln!(&lock, "{}", std::process::id());

    log!("início — canal {}", cfg.channel_base());
    let _ = fs::write(cfg.output_dir.join(".ultima-rodada"), now());
    // o que já está no archive.org não é baixado nem enviado de novo
    let archived = archive_ids(cfg).unwrap_or_else(|e| {
        log!("não consegui consultar o archive.org ({e:#}); uso só baixados.txt e enviados.txt");
        HashSet::new()
    });
    match download(cfg, &archived) {
        Ok(Outcome::Done) => log!("download concluído"),
        Ok(Outcome::Limit) => log!("limite de {} vídeos por rodada atingido; o resto vai na próxima", cfg.max_per_run),
        Ok(Outcome::Blocked) => log!("YouTube pediu verificação anti-robô {BOT_ERRORS_TO_STOP}x seguidas; rodada interrompida, tento de novo na próxima"),
        Ok(Outcome::Errors) => log!("yt-dlp terminou com erros (vídeos com falha serão tentados de novo)"),
        Err(e) => log!("falha ao rodar o yt-dlp: {e:#}"),
    }
    if cfg.upload {
        upload_all(cfg, &archived)?;
        if cfg.delete_after_upload {
            cleanup(cfg, &archived);
        }
    }
    match compute_sync(cfg) {
        Ok(s) => log!("sincronização: {} de {} vídeos no archive.org", s.archived, s.channel),
        Err(e) => log!("não consegui calcular a sincronização: {e:#}"),
    }
    log!("fim");
    drop(lock);
    Ok(())
}

/// Uma rodada de todos os canais: cada canal num processo próprio, em
/// paralelo (cada um com sua trava, seu log e seu grupo de processos).
pub fn run_all(cfg: &Config, only: Option<usize>) -> Result<()> {
    let chans = cfg.channel_cfgs();
    if chans.is_empty() {
        bail!("nenhum canal configurado");
    }
    if let Some(i) = only {
        return run_once(chans.get(i).context("canal inexistente")?);
    }
    if chans.len() == 1 {
        return run_once(&chans[0]);
    }
    let mut children = Vec::new();
    for i in 0..chans.len() {
        let mut c = std::process::Command::new(crate::system::self_exe());
        c.args(["run", "--channel", &i.to_string()]).stdin(Stdio::null());
        crate::system::own_group(&mut c);
        match c.spawn() {
            Ok(ch) => children.push(ch),
            Err(e) => eprintln!("não consegui iniciar o canal {}: {e}", chans[i].channel_base()),
        }
    }
    for mut ch in children {
        let _ = ch.wait();
    }
    Ok(())
}

pub fn ytdlp_cookie_args(cfg: &Config) -> Vec<String> {
    let b = cfg.cookies_browser.trim();
    if b.is_empty() { vec![] } else { vec!["--cookies-from-browser".into(), b.into()] }
}

#[derive(Debug, PartialEq)]
enum Outcome {
    /// Nada mais para baixar.
    Done,
    /// Atingiu o limite de vídeos por rodada; o resto fica para a próxima.
    Limit,
    /// O YouTube começou a pedir verificação anti-robô; rodada interrompida.
    Blocked,
    /// Terminou, mas algum vídeo falhou.
    Errors,
}

/// Erros seguidos de verificação anti-robô antes de interromper a rodada.
const BOT_ERRORS_TO_STOP: usize = 3;

/// Arquivo de controle do yt-dlp: baixados.txt mais os vídeos já no archive.org.
/// Os baixados de verdade voltam para baixados.txt no fim.
const SKIP_FILE: &str = ".pular.txt";

fn skip_list(baixados: &str, archived: &HashSet<String>) -> String {
    let mut out = baixados.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    let known: HashSet<&str> = baixados.lines().filter_map(|l| l.split_whitespace().last()).collect();
    let mut extra: Vec<&String> = archived.iter().filter(|id| !known.contains(id.as_str())).collect();
    extra.sort();
    for id in extra {
        out.push_str(&format!("youtube {id}\n"));
    }
    out
}

fn download(cfg: &Config, archived: &HashSet<String>) -> Result<Outcome> {
    let baixados_path = cfg.output_dir.join("baixados.txt");
    let skip_path = cfg.output_dir.join(SKIP_FILE);
    let before = skip_list(&fs::read_to_string(&baixados_path).unwrap_or_default(), archived);
    fs::write(&skip_path, &before)?;
    let res = run_ytdlp(cfg);
    // o yt-dlp só acrescenta linhas: o que passou de `before` foi baixado agora
    let after = fs::read_to_string(&skip_path).unwrap_or_default();
    let new = after.get(before.len()..).unwrap_or("");
    if !new.trim().is_empty() {
        let mut f = OpenOptions::new().create(true).append(true).open(&baixados_path)?;
        f.write_all(new.as_bytes())?;
    }
    let _ = fs::remove_file(&skip_path);
    res
}

fn run_ytdlp(cfg: &Config) -> Result<Outcome> {
    use std::io::{BufRead, BufReader};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let _ = cmd("yt-dlp").arg("-U").output();
    let base = cfg.channel_base();
    let mut c = cmd("yt-dlp");
    c.current_dir(&cfg.output_dir)
        .args(ytdlp_cookie_args(cfg))
        .args(["-f", FORMAT, "-S", SORT, "--merge-output-format", "mkv"])
        .args(["--write-info-json", "--write-description", "--write-thumbnail"])
        .args(["--convert-thumbnails", "jpg", "--write-subs", "--write-auto-subs"])
        .args(["--sub-langs", &cfg.sub_langs, "--embed-metadata"])
        .args(["--download-archive", SKIP_FILE, "--no-overwrites", "--ignore-errors"])
        // pausas generosas: muitos pedidos seguidos fazem o YouTube bloquear a sessão
        .args(["--sleep-requests", "2", "--sleep-subtitles", "5"])
        .args(["--sleep-interval", "15", "--max-sleep-interval", "45"])
        .args(["--newline", "-o", OUTPUT_TEMPLATE]);
    if cfg.max_per_run > 0 {
        c.args(["--max-downloads", &cfg.max_per_run.to_string()]);
    }
    c.arg(format!("{base}/videos"));
    if cfg.include_shorts {
        c.arg(format!("{base}/shorts"));
    }
    let mut child = c.stdout(child_out()).stderr(Stdio::piped()).spawn().context("yt-dlp não encontrado")?;

    // repassa o stderr para o log e conta bloqueios seguidos
    let blocked = Arc::new(AtomicBool::new(false));
    let stderr = child.stderr.take().unwrap();
    let flag = blocked.clone();
    let reader = std::thread::spawn(move || {
        let mut streak = 0;
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            log_line(&line);
            if line.contains("confirm you") && line.contains("not a bot") {
                streak += 1;
                if streak >= BOT_ERRORS_TO_STOP {
                    flag.store(true, Ordering::SeqCst);
                }
            } else if line.starts_with("ERROR:") {
                // outro erro não zera nem soma
            } else if !line.starts_with("WARNING:") {
                streak = 0;
            }
        }
    });
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if blocked.load(Ordering::SeqCst) {
            let _ = child.kill();
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    };
    let _ = reader.join();
    Ok(if blocked.load(Ordering::SeqCst) {
        Outcome::Blocked
    } else {
        match status.code() {
            Some(0) => Outcome::Done,
            Some(101) => Outcome::Limit, // --max-downloads atingido
            _ => Outcome::Errors,
        }
    })
}

fn read_set(p: &Path, last_word: bool) -> HashSet<String> {
    fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let w = if last_word { l.split_whitespace().last() } else { Some(l.trim()) };
            w.filter(|w| !w.is_empty()).map(str::to_string)
        })
        .collect()
}

#[derive(Default, Debug, Clone)]
pub struct Stats {
    pub downloaded: usize,
    pub uploaded: usize,
}

pub fn stats(cfg: &Config) -> Stats {
    Stats {
        downloaded: read_set(&cfg.output_dir.join("baixados.txt"), true).len(),
        uploaded: read_set(&cfg.output_dir.join("enviados.txt"), false).len(),
    }
}

fn upload_all(cfg: &Config, archived: &HashSet<String>) -> Result<()> {
    let root = &cfg.output_dir;
    let finished = read_set(&root.join("baixados.txt"), true);
    let done_path = root.join("enviados.txt");
    let done = read_set(&done_path, false);
    let prefix = cfg.prefix();
    let mut jobs: Vec<(String, String, std::process::Command)> = Vec::new();

    let mut dirs: Vec<PathBuf> = fs::read_dir(root)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();

    for dir in dirs {
        let Some(info_path) = fs::read_dir(&dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .find(|p| p.to_string_lossy().ends_with(".info.json"))
        else {
            continue;
        };
        let info: Value = match fs::read_to_string(&info_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
        {
            Some(v) => v,
            None => continue,
        };
        let Some(vid) = info["id"].as_str() else { continue };
        let ident = format!("{prefix}-{vid}");
        if done.contains(&ident) || !finished.contains(vid) {
            continue;
        }
        if archived.contains(vid) {
            log!("pulando {ident}: já existe no archive.org");
            continue;
        }
        let mut files: Vec<PathBuf> = fs::read_dir(&dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file())
            .filter(|p| {
                let n = p.to_string_lossy();
                !n.ends_with(".part") && !n.ends_with(".ytdl") && !n.contains(".temp.")
            })
            .collect();
        files.sort();
        let has_video = files.iter().any(|f| {
            f.extension().and_then(|e| e.to_str()).is_some_and(|e| VIDEO_EXT.contains(&e))
        });
        if !has_video {
            log!("pulando {vid}: sem arquivo de vídeo");
            continue;
        }

        let mut up = cmd("ia");
        up.arg("upload").arg(&ident).args(&files);
        for (k, v) in metadata(cfg, &info) {
            up.arg("-m").arg(format!("{k}:{v}"));
        }
        up.args(["--retries", "10", "--sleep", "30", "--checksum"]);
        let parallel = cfg.upload_parallel.max(1);
        if parallel > 1 {
            up.arg("-q"); // barras de progresso de envios simultâneos embaralham o log
        }
        jobs.push((ident, info["title"].as_str().unwrap_or("").to_string(), up));
    }

    // O archive.org limita a velocidade por conexão: vários itens ao mesmo
    // tempo aproveitam melhor a banda.
    jobs.reverse();
    let queue = std::sync::Mutex::new(jobs);
    let done_file = std::sync::Mutex::new(done_path);
    std::thread::scope(|sc| {
        for _ in 0..cfg.upload_parallel.max(1) {
            sc.spawn(|| {
                loop {
                    let Some((ident, title, mut up)) = queue.lock().unwrap().pop() else { break };
                    log!("enviando {ident}: {title}");
                    let ok = (0..3).any(|attempt| {
                        if attempt > 0 {
                            log!("tentando de novo {ident} (tentativa {})", attempt + 1);
                            std::thread::sleep(std::time::Duration::from_secs(60));
                        }
                        up.stdout(child_out()).stderr(child_out()).status().map(|s| s.success()).unwrap_or(false)
                    });
                    if ok {
                        let path = done_file.lock().unwrap();
                        let res = OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(&*path)
                            .and_then(|mut f| writeln!(f, "{ident}"));
                        match res {
                            Ok(()) => log!("enviado {ident}"),
                            Err(e) => log!("ERRO ao registrar {ident} em enviados.txt: {e}"),
                        }
                    } else {
                        log!("FALHOU o envio de {ident}; tento na próxima rodada");
                    }
                }
            });
        }
    });
    Ok(())
}

fn metadata(cfg: &Config, info: &Value) -> Vec<(String, String)> {
    let s = |k: &str| info[k].as_str().unwrap_or("").to_string();
    let url = s("webpage_url");
    let mut md = vec![
        ("mediatype".into(), "movies".into()),
        ("collection".into(), cfg.collection.clone()),
        ("title".into(), s("title")),
        ("creator".into(), {
            let c = s("channel");
            if c.is_empty() { s("uploader") } else { c }
        }),
        ("language".into(), cfg.language.clone()),
        ("originalurl".into(), url.clone()),
        ("source".into(), url.clone()),
    ];
    let d = s("upload_date");
    if d.len() == 8 {
        md.push(("date".into(), format!("{}-{}-{}", &d[..4], &d[4..6], &d[6..])));
    }
    let desc = s("description").replace('\n', "<br>");
    md.push((
        "description".into(),
        format!("{desc}<br><br>Original: <a href=\"{url}\">{url}</a>"),
    ));
    md.push(("subject".into(), cfg.prefix()));
    md.push(("subject".into(), "youtube".into()));
    if let Some(tags) = info["tags"].as_array() {
        for t in tags.iter().filter_map(Value::as_str).take(20) {
            md.push(("subject".into(), t.to_string()));
        }
    }
    md.retain(|(_, v)| !v.is_empty());
    md
}

/// Testa os cookies: extrai o vídeo mais recente do canal sem baixar.
pub fn test_cookies(cfg: &Config) -> Result<String> {
    let out = cmd("yt-dlp")
        .args(ytdlp_cookie_args(cfg))
        .args(["-s", "--playlist-items", "1", "-f", FORMAT, "-S", SORT])
        .args(["--print", "%(title)s — %(resolution)s, áudio: %(format_note)s"])
        .arg(format!("{}/videos", cfg.channel_base()))
        .output()
        .context("yt-dlp não encontrado")?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() && !stdout.is_empty() {
        Ok(stdout)
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err.lines().rev().find(|l| l.contains("ERROR")).unwrap_or(err.trim());
        bail!("{line}")
    }
}

/// Quanto do canal já está no archive.org.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct SyncInfo {
    /// Vídeos no canal (vídeos + shorts, se ativado).
    pub channel: usize,
    /// Desses, quantos já têm item no archive.org.
    pub archived: usize,
    /// Desses, quantos já estão baixados localmente.
    pub local: usize,
    /// Quando foi verificado.
    pub checked: String,
}

fn sync_path(cfg: &Config) -> PathBuf {
    cfg.output_dir.join("sync.json")
}

pub fn load_sync(cfg: &Config) -> Option<SyncInfo> {
    serde_json::from_str(&fs::read_to_string(sync_path(cfg)).ok()?).ok()
}

/// Idade do último cálculo, em segundos.
pub fn sync_age(cfg: &Config) -> Option<u64> {
    let m = fs::metadata(sync_path(cfg)).ok()?.modified().ok()?;
    m.elapsed().ok().map(|d| d.as_secs())
}

fn channel_ids(cfg: &Config) -> Result<HashSet<String>> {
    let base = cfg.channel_base();
    let mut ids = HashSet::new();
    let mut tabs = vec![format!("{base}/videos")];
    if cfg.include_shorts {
        tabs.push(format!("{base}/shorts"));
    }
    for (i, tab) in tabs.iter().enumerate() {
        let out = cmd("yt-dlp")
            .args(ytdlp_cookie_args(cfg))
            .args(["--flat-playlist", "--print", "id", tab])
            .output()
            .context("yt-dlp não encontrado")?;
        let text = String::from_utf8_lossy(&out.stdout);
        // a aba de vídeos é obrigatória; a de shorts pode não existir
        if i == 0 && (!out.status.success() || text.trim().is_empty()) {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!("{}", err.lines().rev().find(|l| l.contains("ERROR")).unwrap_or("falha ao listar o canal"));
        }
        ids.extend(text.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from));
    }
    Ok(ids)
}

fn archive_ids(cfg: &Config) -> Result<HashSet<String>> {
    let prefix = format!("{}-", cfg.prefix());
    let out = cmd("ia")
        // só itens com vídeo: um envio que falhou deixa o item só com descrição/legendas
        .args(["search", &format!("identifier:{prefix}* AND format:(Matroska OR MPEG4 OR WebM)"), "--itemlist"])
        .output()
        .context("ia não encontrado")?;
    if !out.status.success() {
        bail!("ia search: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.trim().strip_prefix(&prefix).map(String::from))
        .collect())
}

/// Consulta o canal e o archive.org e grava o resultado em sync.json.
pub fn compute_sync(cfg: &Config) -> Result<SyncInfo> {
    let channel = channel_ids(cfg)?;
    let archived = archive_ids(cfg)?;
    // itens enviados agora podem ainda não ter entrado no índice de busca
    let sent: HashSet<String> = read_set(&cfg.output_dir.join("enviados.txt"), false)
        .into_iter()
        .filter_map(|s| s.strip_prefix(&format!("{}-", cfg.prefix())).map(String::from))
        .collect();
    let local = read_set(&cfg.output_dir.join("baixados.txt"), true);
    let info = SyncInfo {
        channel: channel.len(),
        archived: channel.iter().filter(|id| archived.contains(*id) || sent.contains(*id)).count(),
        local: channel.iter().filter(|id| local.contains(*id)).count(),
        checked: now(),
    };
    fs::create_dir_all(&cfg.output_dir)?;
    fs::write(sync_path(cfg), serde_json::to_string_pretty(&info)?)?;
    Ok(info)
}

fn md5_local(p: &Path) -> Option<String> {
    use md5::{Digest, Md5};
    use std::io::Read;
    let mut f = fs::File::open(p).ok()?;
    let mut h = Md5::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn md5_remote(ident: &str) -> Option<std::collections::HashMap<String, String>> {
    let out = cmd("ia").args(["list", ident, "-c", "name,md5"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.split_once('\t').map(|(n, m)| (n.to_string(), m.trim().to_string())))
            .collect(),
    )
}

/// Apaga o vídeo local dos itens já enviados, mas só quando o MD5 do arquivo
/// no archive.org confere com o local. Metadados, thumbnail e legendas ficam.
fn cleanup(cfg: &Config, archived: &HashSet<String>) {
    let root = &cfg.output_dir;
    let prefix = format!("{}-", cfg.prefix());
    let sent = read_set(&root.join("enviados.txt"), false);
    let Ok(entries) = fs::read_dir(root) else { return };
    let mut freed = 0u64;
    for dir in entries.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_dir()) {
        let name = dir.file_name().unwrap_or_default().to_string_lossy().to_string();
        let Some(vid) = name.rsplit_once('[').map(|(_, r)| r.trim_end_matches(']').to_string()) else {
            continue;
        };
        let ident = format!("{prefix}{vid}");
        if !sent.contains(&ident) && !archived.contains(&vid) {
            continue;
        }
        let videos: Vec<PathBuf> = fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|f| f.extension().and_then(|e| e.to_str()).is_some_and(|e| VIDEO_EXT.contains(&e)))
            .collect();
        if videos.is_empty() {
            continue;
        }
        let Some(remote) = md5_remote(&ident) else {
            log!("limpeza: não consegui consultar {ident}; mantenho o vídeo local");
            continue;
        };
        for f in videos {
            let fname = f.file_name().unwrap_or_default().to_string_lossy().to_string();
            let local = md5_local(&f);
            if local.is_some() && local.as_ref() == remote.get(&fname) {
                let size = fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
                if fs::remove_file(&f).is_ok() {
                    freed += size;
                    log!("limpeza: apagado {fname} (MD5 confere com o archive.org)");
                }
            } else {
                log!("limpeza: mantido {fname} — ainda não confere com o archive.org");
            }
        }
    }
    if freed > 0 {
        log!("limpeza: {:.2} GiB liberados", freed as f64 / (1u64 << 30) as f64);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn skip_list_adds_only_missing_archived_ids() {
        let archived: std::collections::HashSet<String> = ["a", "b"].iter().map(|s| s.to_string()).collect();
        assert_eq!(super::skip_list("youtube a", &archived), "youtube a\nyoutube b\n");
        assert_eq!(super::skip_list("", &Default::default()), "");
    }

    #[test]
    fn md5_local_matches_known_value() {
        let p = std::env::temp_dir().join("yt-archive-relay-md5-test");
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(super::md5_local(&p).as_deref(), Some("900150983cd24fb0d6963f7d28e17f72"));
        std::fs::remove_file(p).unwrap();
    }
}
