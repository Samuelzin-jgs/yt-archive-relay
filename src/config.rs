use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Um canal espelhado. Cada canal roda numa rodada própria, em paralelo.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Channel {
    /// URL do canal, ex.: https://www.youtube.com/@meucanal
    pub url: String,
    /// Pasta onde os vídeos desse canal ficam guardados.
    pub output_dir: PathBuf,
    /// Prefixo do identificador no archive.org (vazio = o @handle do canal).
    pub id_prefix: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Canais espelhados.
    pub channels: Vec<Channel>,
    // Canal da rodada atual. Não vão para o arquivo (só eram usados antes da
    // lista de canais e são migrados para `channels` ao carregar).
    #[serde(skip_serializing)]
    pub channel_url: String,
    #[serde(skip_serializing)]
    pub output_dir: PathBuf,
    /// Valor de --cookies-from-browser do yt-dlp (ex.: "firefox" ou
    /// "firefox:/caminho/do/perfil"). Vazio = sem cookies.
    pub cookies_browser: String,
    /// Intervalo entre verificações, em minutos.
    pub interval_min: u32,
    #[serde(skip_serializing)]
    pub id_prefix: String,
    /// Coleção do archive.org.
    pub collection: String,
    /// Código de idioma (MARC) para os metadados.
    pub language: String,
    /// Idiomas de legenda pedidos ao yt-dlp.
    pub sub_langs: String,
    /// Incluir a aba de Shorts.
    pub include_shorts: bool,
    /// Enviar para o archive.org depois de baixar.
    pub upload: bool,
    /// Máximo de vídeos baixados por rodada (0 = sem limite). Baixar muitos
    /// seguidos faz o YouTube pedir verificação anti-robô.
    pub max_per_run: u32,
    /// Apagar o vídeo local depois de confirmar (MD5) que ele está no archive.org.
    pub delete_after_upload: bool,
    /// Envios simultâneos ao archive.org (ele limita a velocidade por conexão).
    pub upload_parallel: u32,
    /// Baixar e instalar sozinho as versões novas publicadas no GitHub.
    pub auto_update: bool,
}

impl Default for Config {
    fn default() -> Self {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        Self {
            channels: Vec::new(),
            channel_url: String::new(),
            output_dir: home.join("Videos").join("yt-archive-relay"),
            cookies_browser: "firefox".into(),
            interval_min: 30,
            id_prefix: String::new(),
            collection: "opensource_movies".into(),
            language: "por".into(),
            sub_langs: "pt,pt-BR,en".into(),
            include_shorts: true,
            upload: true,
            max_per_run: 10,
            delete_after_upload: false,
            upload_parallel: 3,
            auto_update: true,
        }
    }
}

pub fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("yt-archive-relay")
        .join("config.toml")
}

impl Config {
    pub fn load() -> Self {
        let mut c: Self = std::fs::read_to_string(config_path())
            .ok()
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default();
        c.migrate();
        c
    }

    /// Configuração antiga, de um canal só, vira o primeiro item de `channels`.
    fn migrate(&mut self) {
        if self.channels.is_empty() && !self.channel_url.trim().is_empty() {
            self.channels.push(Channel {
                url: std::mem::take(&mut self.channel_url),
                output_dir: self.output_dir.clone(),
                id_prefix: std::mem::take(&mut self.id_prefix),
            });
        }
    }

    /// Pasta padrão para um canal novo: ~/Videos/yt-archive-relay/yt/<canal>.
    pub fn default_dir(url: &str) -> PathBuf {
        let probe = Config { channel_url: url.into(), ..Default::default() };
        dirs::home_dir().unwrap_or_default().join("Videos").join("yt-archive-relay").join("yt").join(probe.prefix())
    }

    /// Configuração completa de cada canal (com URL, pasta e prefixo preenchidos).
    pub fn channel_cfgs(&self) -> Vec<Config> {
        self.channels
            .iter()
            .filter(|c| !c.url.trim().is_empty())
            .map(|c| Config {
                channel_url: c.url.clone(),
                output_dir: if c.output_dir.as_os_str().is_empty() { Self::default_dir(&c.url) } else { c.output_dir.clone() },
                id_prefix: c.id_prefix.clone(),
                ..self.clone()
            })
            .collect()
    }

    pub fn save(&self) -> Result<()> {
        let p = config_path();
        std::fs::create_dir_all(p.parent().unwrap())?;
        std::fs::write(&p, toml::to_string_pretty(self)?)
            .with_context(|| format!("salvando {}", p.display()))
    }

    /// URL base do canal, sem /videos, /shorts etc.
    pub fn channel_base(&self) -> String {
        let mut u = self.channel_url.trim().trim_end_matches('/').to_string();
        for tab in ["/videos", "/shorts", "/streams", "/featured"] {
            if let Some(s) = u.strip_suffix(tab) {
                u = s.to_string();
            }
        }
        u
    }

    /// Prefixo efetivo: o configurado ou o @handle do canal.
    pub fn prefix(&self) -> String {
        if !self.id_prefix.trim().is_empty() {
            return self.id_prefix.trim().to_string();
        }
        let base = self.channel_base();
        let last = base.rsplit('/').next().unwrap_or("yt");
        let clean: String = last
            .trim_start_matches('@')
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        if clean.is_empty() { "yt".into() } else { clean.to_lowercase() }
    }

    pub fn log_path(&self) -> PathBuf {
        self.output_dir.join("relay.log")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_single_channel_config() {
        let old = "channel_url = \"https://www.youtube.com/@a\"\noutput_dir = \"/x/a\"\nid_prefix = \"pa\"\n";
        let mut c: Config = toml::from_str(old).unwrap();
        c.migrate();
        let cfgs = c.channel_cfgs();
        assert_eq!(cfgs.len(), 1);
        assert_eq!(cfgs[0].channel_url, "https://www.youtube.com/@a");
        assert_eq!(cfgs[0].output_dir, PathBuf::from("/x/a"));
        assert_eq!(cfgs[0].prefix(), "pa");
        // e ao salvar não sobra o formato antigo
        let saved = toml::to_string(&c).unwrap();
        assert!(!saved.contains("channel_url") && saved.contains("[[channels]]"));
    }
}
