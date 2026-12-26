use crate::config::{Channel, Config};
use crate::{relay, system};
use eframe::egui;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

enum Msg {
    Info(String),
    Error(String),
    LoggedIn(String),
    CookieTest(Result<String, String>),
    /// Fim do recálculo da sincronização (os resultados ficam em sync.json de cada canal).
    Sync(Result<(), String>),
}

pub struct App {
    cfg: Config,
    saved: Config,
    status: system::Status,
    stats: relay::Stats,
    account: Option<String>,
    browsers: Vec<(String, String)>,
    log_tail: String,
    last_poll: Instant,
    email: String,
    password: String,
    busy: bool,
    message: Option<(bool, String)>,
    cookie_result: Option<Result<String, String>>,
    missing: Vec<&'static str>,
    confirm_logout: bool,
    /// Canal mostrado no log / pasta.
    sel: usize,
    /// (canal, sincronização) de cada canal salvo.
    syncs: Vec<(String, Option<relay::SyncInfo>)>,
    sync_busy: bool,
    sync_error: Option<String>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl App {
    pub fn new() -> Self {
        let cfg = Config::load();
        // mantém o agendamento apontando para este executável (ex.: AppImage movido)
        let _ = system::refresh_schedule(&cfg);
        let (tx, rx) = channel();
        let mut app = Self {
            saved: cfg.clone(),
            cfg,
            status: Default::default(),
            stats: Default::default(),
            account: None,
            browsers: system::detect_browsers(),
            log_tail: String::new(),
            last_poll: Instant::now() - Duration::from_secs(60),
            email: String::new(),
            password: String::new(),
            busy: false,
            message: None,
            cookie_result: None,
            missing: system::missing_tools(),
            confirm_logout: false,
            sel: 0,
            syncs: Vec::new(),
            sync_busy: false,
            sync_error: None,
            tx,
            rx,
        };
        app.poll();
        if app.saved.auto_update {
            let tx = app.tx.clone();
            std::thread::spawn(move || {
                if let Ok(Some(tag)) = crate::update::newer() {
                    let _ = tx.send(match crate::update::install(&tag) {
                        Ok(()) => Msg::Info(format!("Atualizado para {tag}. Feche e abra o app para usar a versão nova.")),
                        Err(e) => Msg::Error(format!("Atualização para {tag} falhou: {e:#}")),
                    });
                }
            });
        }
        app
    }

    fn poll(&mut self) {
        let chans = self.saved.channel_cfgs();
        self.sel = self.sel.min(chans.len().saturating_sub(1));
        self.status = system::status(&self.saved);
        self.stats = chans.iter().map(relay::stats).fold(relay::Stats::default(), |a, b| relay::Stats {
            downloaded: a.downloaded + b.downloaded,
            uploaded: a.uploaded + b.uploaded,
        });
        self.account = system::archive_account();
        self.log_tail = chans.get(self.sel).map(|c| tail(&c.log_path(), 400)).unwrap_or_default();
        self.syncs = chans.iter().map(|c| (c.prefix(), relay::load_sync(c))).collect();
        self.last_poll = Instant::now();
        // recalcula sozinho a cada 15 min (o relay também atualiza ao fim de cada rodada)
        let stale = chans.iter().any(|c| relay::sync_age(c).is_none_or(|a| a > 15 * 60));
        if stale && self.sync_error.is_none() {
            self.refresh_sync();
        }
    }

    fn report<T>(&mut self, r: anyhow::Result<T>, ok: &str) {
        self.message = Some(match r {
            Ok(_) => (true, ok.to_string()),
            Err(e) => (false, format!("{e:#}")),
        });
    }

    fn save(&mut self) {
        let r = self.cfg.save().and_then(|_| {
            system::refresh_schedule(&self.cfg)
        });
        if r.is_ok() {
            self.saved = self.cfg.clone();
        }
        self.report(r, "Configuração salva.");
    }

    fn refresh_sync(&mut self) {
        let chans = self.saved.channel_cfgs();
        if self.sync_busy || chans.is_empty() {
            return;
        }
        self.sync_busy = true;
        self.sync_error = None;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let errs: Vec<String> = chans
                .iter()
                .filter_map(|c| relay::compute_sync(c).err().map(|e| format!("{}: {e:#}", c.prefix())))
                .collect();
            let _ = tx.send(Msg::Sync(if errs.is_empty() { Ok(()) } else { Err(errs.join(" · ")) }));
        });
    }

    fn sync_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.strong("Sincronização");
            if self.sync_busy {
                ui.spinner();
            } else if ui.button("Atualizar").on_hover_text("Consulta os canais e o archive.org agora").clicked() {
                self.refresh_sync();
            }
        });
        egui::Grid::new("syncs").num_columns(3).spacing([8.0, 2.0]).show(ui, |ui| {
            for (name, sync) in &self.syncs {
                ui.label(name);
                match sync {
                    Some(s) if s.channel > 0 => {
                        let frac = s.archived as f32 / s.channel as f32;
                        let color = if s.archived >= s.channel {
                            egui::Color32::from_rgb(60, 180, 90)
                        } else {
                            egui::Color32::from_rgb(70, 130, 220)
                        };
                        ui.add(
                            egui::ProgressBar::new(frac)
                                .desired_width((ui.available_width() - 330.0).max(200.0))
                                .fill(color)
                                .text(format!("{} de {} no archive.org ({:.0}%)", s.archived, s.channel, frac * 100.0)),
                        );
                        ui.label(
                            egui::RichText::new(format!(
                                "baixados {} · faltam {} · {}",
                                s.local,
                                s.channel.saturating_sub(s.archived),
                                s.checked.get(5..16).unwrap_or(&s.checked)
                            ))
                            .small()
                            .weak(),
                        );
                    }
                    _ => {
                        ui.label(egui::RichText::new("ainda não calculada").weak());
                        ui.label("");
                    }
                }
                ui.end_row();
            }
        });
        if let Some(e) = &self.sync_error {
            ui.colored_label(egui::Color32::from_rgb(220, 80, 80), format!("Sincronização: {e}"));
        }
    }

    fn spawn(&mut self, f: impl FnOnce() -> Msg + Send + 'static) {
        self.busy = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
    }
}

