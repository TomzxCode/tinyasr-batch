mod config;
mod models;
mod render;
mod scan;
mod server;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::sync::RwLock as StdRwLock;
use std::sync::atomic::AtomicUsize;

use anyhow::{Context, Result, bail};
use clap::Parser;
use tinyasr::Models;

use crate::config::Config;
use crate::models::{default_models_dir, ensure_models, pack_for_language};

#[derive(Parser, Debug)]
#[command(
    name = "tinyasr-batch",
    version,
    about = "Local web UI for batch transcription with TinyASR"
)]
struct Cli {
    /// Directory to scan for audio and video files
    #[arg(value_name = "DIR", default_value = ".")]
    dir: PathBuf,
    /// Port for the local web UI (always binds 127.0.0.1)
    #[arg(long, default_value_t = 8787)]
    port: u16,
    /// Where downloaded TinyASR model files are stored
    #[arg(long)]
    models_dir: Option<PathBuf>,
    /// Language code of the files (en, fr, zh, ...), or "auto" to detect with TinyLID
    #[arg(long)]
    language: Option<String>,
    /// Model pack name, for example en-ru-uk or fr-de (overrides the pack chosen from --language)
    #[arg(long)]
    pack: Option<String>,
    /// Default decoding beam width (1 is fastest, 4 is default)
    #[arg(long)]
    beam: Option<usize>,
    /// Number of files transcribed in parallel
    #[arg(long)]
    workers: Option<usize>,
    /// Threads TinyASR uses inside one file transcription (raise with --workers 1 for one long file)
    #[arg(long)]
    threads: Option<usize>,
    /// Default output directory (empty writes beside each source file)
    #[arg(long)]
    output_dir: Option<String>,
    /// Do not download missing model files
    #[arg(long)]
    no_download: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let root = std::fs::canonicalize(&cli.dir)
        .with_context(|| format!("opening directory {}", cli.dir.display()))?;
    if !root.is_dir() {
        bail!("{} is not a directory", root.display());
    }

    let models_dir = cli.models_dir.clone().unwrap_or_else(default_models_dir);
    let pack = match &cli.pack {
        Some(p) => p.clone(),
        None => {
            let lang = cli.language.as_deref().unwrap_or("en");
            let lang = if lang == "auto" { "en" } else { lang };
            pack_for_language(lang)
                .map(|s| s.to_string())
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "No TinyASR model pack known for language '{lang}'. Pass --pack with one of: {}",
                        crate::models::PACKS.join(", ")
                    )
                })?
        }
    };
    let prepared = ensure_models(&models_dir, &pack, !cli.no_download)?;

    let mut models = Models::load_file(&prepared.pack_path, &prepared.vad_path).map_err(|e| {
        anyhow::anyhow!("loading TinyASR models from {}: {e}", models_dir.display())
    })?;
    if let Some(para) = &prepared.para_path
        && let Err(e) = models.set_para_file(Some(para))
    {
        eprintln!(
            "Warning: could not load paragraph model {}: {e}",
            para.display()
        );
    }
    let languages: Vec<String> = models.langs().into_iter().map(|s| s.to_string()).collect();
    if languages.is_empty() {
        bail!("loaded TinyASR model has no languages");
    }

    let lid = match &prepared.lid_path {
        Some(path) => {
            let bytes =
                std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
            match tinyasr::lid::Model::from_bytes(&bytes) {
                Ok(mut model) => {
                    let vad_bytes = std::fs::read(&prepared.vad_path)
                        .with_context(|| format!("reading {}", prepared.vad_path.display()))?;
                    if let Err(e) = model.set_vad(&vad_bytes) {
                        eprintln!("Warning: could not attach VAD to TinyLID: {e}");
                    }
                    Some(Arc::new(model))
                }
                Err(e) => {
                    eprintln!("Warning: could not load TinyLID model: {e}");
                    None
                }
            }
        }
        None => None,
    };

    let language = match cli.language.as_deref() {
        Some("auto") => {
            if lid.is_some() {
                "auto".to_string()
            } else {
                eprintln!(
                    "Warning: --language auto requested but TinyLID is unavailable; using a fixed language"
                );
                pick_default_language(&languages)
            }
        }
        Some(lang) => match languages.iter().find(|l| l.eq_ignore_ascii_case(lang)) {
            Some(found) => found.clone(),
            None => bail!(
                "Language '{}' is not in model pack '{}' (available: {})",
                lang,
                pack,
                languages.join(", ")
            ),
        },
        None => pick_default_language(&languages),
    };
    let mut cfg = Config {
        workers: cli.workers.unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(2)
                .clamp(1, 32)
        }),
        threads: cli.threads.unwrap_or(1),
        beam: cli.beam.unwrap_or(4),
        output_dir: cli.output_dir.clone().unwrap_or_default(),
        language,
        ..Config::default()
    };
    cfg.validate(&languages, lid.is_some())
        .map_err(|e| anyhow::anyhow!(e))?;
    models.set_threads(cfg.threads);

    let model_paths = server::ModelPaths {
        pack_path: prepared.pack_path.clone(),
        vad_path: prepared.vad_path.clone(),
        para_path: prepared.para_path.clone(),
    };
    let files = scan::scan(&root);
    let info = server::ModelInfo {
        pack: prepared.pack.clone(),
        languages,
        lid: lid.is_some(),
        models_dir: models_dir.display().to_string(),
    };
    let summary_languages = info.languages.join(", ");
    let summary_workers = cfg.workers;
    let summary_threads = cfg.threads;
    let state = Arc::new(server::AppState {
        root: root.clone(),
        models: StdRwLock::new(Arc::new(models)),
        model_paths,
        lid,
        info,
        config: StdMutex::new(cfg),
        queue: StdMutex::new(server::Queue::default()),
        files: StdMutex::new(files),
        active: AtomicUsize::new(0),
    });

    let app = server::router(state);
    let addr: SocketAddr = ([127, 0, 0, 1], cli.port).into();
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding http://{addr}"))?;
    println!("TinyASR Batch listening on http://{addr}");
    println!("Directory: {}", root.display());
    println!("Model pack: {} ({})", prepared.pack, summary_languages);
    println!("Workers: {summary_workers} (threads per file: {summary_threads})");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

fn pick_default_language(languages: &[String]) -> String {
    languages
        .iter()
        .find(|l| l.eq_ignore_ascii_case("en"))
        .cloned()
        .unwrap_or_else(|| languages[0].clone())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}
