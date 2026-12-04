//! The ScreenCast portal backend: what makes our picker dialog the one apps see.
//!
//! Implements `org.freedesktop.impl.portal.ScreenCast` — the *impl* side that `xdg-desktop-portal`
//! calls into — plus an `org.freedesktop.impl.portal.Session` object at the session path the
//! frontend picks. The impl methods answer inline (the frontend sets an unlimited timeout for
//! backend calls), which is also how GNOME's portal shows its picker: `Start` returns only after
//! the user has chosen.
//!
//! The source of truth for a stream is tethum's `org.gnome.Mutter.ScreenCast` interface, exactly
//! like in GNOME's portal: this backend only picks *what* to record, then forwards the PipeWire
//! node id it gets back.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;

use anyhow::Context as _;
use parking_lot::Mutex;
use zbus::object_server::{ObjectServer, SignalEmitter};
use zbus::zvariant::{OwnedObjectPath, Value};
use zbus::{interface, Connection};

use crate::mutter::MutterCast;
use crate::selection::{PickRequest, Selection};
use crate::sources;

/// Source type bits from the portal protocol.
const TYPE_MONITOR: u32 = 1;
const TYPE_WINDOW: u32 = 2;
const TYPE_VIRTUAL: u32 = 4;
/// Everything a client can ask for.
const ALL_TYPES: u32 = TYPE_MONITOR | TYPE_WINDOW | TYPE_VIRTUAL;

pub const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.tethum";
pub const OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";

/// The backend. Cheap to clone; all state lives behind the `Arc`.
#[derive(Clone)]
pub struct ScreenCastPortal {
    inner: Arc<Inner>,
}

struct Inner {
    conn: Connection,
    /// Path of the dialog binary (this executable, run with `--dialog`).
    dialog: PathBuf,
    /// Scripted selection, used instead of the dialog when set.
    choose: Option<Selection>,
    sessions: Mutex<HashMap<OwnedObjectPath, SessionState>>,
}

/// One screencast session, from `CreateSession` to `Close`.
#[derive(Clone)]
struct SessionState {
    inner: Arc<SessionInner>,
}

struct SessionInner {
    /// `types` from `SelectSources`, kept for the dialog's tab availability.
    types: Mutex<u32>,
    /// The compositor's session object; created on `Start`.
    mutter: Mutex<Option<MutterCast>>,
}

impl ScreenCastPortal {
    pub fn new(conn: Connection, dialog: PathBuf, choose: Option<Selection>) -> Self {
        let inner = Arc::new(Inner {
            conn,
            dialog,
            choose,
            sessions: Mutex::new(HashMap::new()),
        });
        Self { inner }
    }

    /// Registers the portal objects; the connection then serves them until it drops.
    pub async fn serve(&self) -> anyhow::Result<()> {
        self.inner
            .conn
            .object_server()
            .at(OBJECT_PATH, self.clone())
            .await
            .context("error exporting the ScreenCast interface")?;
        Ok(())
    }

    fn session(&self, path: &OwnedObjectPath) -> Option<SessionState> {
        self.inner.sessions.lock().get(path).cloned()
    }

    /// Asks the user what to share, by running the dialog (or using the scripted choice).
    async fn pick(&self, session: &SessionState) -> anyhow::Result<Option<Selection>> {
        if let Some(choice) = &self.inner.choose {
            return Ok(Some(choice.clone()));
        }

        let request = PickRequest {
            types: session.types(),
            monitors: sources::monitors(&self.inner.conn)
                .await
                .unwrap_or_default(),
            windows: sources::windows(&self.inner.conn).await.unwrap_or_default(),
            ..Default::default()
        };
        let request = serde_json::to_vec(&request).context("error encoding the picker request")?;

        // The dialog is a GTK app: run it on its own thread so the portal keeps serving calls.
        let dialog = self.inner.dialog.clone();
        let (sender, receiver) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let result = run_dialog(&dialog, &request);
            let _ = sender.send_blocking(result);
        });
        let output = receiver
            .recv()
            .await
            .context("the picker thread went away")??;

        if !output.status.success() {
            // Cancelled, or the dialog failed; either way there is nothing to share.
            return Ok(None);
        }

        let selection =
            serde_json::from_slice(&output.stdout).context("error reading the picker's choice")?;
        Ok(Some(selection))
    }

    /// The compositor session for this portal session, created on first use.
    async fn mutter(&self, session: &SessionState) -> anyhow::Result<MutterCast> {
        if let Some(mutter) = session.inner.mutter.lock().clone() {
            return Ok(mutter);
        }

        let mutter = MutterCast::new(&self.inner.conn).await?;
        *session.inner.mutter.lock() = Some(mutter.clone());
        Ok(mutter)
    }

    /// Starts a stream for `selection` on the compositor and waits for its PipeWire node.
    async fn start_stream(
        &self,
        session: &SessionState,
        selection: &Selection,
    ) -> anyhow::Result<(u32, u32, crate::mutter::Stream)> {
        let mutter = self.mutter(session).await?;
        let mutter = &mutter;

        let (stream_path, source_type) = match selection {
            Selection::Box {
                resolution,
                frame_rate,
            } => (
                mutter
                    .record_virtual(Some(*resolution), Some(*frame_rate))
                    .await?,
                TYPE_VIRTUAL,
            ),
            Selection::Monitor { connector } => {
                (mutter.record_monitor(connector).await?, TYPE_MONITOR)
            }
            Selection::Window { id } => (mutter.record_window(*id).await?, TYPE_WINDOW),
        };

        // Subscribe before starting: the compositor adds the node while Start runs, so a
        // subscription made afterwards would miss `PipeWireStreamAdded`.
        let proxy = MutterCast::stream_proxy(&self.inner.conn, &stream_path).await?;
        mutter.start().await?;
        let stream = MutterCast::wait_for_stream(&proxy).await?;
        Ok((source_type, stream.node_id, stream))
    }
}