fn tail(p: &std::path::Path, n: usize) -> String {
    let Ok(s) = std::fs::read(p) else { return String::new() };
    let start = s.len().saturating_sub(256 * 1024);
    let text = String::from_utf8_lossy(&s[start..]);
    let lines: Vec<&str> = text
        .lines()
        // barras de progresso do yt-dlp viram uma linha só
        .map(|l| l.rsplit('\r').next().unwrap_or(l))
        .collect();
    let clean = |l: &str| l.chars().filter(|c| !c.is_control() || *c == '\t').collect::<String>();
    let lines: Vec<String> = lines.into_iter().map(clean).collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        while let Ok(m) = self.rx.try_recv() {
            if let Msg::Sync(r) = m {
                self.sync_busy = false;
                self.sync_error = r.err();
                self.poll();
                continue;
            }
            self.busy = false;
            match m {
                Msg::Info(s) => self.message = Some((true, s)),
                Msg::Error(s) => self.message = Some((false, s)),
                Msg::LoggedIn(s) => {
                    self.password.clear();
                    self.message = Some((true, format!("Conta do archive.org configurada. {s}")));
                }
                Msg::CookieTest(r) => self.cookie_result = Some(r),
                Msg::Sync(_) => {}
            }
            self.poll();
        }
        if self.last_poll.elapsed() > Duration::from_secs(2) {
            self.poll();
        }
        ctx.request_repaint_after(Duration::from_secs(2));

        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading("YT → archive.org relay");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let dirty = self.cfg != self.saved;
                    let txt = if dirty { "Salvar mudanças" } else { "Tudo salvo" };
                    if ui.add_enabled(dirty, egui::Button::new(egui::RichText::new(txt).strong().size(16.0))).clicked() {
                        self.save();
                    }
                    if self.busy {
                        ui.spinner();
                    }
                });
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let on = self.status.enabled;
                let (label, color) = if on {
                    ("● LIGADO", egui::Color32::from_rgb(60, 180, 90))
                } else {
                    ("● DESLIGADO", egui::Color32::from_rgb(200, 70, 70))
                };
                ui.label(egui::RichText::new(label).strong().size(18.0).color(color));
                let btn = if on { "Desligar relay" } else { "Ligar relay" };
                let can_on = on || !self.saved.channel_cfgs().is_empty();
                if ui.add_enabled(can_on, egui::Button::new(egui::RichText::new(btn).size(16.0))).clicked() {
                    if self.cfg != self.saved {
                        self.save();
                    }
                    let r = system::set_enabled(&self.saved, !on);
                    self.report(r, if on { "Relay desligado." } else { "Relay ligado." });
                    self.poll();
                }
                if self.status.running {
                    ui.label("⟳ rodando agora");
                    if ui.button("Parar rodada").clicked() {
                        let r = system::stop_run(&self.saved);
                        self.report(r, "Rodada interrompida.");
                    }
                } else if ui.add_enabled(can_on, egui::Button::new("Verificar agora")).clicked() {
                    if self.cfg != self.saved {
                        self.save();
                    }
                    let r = system::run_now(&self.saved);
                    self.report(r, "Verificação iniciada.");
                }
            });
            ui.horizontal(|ui| {
                ui.label(format!("Próxima verificação: {}", self.status.next));
                ui.separator();
                ui.label(format!("Última: {}", self.status.last));
                ui.separator();
                ui.label(format!("Baixados: {}  ·  Enviados: {}", self.stats.downloaded, self.stats.uploaded));
            });
            ui.add_space(4.0);
            self.sync_ui(ui);
            if !self.missing.is_empty() {
                ui.colored_label(
                    egui::Color32::from_rgb(220, 160, 40),
                    format!("Faltam programas: {} — instale antes de ligar.", self.missing.join(", ")),
                );
            }
            if let Some((ok, m)) = &self.message {
                let c = if *ok { egui::Color32::from_rgb(60, 180, 90) } else { egui::Color32::from_rgb(220, 80, 80) };
                ui.colored_label(c, m);
            }
            ui.add_space(6.0);
        });

        egui::Panel::left("settings").resizable(true).default_size(430.0).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| self.settings_ui(ui));
        });

        egui::CentralPanel::default().show(ui, |ui| {
            let chans = self.saved.channel_cfgs();
            ui.horizontal(|ui| {
                ui.strong("Log");
                if chans.len() > 1 {
                    let cur = chans.get(self.sel).map(|c| c.prefix()).unwrap_or_default();
                    egui::ComboBox::from_id_salt("logsel").selected_text(cur).show_ui(ui, |ui| {
                        for (i, c) in chans.iter().enumerate() {
                            if ui.selectable_label(self.sel == i, c.prefix()).clicked() {
                                self.sel = i;
                                self.log_tail = tail(&c.log_path(), 400);
                            }
                        }
                    });
                }
                if let Some(c) = chans.get(self.sel)
                    && ui.button("Abrir pasta dos vídeos").clicked()
                {
                    system::open_path(&c.output_dir);
                }
            });
            egui::ScrollArea::both().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new(&self.log_tail).monospace().size(11.0)).extend(),
                );
            });
        });
    }
}

