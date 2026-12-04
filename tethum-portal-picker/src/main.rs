//! tethum's screencast picker.
//!
//! Two roles in one binary:
//!
//! * `tethum-portal-picker --dialog` (the default) — the GTK dialog. Reads a
//!   [`selection::PickRequest`] as JSON on stdin, writes the chosen [`selection::Selection`] on
//!   stdout, exits non-zero if the user cancelled.
//! * `tethum-portal-picker --backend [--choose '<selection json>']` — the
//!   `org.freedesktop.impl.portal.ScreenCast` backend that `xdg-desktop-portal` calls. It spawns
//!   the dialog (or uses `--choose`) and drives tethum's `org.gnome.Mutter.ScreenCast` interface.

mod dialog;
mod mutter;
mod portal;
mod selection;
mod sources;

use anyhow::Context as _;
use selection::Selection;

const HELP: &str = "\
tethum-portal-picker — screencast picker for tethum

Usage:
  tethum-portal-picker [--dialog]              show the picker (selection JSON on stdout)
  tethum-portal-picker --backend [--choose S]  serve org.freedesktop.impl.portal.ScreenCast
                                               (--choose skips the dialog, S is a selection JSON)
  tethum-portal-picker --help
";

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        None | Some("--dialog") => dialog_mode(),
        Some("--backend") => {
            let mut choose = None;
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--choose" => {
                        let json = args.next().context("--choose needs a selection JSON")?;
                        choose =
                            Some(serde_json::from_str(&json).context("error parsing --choose")?);
                    }
                    other => anyhow::bail!("unknown argument for --backend: {other}"),
                }
            }
            backend_mode(choose)
        }
        Some("--help" | "-h") => {
            print!("{HELP}");
            Ok(())
        }
        Some(other) => anyhow::bail!("unknown argument: {other}\n\n{HELP}"),
    }
}

fn dialog_mode() -> anyhow::Result<()> {
    let request = selection::PickRequest::read(std::io::stdin().lock())?;
    let Some(choice) = dialog::run(request)? else {
        // Cancelled: no output, non-zero exit, which is what the backend checks.
        std::process::exit(1);
    };

    println!("{}", serde_json::to_string(&choice)?);
    Ok(())
}

fn backend_mode(choose: Option<Selection>) -> anyhow::Result<()> {
    let dialog = std::env::current_exe().context("error finding our own path")?;

    async_io::block_on(async move {
        let conn = zbus::Connection::session()
            .await
            .context("error connecting to the session bus")?;
        let portal = portal::ScreenCastPortal::new(conn.clone(), dialog, choose);
        portal.serve().await?;
        conn.request_name(portal::BUS_NAME)
            .await
            .context("error requesting the portal bus name")?;

        tracing::info!("serving {} on {}", portal::BUS_NAME, portal::OBJECT_PATH);

        // zbus drives its own connection (see its `internal_executor`); all we do is stay alive.
        futures_util::future::pending::<()>().await;
        Ok(())
    })
}
