mod api;
mod app;
mod backup;
mod cli;
mod config;
mod crypto;
mod db;
mod deploy;
mod docker;
mod engines;
mod git;
mod github_app;
mod jobs;
mod mcp;
mod models;
mod monitor;
mod notify;
mod proxy;
mod s3;
mod servers;
mod tasks;
mod templates;
mod totp;
mod ui;
mod update;
mod usage;
mod util;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::net::SocketAddr;

/// Self-hosted deployment platform: push code, get a URL, own the server.
#[derive(Parser)]
#[command(name = "hosty", version = update::VERSION)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the control plane
    Server(config::Config),
    /// Print the link for creating the first administrator (on the server)
    SetupUrl(config::Config),
    /// Set a new password for a user (on the server)
    ResetPassword {
        email: String,
        #[command(flatten)]
        config: config::Config,
    },
    #[command(flatten)]
    Client(cli::Command),
}

fn main() -> Result<()> {
    let args = Args::parse();
    let filter = tracing_subscriber::EnvFilter::try_from_env("HOSTY_LOG")
        .unwrap_or_else(|_| "info,hyper=warn,reqwest=warn".into());
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_writer(std::io::stderr)
        .init();
    // Hosty mostly waits for Docker; two workers keep it responsive without a stack per core.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(8)
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        match args.command {
            Command::Server(cfg) => serve(cfg).await,
            Command::SetupUrl(cfg) => {
                println!(
                    "{}",
                    setup_url(&app::App::open(cfg)?)?.context("Hosty is already set up")?
                );
                Ok(())
            }
            Command::ResetPassword { email, config } => reset_password(config, &email),
            Command::Client(cmd) => cli::run(cmd).await,
        }
    });
    if let Err(e) = result {
        eprintln!("Error: {e:#}");
        std::process::exit(1);
    }
    Ok(())
}

fn setup_url(ctx: &app::Ctx) -> Result<Option<String>> {
    if ctx.db.scalar::<i64>("SELECT 1 FROM users", [])?.is_some() {
        return Ok(None);
    }
    let token = match ctx.db.setting("setup_token") {
        Some(t) => t,
        None => {
            let t = util::random(32);
            ctx.db.set_setting("setup_token", &t)?;
            t
        }
    };
    Ok(Some(format!("{}/setup?token={token}", ctx.dashboard_url())))
}

fn reset_password(cfg: config::Config, email: &str) -> Result<()> {
    let ctx = app::App::open(cfg)?;
    let password = util::random(16);
    let hash = crypto::hash_password(&password)?;
    if ctx.db.exec(
        "UPDATE users SET password_hash=?2, totp_enc=NULL, recovery_codes='[]' WHERE email=?1",
        [email, &hash],
    )? == 0
    {
        anyhow::bail!("There is no user with the email address {email}");
    }
    ctx.db.exec(
        "DELETE FROM sessions WHERE user_id=(SELECT id FROM users WHERE email=?1)",
        [email],
    )?;
    println!("New password for {email}: {password}\nTwo-factor sign-in is off for this account until you set it up again.");
    Ok(())
}

async fn serve(cfg: config::Config) -> Result<()> {
    let ctx = app::App::open(cfg)?;
    ctx.write_registry_auth()?;
    let listener = tokio::net::TcpListener::bind(ctx.cfg.listen)
        .await
        .with_context(|| format!("listening on {}", ctx.cfg.listen))?;
    let local = servers::register_local(&ctx)?;
    if let Some(host) = ctx.cfg.public_host.as_ref().filter(|h| **h != local.host) {
        ctx.db
            .exec("UPDATE servers SET host=?2 WHERE id=?1", [&local.id, host])?;
    }
    if let Some(url) = setup_url(&ctx)? {
        tracing::info!("finish the setup at {url}");
    }
    jobs::recover(&ctx)?;
    tasks::recover(&ctx)?;
    for server in ctx
        .db
        .all::<models::Server>("SELECT * FROM servers WHERE is_local=0", [])?
    {
        ctx.tunnels.open(&ctx, &server);
    }
    let worker = tokio::spawn(jobs::worker(ctx.clone(), jobs::Lane::Work));
    let mail = tokio::spawn(jobs::worker(ctx.clone(), jobs::Lane::Notify));
    let monitor = tokio::spawn(monitor::run(ctx.clone()));
    tracing::info!("listening on http://{}", ctx.cfg.listen);

    let shutdown = ctx.shutdown.clone();
    tokio::spawn(async move {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("signal handler");
        tokio::select! {
            _ = term.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
        shutdown.cancel();
    });
    let app = api::router(ctx.clone()).into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, app)
        .with_graceful_shutdown(ctx.shutdown.clone().cancelled_owned())
        .await?;
    // Applications keep running; interrupted jobs resume on the next start.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(worker, mail, monitor)
    })
    .await;
    Ok(())
}