impl App {
    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.strong("Canais do YouTube");
        ui.label(egui::RichText::new("Cada canal roda em paralelo, com pasta, log e itens próprios no archive.org.").small().weak());
        let mut remove = None;
        for (i, ch) in self.cfg.channels.iter_mut().enumerate() {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                egui::Grid::new(("canal", i)).num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
                    ui.label("URL");
                    ui.add(egui::TextEdit::singleline(&mut ch.url).hint_text("https://www.youtube.com/@meucanal"));
                    ui.end_row();
                    ui.label("Pasta");
                    let mut s = ch.output_dir.display().to_string();
                    let hint = Config::default_dir(&ch.url).display().to_string();
                    if ui.add(egui::TextEdit::singleline(&mut s).hint_text(hint)).changed() {
                        ch.output_dir = s.into();
                    }
                    ui.end_row();
                    ui.label("Prefixo");
                    let probe = Config { channel_url: ch.url.clone(), ..Default::default() };
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut ch.id_prefix).hint_text(probe.prefix()).desired_width(150.0))
                            .on_hover_text("Itens no archive.org: <prefixo>-<id do vídeo>");
                        if ui.button("Remover").on_hover_text("Só tira da lista; não apaga vídeos nem itens").clicked() {
                            remove = Some(i);
                        }
                    });
                    ui.end_row();
                });
            });
        }
        if let Some(i) = remove {
            self.cfg.channels.remove(i);
        }
        if ui.button("+ Adicionar canal").clicked() {
            self.cfg.channels.push(Channel::default());
        }
        ui.add_space(6.0);
        egui::Grid::new("geral").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            ui.label("Verificar a cada");
            ui.add(egui::Slider::new(&mut self.cfg.interval_min, 5..=360).suffix(" min"));
            ui.end_row();
            ui.label("Vídeos por rodada");
            ui.add(egui::Slider::new(&mut self.cfg.max_per_run, 0..=50).custom_formatter(|v, _| {
                if v == 0.0 { "sem limite".into() } else { format!("{v:.0}") }
            }))
            .on_hover_text("Baixar muitos vídeos seguidos faz o YouTube pedir verificação anti-robô. O resto vai nas próximas rodadas.");
            ui.end_row();
            ui.label("Shorts");
            ui.checkbox(&mut self.cfg.include_shorts, "Incluir a aba de Shorts");
            ui.end_row();
            ui.label("Legendas");
            ui.text_edit_singleline(&mut self.cfg.sub_langs);
            ui.end_row();
        });
        ui.label(
            egui::RichText::new("Qualidade: sempre a melhor disponível, áudio original (sem dublagem automática), nunca o 360p de reserva.")
                .small()
                .weak(),
        );

        ui.add_space(10.0);
        ui.separator();
        ui.strong("Cookies do navegador");
        ui.label(egui::RichText::new("O YouTube pede verificação anti-robô sem cookies. São lidos a cada rodada, então basta ficar logado no navegador.").small().weak());
        let current = self
            .browsers
            .iter()
            .find(|(_, v)| *v == self.cfg.cookies_browser)
            .map(|(l, _)| l.clone())
            .unwrap_or_else(|| {
                if self.cfg.cookies_browser.is_empty() { "Sem cookies".into() } else { "Personalizado".into() }
            });
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("browser").selected_text(current).width(220.0).show_ui(ui, |ui| {
                for (label, value) in self.browsers.clone() {
                    ui.selectable_value(&mut self.cfg.cookies_browser, value.clone(), label)
                        .on_hover_text(&value);
                }
                ui.selectable_value(&mut self.cfg.cookies_browser, String::new(), "Sem cookies");
            });
            if ui.button("↻").on_hover_text("Procurar navegadores de novo").clicked() {
                self.browsers = system::detect_browsers();
            }
            let first = self.cfg.channel_cfgs().into_iter().next();
            let can = !self.busy && first.is_some();
            if ui.add_enabled(can, egui::Button::new("Testar cookies")).on_hover_text("Testa com o primeiro canal").clicked()
                && let Some(cfg) = first
            {
                self.cookie_result = None;
                self.spawn(move || Msg::CookieTest(relay::test_cookies(&cfg).map_err(|e| format!("{e:#}"))));
            }
        });
        ui.horizontal(|ui| {
            ui.label("Valor:");
            ui.add(egui::TextEdit::singleline(&mut self.cfg.cookies_browser).hint_text("firefox, chrome, brave:/caminho…"));
        });
        match &self.cookie_result {
            Some(Ok(s)) => {
                ui.colored_label(egui::Color32::from_rgb(60, 180, 90), format!("✔ {s}"));
            }
            Some(Err(e)) => {
                ui.colored_label(egui::Color32::from_rgb(220, 80, 80), format!("✘ {e}"));
            }
            None => {}
        }

        ui.add_space(10.0);
        ui.separator();
        ui.strong("Conta do archive.org");
        match self.account.clone() {
            Some(acc) => {
                ui.horizontal(|ui| {
                    ui.label(format!("Conectado: {acc}"));
                    if !self.confirm_logout {
                        if ui.button("Sair").clicked() {
                            self.confirm_logout = true;
                        }
                    } else {
                        ui.label("Tem certeza?");
                        if ui.button("Sim, sair").clicked() {
                            let r = system::archive_logout();
                            self.report(r, "Conta removida.");
                            self.confirm_logout = false;
                            self.poll();
                        }
                        if ui.button("Cancelar").clicked() {
                            self.confirm_logout = false;
                        }
                    }
                });
            }
            None => {
                ui.label(egui::RichText::new("Sem conta configurada — os vídeos serão só baixados.").weak());
            }
        }
        egui::CollapsingHeader::new(if self.account.is_some() { "Trocar de conta" } else { "Entrar" })
            .default_open(self.account.is_none())
            .show(ui, |ui| {
                egui::Grid::new("ia").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                    ui.label("E-mail");
                    ui.text_edit_singleline(&mut self.email);
                    ui.end_row();
                    ui.label("Senha");
                    ui.add(egui::TextEdit::singleline(&mut self.password).password(true));
                    ui.end_row();
                });
                ui.label(egui::RichText::new("A senha não é salva: o `ia` guarda só as chaves de envio (S3).").small().weak());
                let can = !self.busy && !self.email.trim().is_empty() && !self.password.is_empty();
                if ui.add_enabled(can, egui::Button::new("Entrar no archive.org")).clicked() {
                    let (e, p) = (self.email.trim().to_string(), self.password.clone());
                    self.spawn(move || match system::archive_login(&e, &p) {
                        Ok(s) => Msg::LoggedIn(s),
                        Err(err) => Msg::Error(format!("Login falhou: {err:#}")),
                    });
                }
            });

        egui::Grid::new("ia2").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            ui.label("Enviar");
            ui.checkbox(&mut self.cfg.upload, "Subir para o archive.org");
            ui.end_row();
            ui.label("Envios simultâneos");
            ui.add_enabled(self.cfg.upload, egui::Slider::new(&mut self.cfg.upload_parallel, 1..=8))
                .on_hover_text("Por canal. O archive.org limita a velocidade de cada conexão, mas com conexões demais começa a dar timeout.");
            ui.end_row();
            ui.label("Espaço");
            ui.add_enabled(self.cfg.upload, egui::Checkbox::new(&mut self.cfg.delete_after_upload, "Apagar vídeo local depois de enviado"))
                .on_hover_text("Só apaga quando o MD5 do arquivo no archive.org confere com o local. Thumbnail, legendas e metadados ficam.");
            ui.end_row();
            ui.label("Atualizações");
            ui.checkbox(&mut self.cfg.auto_update, format!("Atualizar sozinho (versão atual {})", env!("CARGO_PKG_VERSION")))
                .on_hover_text("Baixa e instala as versões novas publicadas no GitHub. A rodada checa no máximo a cada 6 horas.");
            ui.end_row();
            ui.label("Coleção");
            ui.text_edit_singleline(&mut self.cfg.collection);
            ui.end_row();
            ui.label("Idioma");
            ui.text_edit_singleline(&mut self.cfg.language);
            ui.end_row();
        });

        ui.add_space(10.0);
        ui.separator();
        if let Some(mut linger) = self.status.linger
            && ui
                .checkbox(&mut linger, "Rodar mesmo sem estar logado no PC")
                .on_hover_text("loginctl enable-linger")
                .changed()
        {
            let r = system::set_linger(linger);
            self.report(r, "Preferência atualizada.");
            self.poll();
        }

        ui.add_space(10.0);
        let dirty = self.cfg != self.saved;
        if ui.add_enabled(dirty, egui::Button::new(egui::RichText::new("Salvar configuração").strong())).clicked() {
            self.save();
        }
        if dirty {
            ui.label(egui::RichText::new("Há mudanças não salvas.").small().color(egui::Color32::from_rgb(220, 160, 40)));
        }
        let _ = Msg::Info(String::new());
    }
}

