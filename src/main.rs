#![cfg_attr(windows, windows_subsystem = "windows")]
mod config;
mod gui;
mod relay;
mod system;
mod update;

fn main() -> anyhow::Result<()> {
    system::augment_path();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("run") => {
            let only = match (args.get(1).map(String::as_str), args.get(2)) {
                (Some("--channel"), Some(i)) => Some(i.parse()?),
                _ => None,
            };
            let cfg = config::Config::load();
            if only.is_none() && cfg.auto_update {
                match update::auto() {
                    Ok(Some(tag)) => eprintln!("atualizado para {tag}"),
                    Ok(None) => {}
                    Err(e) => eprintln!("atualização automática falhou: {e:#}"),
                }
            }
            relay::run_all(&cfg, only)
        }
        Some("update") => {
            match update::newer()? {
                Some(tag) => {
                    update::install(&tag)?;
                    println!("atualizado para {tag}");
                }
                None => println!("já está na versão mais nova ({})", env!("CARGO_PKG_VERSION")),
            }
            Ok(())
        }
        Some("stop") => system::stop_run(&config::Config::load()),
        Some("now") => system::run_now(&config::Config::load()),
        Some(cmd @ ("on" | "off")) => {
            system::set_enabled(&config::Config::load(), cmd == "on")?;
            println!("relay {}", if cmd == "on" { "ligado" } else { "desligado" });
            Ok(())
        }
        Some("check") => {
            let cfg = config::Config::load();
            println!("Programas faltando: {:?}", system::missing_tools());
            println!("Navegadores: {:#?}", system::detect_browsers());
            println!("Conta archive.org: {:?}", system::archive_account());
            println!("Status: {:?}", system::status(&cfg));
            for ch in cfg.channel_cfgs() {
                println!("\n== {} (prefixo {}, pasta {})", ch.channel_base(), ch.prefix(), ch.output_dir.display());
                match relay::test_cookies(&ch) {
                    Ok(s) => println!("Cookies OK: {s}"),
                    Err(e) => println!("Cookies FALHOU: {e:#}"),
                }
                match relay::compute_sync(&ch) {
                    Ok(s) => println!("Sincronização: {} de {} no archive.org ({} baixados)", s.archived, s.channel, s.local),
                    Err(e) => println!("Sincronização FALHOU: {e:#}"),
                }
            }
            Ok(())
        }
        Some("--version" | "-V") => {
            println!("yt-archive-relay {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("--help" | "-h") => {
            println!(
                "yt-archive-relay {}\n\nUso:\n  yt-archive-relay        abre a interface\n  yt-archive-relay run    faz uma rodada de todos os canais e sai\n  yt-archive-relay on     liga o relay (timer do systemd)\n  yt-archive-relay off    desliga o relay\n  yt-archive-relay now    dispara uma rodada em segundo plano\n  yt-archive-relay stop   interrompe a rodada em andamento\n  yt-archive-relay check  testa cookies, conta e programas\n  yt-archive-relay update instala a versão mais nova do GitHub\n\nConfiguração: {}",
                env!("CARGO_PKG_VERSION"),
                config::config_path().display()
            );
            Ok(())
        }
        _ => {
            let options = eframe::NativeOptions {
                viewport: eframe::egui::ViewportBuilder::default()
                    .with_inner_size([1100.0, 720.0])
                    .with_min_inner_size([760.0, 480.0])
                    .with_app_id("yt-archive-relay")
                    .with_title("YT → archive.org relay"),
                ..Default::default()
            };
            eframe::run_native(
                "yt-archive-relay",
                options,
                Box::new(|cc| {
                    gui::install_fonts(&cc.egui_ctx);
                    Ok(Box::new(gui::App::new()))
                }),
            )
            .map_err(|e| anyhow::anyhow!("{e}"))
        }
    }
}