/// Runs the dialog process, feeding it the request and reading back the choice.
fn run_dialog(dialog: &PathBuf, request: &[u8]) -> anyhow::Result<std::process::Output> {
    let mut child = std::process::Command::new(dialog)
        .arg("--dialog")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .with_context(|| format!("error launching {}", dialog.display()))?;

    let mut stdin = child.stdin.take().expect("stdin was piped");
    stdin
        .write_all(request)
        .context("error sending the picker request")?;
    drop(stdin);

    child
        .wait_with_output()
        .context("error waiting for the picker")
}

impl SessionState {
    fn new(types: u32) -> Self {
        Self {
            inner: Arc::new(SessionInner {
                types: Mutex::new(types),
                mutter: Mutex::new(None),
            }),
        }
    }

    fn types(&self) -> u32 {
        *self.inner.types.lock()
    }

    /// Stops the compositor's side of this session.
    async fn stop(&self) {
        let mutter = self.inner.mutter.lock().take();
        if let Some(mutter) = mutter {
            if let Err(err) = mutter.stop().await {
                tracing::warn!("error stopping the compositor's screencast session: {err:?}");
            }
        }
    }
}

#[interface(name = "org.freedesktop.impl.portal.Session")]
impl SessionState {
    async fn close(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(signal_context)] ctxt: SignalEmitter<'_>,
    ) {
        self.stop().await;

        let path = OwnedObjectPath::from(ctxt.path().to_owned());
        let _ = SessionState::closed(&ctxt).await;
        let _ = server.remove::<SessionState, _>(&path).await;
    }

    #[zbus(signal)]
    async fn closed(ctxt: &SignalEmitter<'_>) -> zbus::Result<()>;
}

#[interface(name = "org.freedesktop.impl.portal.ScreenCast")]
impl ScreenCastPortal {
    /// Creates the session object at the path the frontend picked; it expects to find us there.
    async fn create_session(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        _handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        _app_id: &str,
        _options: HashMap<String, Value<'_>>,
    ) -> (u32, HashMap<String, Value<'_>>) {
        let session = SessionState::new(ALL_TYPES);

        if server.at(&session_handle, session.clone()).await.is_err() {
            return (2, HashMap::new());
        }
        self.inner
            .sessions
            .lock()
            .insert(session_handle.clone(), session);

        tracing::info!(session = %session_handle, "screencast session created");
        (0, HashMap::new())
    }

    /// Records what the client asked for; the picker itself is shown on `Start`, like GNOME's.
    async fn select_sources(
        &self,
        _handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        _app_id: &str,
        options: HashMap<String, Value<'_>>,
    ) -> (u32, HashMap<String, Value<'_>>) {
        let Some(session) = self.session(&session_handle) else {
            return (2, HashMap::new());
        };

        if let Some(types) = options
            .get("types")
            .and_then(|value| value.downcast_ref::<u32>().ok())
        {
            *session.inner.types.lock() = types;
        }

        (0, HashMap::new())
    }

    /// Shows the picker, starts the stream it chose, and reports the PipeWire node to the client.
    async fn start(
        &self,
        _handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        _app_id: &str,
        _parent_window: &str,
        _options: HashMap<String, Value<'_>>,
    ) -> (u32, HashMap<String, Value<'_>>) {
        let Some(session) = self.session(&session_handle) else {
            return (2, HashMap::new());
        };

        let selection = match self.pick(&session).await {
            Ok(Some(selection)) => selection,
            // Cancelled by the user.
            Ok(None) => return (1, HashMap::new()),
            Err(err) => {
                tracing::warn!("error picking a screencast source: {err:?}");
                return (2, HashMap::new());
            }
        };
        tracing::info!(?selection, "screencast source picked");

        let (source_type, node_id, stream) = match self.start_stream(&session, &selection).await {
            Ok(streams) => streams,
            Err(err) => {
                tracing::warn!("error starting the screencast: {err:?}");
                return (2, HashMap::new());
            }
        };

        let mut properties: HashMap<String, Value<'_>> = HashMap::new();
        properties.insert("id".to_owned(), Value::from("0"));
        properties.insert("source_type".to_owned(), Value::from(source_type));
        properties.insert("position".to_owned(), Value::from(stream.position));
        properties.insert("size".to_owned(), Value::from(stream.size));

        let mut results: HashMap<String, Value<'_>> = HashMap::new();
        results.insert(
            "streams".to_owned(),
            Value::from(vec![(node_id, properties)]),
        );

        tracing::info!(node_id, ?selection, "screencast stream started");
        (0, results)
    }

    #[zbus(property)]
    async fn available_source_types(&self) -> u32 {
        ALL_TYPES
    }

    #[zbus(property)]
    async fn available_cursor_modes(&self) -> u32 {
        1 | 2 | 4
    }

    #[zbus(property)]
    async fn version(&self) -> u32 {
        2
    }
}