/// Usa fontes do sistema: a fonte padrão do egui não tem vários símbolos
/// (→, ●, ⧸, █, ｜…) que aparecem na interface e no log. No Linux procura pelo
/// fontconfig; no Windows e no macOS, por caminhos conhecidos.
pub fn install_fonts(ctx: &egui::Context) {
    use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
    use egui::{FontData, FontFamily};

    let find = |family: &str| -> Option<std::path::PathBuf> {
        if family.contains('/') || family.contains('\\') {
            let p = std::path::PathBuf::from(family);
            return p.is_file().then_some(p);
        }
        let out = std::process::Command::new("fc-match")
            .args(["-f", "%{family}\n%{file}", family])
            .output()
            .ok()?;
        let s = String::from_utf8_lossy(&out.stdout);
        let (got, file) = s.split_once('\n')?;
        // fc-match sempre devolve algo; só aceita se for a família pedida
        let norm = |x: &str| x.to_lowercase().replace(' ', "");
        let wanted = norm(family);
        got.split(',').any(|f| norm(f) == wanted).then(|| file.into())
    };
    let load = |name: &str, families: &[&str], targets: Vec<(FontFamily, FontPriority)>| -> bool {
        let Some(path) = families.iter().find_map(|f| find(f)) else { return false };
        let Ok(bytes) = std::fs::read(&path) else { return false };
        ctx.add_font(FontInsert::new(
            name,
            FontData::from_owned(bytes),
            targets
                .into_iter()
                .map(|(family, priority)| InsertFontFamily { family, priority })
                .collect(),
        ));
        true
    };
    use FontFamily::{Monospace, Proportional};
    use FontPriority::{Highest, Lowest};
    let win = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into()) + r"\Fonts\";
    let w = |f: &str| format!("{win}{f}");
    let (sans, mono, extra): (Vec<String>, Vec<String>, Vec<Vec<String>>) = if cfg!(windows) {
        (vec![w("segoeui.ttf")], vec![w("consola.ttf")], vec![vec![w("seguisym.ttf")], vec![w("arialuni.ttf")]])
    } else if cfg!(target_os = "macos") {
        let m = |f: &str| f.to_string();
        (
            vec![m("/System/Library/Fonts/Supplemental/Arial Unicode.ttf"), m("/System/Library/Fonts/Helvetica.ttc")],
            vec![m("/System/Library/Fonts/Menlo.ttc"), m("/System/Library/Fonts/Monaco.ttf")],
            vec![vec![m("/System/Library/Fonts/Apple Symbols.ttf")], vec![m("/System/Library/Fonts/Supplemental/STIXTwoMath.otf")]],
        )
    } else {
        let v = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        (
            v(&["Noto Sans", "DejaVu Sans", "Cantarell", "Liberation Sans"]),
            v(&["Noto Sans Mono", "DejaVu Sans Mono", "Liberation Mono"]),
            vec![v(&["DejaVu Sans"]), v(&["Noto Sans Symbols2", "Noto Sans Symbols"]), v(&["Noto Sans Math", "DejaVu Math TeX Gyre"])],
        )
    };
    fn refs(v: &[String]) -> Vec<&str> {
        v.iter().map(String::as_str).collect()
    }
    load("sys-sans", &refs(&sans), vec![(Proportional, Highest), (Monospace, Lowest)]);
    load("sys-mono", &refs(&mono), vec![(Monospace, Highest)]);
    for (i, fams) in extra.iter().enumerate() {
        load(&format!("sys-extra-{i}"), &refs(fams), vec![(Proportional, Lowest), (Monospace, Lowest)]);
    }
}
