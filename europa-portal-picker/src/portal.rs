//! The ScreenCast portal backend: what makes our picker dialog the one apps see.
//!
//! Implements `org.freedesktop.impl.portal.ScreenCast` (the *impl* side that
//! `xdg-desktop-portal` calls into), plus the per-session `org.freedesktop.impl.portal.Session`
//! and per-call `org.freedesktop.impl.portal.Request` objects those calls hand back.
//!
//! The source of truth for a stream is europa's `org.gnome.Mutter.ScreenCast` interface, exactly
//! like in GNOME's portal: this backend only picks *what* to record, then forwards the PipeWire
//! node id it gets back.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, Context as _};
use parking_lot::Mutex;
use zbus::object_server::{ObjectServer, SignalEmitter};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, Value};
use zbus::{interface, Connection};

use crate::mutter::MutterCast;
use crate::selection::{PickRequest, Selection};
use crate::sources;

/// Source type bits from the portal protocol.
const TYPE_MONITOR: u32 = 1;
const TYPE_WINDOW: u32 = 2;
const TYPE_VIRTUAL: u32 = 4;

pub const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.europa";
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
    next_session: AtomicU64,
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
            next_session: AtomicU64::new(1),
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

    /// Asks the user what to share, by running the dialog (or using the scripted choice).
    async fn pick(&self, session: &SessionState) -> anyhow::Result<Option<Selection>> {
        if let Some(choice) = &self.inner.choose {
            return Ok(Some(choice.clone()));
        }

        let types = session.types();
        let request = PickRequest {
            types,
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

/// Replies to a request call by emitting `Response` on its request object and dropping it.
async fn respond(
    server: &ObjectServer,
    request: &OwnedObjectPath,
    response: u32,
    results: HashMap<String, Value<'_>>,
) -> anyhow::Result<()> {
    let iface = server
        .interface::<_, Request>(request)
        .await
        .context("request object vanished before responding")?;
    Request::response(iface.signal_emitter(), response, results).await?;
    server.remove::<Request, _>(request).await?;
    Ok(())
}

/// Creates the request object for a call and returns its path.
async fn new_request(
    server: &ObjectServer,
    sender: &str,
    options: &HashMap<String, Value<'_>>,
) -> anyhow::Result<OwnedObjectPath> {
    let token = options
        .get("handle_token")
        .and_then(|value| value.downcast_ref::<&str>().ok())
        .ok_or_else(|| anyhow!("missing handle_token"))?;

    let path = OwnedObjectPath::try_from(format!(
        "/org/freedesktop/portal/desktop/request/{}/{}",
        sanitize(sender),
        sanitize(token)
    ))?;

    server
        .at(&path, Request)
        .await
        .context("error exporting the request object")?;
    Ok(path)
}

fn sanitize(name: &str) -> String {
    name.replace([':', '.'], "_")
}

/// The impl-side request object: the frontend waits for `Response` here.
struct Request;

#[interface(name = "org.freedesktop.impl.portal.Request")]
impl Request {
    /// The caller (or the user) cancelled the call.
    async fn close(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(signal_context)] ctxt: SignalEmitter<'_>,
    ) {
        let path = OwnedObjectPath::from(ctxt.path().to_owned());
        let _ = server.remove::<Request, _>(&path).await;
    }

    #[zbus(signal)]
    async fn response(
        ctxt: &SignalEmitter<'_>,
        response: u32,
        results: HashMap<String, Value<'_>>,
    ) -> zbus::Result<()>;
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

impl SessionState {}

#[interface(name = "org.freedesktop.impl.portal.ScreenCast")]
impl ScreenCastPortal {
    async fn create_session(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(header)] header: zbus::message::Header<'_>,
        options: HashMap<String, Value<'_>>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let sender = header
            .sender()
            .map(|sender| sender.to_string())
            .unwrap_or_default();
        let request = new_request(server, &sender, &options)
            .await
            .map_err(to_fdo)?;

        let token = options
            .get("session_handle_token")
            .and_then(|value| value.downcast_ref::<&str>().ok())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                self.inner
                    .next_session
                    .fetch_add(1, Ordering::SeqCst)
                    .to_string()
            });
        let path = OwnedObjectPath::try_from(format!(
            "/org/freedesktop/portal/desktop/session/{}/{}",
            sanitize(&sender),
            sanitize(&token)
        ))
        .map_err(to_fdo)?;

        let session = SessionState::new(TYPE_MONITOR | TYPE_WINDOW | TYPE_VIRTUAL);
        server.at(&path, session.clone()).await.map_err(to_fdo)?;
        self.inner.sessions.lock().insert(path.clone(), session);

        let mut results = HashMap::new();
        results.insert(
            "session_handle".to_owned(),
            Value::from(ObjectPath::from_str_unchecked(path.as_str())),
        );
        respond(server, &request, 0, results)
            .await
            .map_err(to_fdo)?;

        Ok(request)
    }

    async fn select_sources(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(header)] header: zbus::message::Header<'_>,
        session_handle: OwnedObjectPath,
        options: HashMap<String, Value<'_>>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
        let request = new_request(server, &sender, &options)
            .await
            .map_err(to_fdo)?;

        let session = self
            .session(&session_handle)
            .ok_or_else(|| zbus::fdo::Error::Failed("no such session".to_owned()))?;
        if let Some(types) = options
            .get("types")
            .and_then(|value| value.downcast_ref::<u32>().ok())
        {
            *session.inner.types.lock() = types;
        }

        // The picker is shown on Start (like GNOME's portal does), so nothing to ask yet.
        respond(server, &request, 0, HashMap::new())
            .await
            .map_err(to_fdo)?;

        Ok(request)
    }

    async fn start(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(header)] header: zbus::message::Header<'_>,
        session_handle: OwnedObjectPath,
        _parent_window: &str,
        options: HashMap<String, Value<'_>>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
        let request = new_request(server, &sender, &options)
            .await
            .map_err(to_fdo)?;

        let session = self
            .session(&session_handle)
            .ok_or_else(|| zbus::fdo::Error::Failed("no such session".to_owned()))?;

        let selection = match self.pick(&session).await {
            Ok(Some(selection)) => selection,
            Ok(None) => {
                respond(server, &request, 1, HashMap::new())
                    .await
                    .map_err(to_fdo)?;
                return Ok(request);
            }
            Err(err) => {
                tracing::warn!("error picking a screencast source: {err:?}");
                respond(server, &request, 2, HashMap::new())
                    .await
                    .map_err(to_fdo)?;
                return Ok(request);
            }
        };

        let (source_type, node_id, stream) = match self.start_stream(&session, &selection).await {
            Ok(streams) => streams,
            Err(err) => {
                tracing::warn!("error starting the screencast: {err:?}");
                respond(server, &request, 2, HashMap::new())
                    .await
                    .map_err(to_fdo)?;
                return Ok(request);
            }
        };

        let mut properties: HashMap<String, Value<'_>> = HashMap::new();
        properties.insert("id".to_owned(), Value::from("0"));
        properties.insert("source_type".to_owned(), Value::from(source_type));
        properties.insert("position".to_owned(), Value::from(stream.position));
        properties.insert("size".to_owned(), Value::from(stream.size));

        let streams = Value::from(vec![(node_id, properties)]);
        let mut results = HashMap::new();
        results.insert("streams".to_owned(), streams);

        respond(server, &request, 0, results)
            .await
            .map_err(to_fdo)?;

        Ok(request)
    }

    #[zbus(property)]
    async fn available_source_types(&self) -> u32 {
        TYPE_MONITOR | TYPE_WINDOW | TYPE_VIRTUAL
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

impl ScreenCastPortal {
    fn session(&self, path: &OwnedObjectPath) -> Option<SessionState> {
        self.inner.sessions.lock().get(path).cloned()
    }
}

// Small adapter so the async helpers can be used from zbus methods that expect fdo errors.
fn to_fdo(err: impl std::fmt::Debug) -> zbus::fdo::Error {
    zbus::fdo::Error::Failed(format!("{err:?}"))
}
