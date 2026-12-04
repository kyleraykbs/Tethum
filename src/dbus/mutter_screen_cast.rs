use std::collections::HashMap;
use std::mem;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use parking_lot::Mutex;

use serde::Deserialize;
use zbus::object_server::{InterfaceRef, SignalEmitter};
use zbus::zvariant::{DeserializeDict, OwnedObjectPath, SerializeDict, Type, Value};
use zbus::{fdo, interface, ObjectServer};

use super::{request_name, Start};
use crate::backend::IpcOutputMap;
use crate::screencasting::{clamp_cast_resolution, CAST_RESOLUTION};
use crate::utils::{CastSessionId, CastStreamId};

#[derive(Clone)]
pub struct ScreenCast {
    ipc_outputs: Arc<StdMutex<IpcOutputMap>>,
    to_tethum: calloop::channel::Sender<ScreenCastToTethum>,
    #[allow(clippy::type_complexity)]
    sessions: Arc<Mutex<Vec<(Session, InterfaceRef<Session>)>>>,
}

#[derive(Clone)]
pub struct Session {
    id: CastSessionId,
    ipc_outputs: Arc<StdMutex<IpcOutputMap>>,
    to_tethum: calloop::channel::Sender<ScreenCastToTethum>,
    #[allow(clippy::type_complexity)]
    streams: Arc<Mutex<Vec<(Stream, InterfaceRef<Stream>)>>>,
    stopped: Arc<AtomicBool>,
}

#[derive(Debug, Default, Deserialize, Type, Clone, Copy, PartialEq, Eq)]
pub enum CursorMode {
    #[default]
    Hidden = 0,
    Embedded = 1,
    Metadata = 2,
}

#[derive(Debug, DeserializeDict, Type)]
#[zvariant(signature = "dict")]
struct RecordMonitorProperties {
    #[zvariant(rename = "cursor-mode")]
    cursor_mode: Option<CursorMode>,
    #[zvariant(rename = "is-recording")]
    _is_recording: Option<bool>,
}

#[derive(Debug, DeserializeDict, Type)]
#[zvariant(signature = "dict")]
struct RecordWindowProperties {
    #[zvariant(rename = "window-id")]
    window_id: u64,
    #[zvariant(rename = "cursor-mode")]
    cursor_mode: Option<CursorMode>,
    #[zvariant(rename = "is-recording")]
    _is_recording: Option<bool>,
}

#[derive(Debug, DeserializeDict, Type)]
#[zvariant(signature = "dict")]
struct RecordVirtualProperties {
    /// Requested stream resolution; defaults to `CAST_RESOLUTION` when unset.
    ///
    /// An extension over mutter's own properties (which only carry cursor-mode/is-recording): the
    /// virtual monitor's size is what the consumer gets, and a box cast streams at exactly this
    /// resolution regardless of its rect.
    size: Option<(i32, i32)>,
    /// Requested frame rate; defaults to the active monitor's refresh when unset.
    #[zvariant(rename = "frame-rate")]
    frame_rate: Option<u32>,
    #[zvariant(rename = "cursor-mode")]
    cursor_mode: Option<CursorMode>,
    #[zvariant(rename = "is-recording")]
    _is_recording: Option<bool>,
}

#[derive(Clone)]
pub struct Stream {
    id: CastStreamId,
    session_id: CastSessionId,
    target: StreamTarget,
    cursor_mode: CursorMode,
    was_started: Arc<AtomicBool>,
    to_tethum: calloop::channel::Sender<ScreenCastToTethum>,
}

#[derive(Clone)]
enum StreamTarget {
    // FIXME: update on scale changes and whatnot.
    Output(tethum_ipc::Output),
    Window { id: u64 },
    Virtual {
        size: Option<(i32, i32)>,
        frame_rate: Option<u32>,
    },
}

#[derive(Debug, Clone)]
pub enum StreamTargetId {
    Output { name: String },
    Window { id: u64 },
    Virtual {
        size: Option<(i32, i32)>,
        frame_rate: Option<u32>,
    },
}

#[derive(Debug, SerializeDict, Type, Value)]
#[zvariant(signature = "dict")]
struct StreamParameters {
    /// Position of the stream in logical coordinates.
    position: (i32, i32),
    /// Size of the stream in logical coordinates.
    size: (i32, i32),
}

pub enum ScreenCastToTethum {
    StartCast {
        session_id: CastSessionId,
        stream_id: CastStreamId,
        target: StreamTargetId,
        cursor_mode: CursorMode,
        signal_ctx: SignalEmitter<'static>,
    },
    StopCast {
        session_id: CastSessionId,
    },
}

#[interface(name = "org.gnome.Mutter.ScreenCast")]
impl ScreenCast {
    async fn create_session(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        properties: HashMap<&str, Value<'_>>,
    ) -> fdo::Result<OwnedObjectPath> {
        if properties.contains_key("remote-desktop-session-id") {
            return Err(fdo::Error::Failed(
                "there are no remote desktop sessions".to_owned(),
            ));
        }

        let session_id = CastSessionId::next();
        let path = format!("/org/gnome/Mutter/ScreenCast/Session/u{}", session_id.get());
        let path = OwnedObjectPath::try_from(path).unwrap();

        let session = Session::new(session_id, self.ipc_outputs.clone(), self.to_tethum.clone());
        match server.at(&path, session.clone()).await {
            Ok(true) => {
                let iface = server.interface(&path).await.unwrap();
                self.sessions.lock().push((session, iface));
            }
            Ok(false) => return Err(fdo::Error::Failed("session path already exists".to_owned())),
            Err(err) => {
                return Err(fdo::Error::Failed(format!(
                    "error creating session object: {err:?}"
                )))
            }
        }

        Ok(path)
    }

    #[zbus(property)]
    async fn version(&self) -> i32 {
        4
    }
}

#[interface(name = "org.gnome.Mutter.ScreenCast.Session")]
impl Session {
    async fn start(&self) {
        debug!("start");

        for (stream, iface) in &*self.streams.lock() {
            stream.start(iface.signal_emitter().clone());
        }
    }

    pub async fn stop(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(signal_context)] ctxt: SignalEmitter<'_>,
    ) {
        debug!("stop");

        if self.stopped.swap(true, Ordering::SeqCst) {
            // Already stopped.
            return;
        }

        Session::closed(&ctxt).await.unwrap();

        if let Err(err) = self.to_tethum.send(ScreenCastToTethum::StopCast {
            session_id: self.id,
        }) {
            warn!("error sending StopCast to tethum: {err:?}");
        }

        let streams = mem::take(&mut *self.streams.lock());
        for (_, iface) in streams.iter() {
            server
                .remove::<Stream, _>(iface.signal_emitter().path())
                .await
                .unwrap();
        }

        server.remove::<Session, _>(ctxt.path()).await.unwrap();
    }

    async fn record_monitor(
        &mut self,
        #[zbus(object_server)] server: &ObjectServer,
        connector: &str,
        properties: RecordMonitorProperties,
    ) -> fdo::Result<OwnedObjectPath> {
        debug!(connector, ?properties, "record_monitor");

        let output = {
            let ipc_outputs = self.ipc_outputs.lock().unwrap();
            ipc_outputs.values().find(|o| o.name == connector).cloned()
        };
        let Some(output) = output else {
            return Err(fdo::Error::Failed("no such monitor".to_owned()));
        };

        if output.logical.is_none() {
            return Err(fdo::Error::Failed("monitor is disabled".to_owned()));
        }

        self.add_stream(server, StreamTarget::Output(output), properties.cursor_mode)
            .await
    }

    async fn record_window(
        &mut self,
        #[zbus(object_server)] server: &ObjectServer,
        properties: RecordWindowProperties,
    ) -> fdo::Result<OwnedObjectPath> {
        debug!(?properties, "record_window");

        self.add_stream(
            server,
            StreamTarget::Window {
                id: properties.window_id,
            },
            properties.cursor_mode,
        )
        .await
    }

    /// Records a virtual source: in tethum, a box on the ocean streamed at the requested size.
    ///
    /// Mutter creates a virtual monitor here; we instead create a cast box and stream exactly the
    /// requested resolution (`size`), fitting the box's rect into it. `size` and `frame-rate` are
    /// tethum extensions to mutter's property set — unset means `CAST_RESOLUTION` and the active
    /// monitor's refresh.
    async fn record_virtual(
        &mut self,
        #[zbus(object_server)] server: &ObjectServer,
        properties: RecordVirtualProperties,
    ) -> fdo::Result<OwnedObjectPath> {
        debug!(?properties, "record_virtual");

        self.add_stream(
            server,
            StreamTarget::Virtual {
                size: properties.size,
                frame_rate: properties.frame_rate,
            },
            properties.cursor_mode,
        )
        .await
    }

    #[zbus(signal)]
    async fn closed(ctxt: &SignalEmitter<'_>) -> zbus::Result<()>;
}

#[interface(name = "org.gnome.Mutter.ScreenCast.Stream")]
impl Stream {
    #[zbus(signal)]
    pub async fn pipe_wire_stream_added(ctxt: &SignalEmitter<'_>, node_id: u32)
        -> zbus::Result<()>;

    #[zbus(property)]
    async fn parameters(&self) -> StreamParameters {
        match &self.target {
            StreamTarget::Output(output) => {
                let logical = output.logical.as_ref().unwrap();
                StreamParameters {
                    position: (logical.x, logical.y),
                    size: (logical.width as i32, logical.height as i32),
                }
            }
            StreamTarget::Window { .. } => {
                // Does any consumer need this?
                StreamParameters {
                    position: (0, 0),
                    size: (1, 1),
                }
            }
            StreamTarget::Virtual { size, .. } => {
                // A virtual source in tethum is a box; the consumer gets exactly the size that was
                // asked for (mutter would create a virtual monitor instead).
                let (width, height) = size.unwrap_or(CAST_RESOLUTION);
                let size = clamp_cast_resolution(width, height);
                StreamParameters {
                    position: (0, 0),
                    size: (size.w, size.h),
                }
            }
        }
    }
}

impl ScreenCast {
    pub fn new(
        ipc_outputs: Arc<StdMutex<IpcOutputMap>>,
        to_tethum: calloop::channel::Sender<ScreenCastToTethum>,
    ) -> Self {
        Self {
            ipc_outputs,
            to_tethum,
            sessions: Arc::new(Mutex::new(vec![])),
        }
    }
}

impl Start for ScreenCast {
    fn start(self, monitor: bool) -> anyhow::Result<zbus::blocking::Connection> {
        let conn = zbus::blocking::Connection::session()?;
        conn.object_server()
            .at("/org/gnome/Mutter/ScreenCast", self)?;
        request_name(&conn, "org.gnome.Mutter.ScreenCast", monitor)?;

        Ok(conn)
    }
}

impl Session {
    pub fn new(
        id: CastSessionId,
        ipc_outputs: Arc<StdMutex<IpcOutputMap>>,
        to_tethum: calloop::channel::Sender<ScreenCastToTethum>,
    ) -> Self {
        Self {
            id,
            ipc_outputs,
            streams: Arc::new(Mutex::new(vec![])),
            to_tethum,
            stopped: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Registers a stream object for this session, returning its path.
    async fn add_stream(
        &mut self,
        server: &ObjectServer,
        target: StreamTarget,
        cursor_mode: Option<CursorMode>,
    ) -> fdo::Result<OwnedObjectPath> {
        let stream_id = CastStreamId::next();
        let path = format!("/org/gnome/Mutter/ScreenCast/Stream/u{}", stream_id.get());
        let path = OwnedObjectPath::try_from(path).unwrap();

        let stream = Stream::new(
            stream_id,
            self.id,
            target,
            cursor_mode.unwrap_or_default(),
            self.to_tethum.clone(),
        );

        match server.at(&path, stream.clone()).await {
            Ok(true) => {
                let iface = server.interface(&path).await.unwrap();
                self.streams.lock().push((stream, iface));
            }
            Ok(false) => return Err(fdo::Error::Failed("stream path already exists".to_owned())),
            Err(err) => {
                return Err(fdo::Error::Failed(format!(
                    "error creating stream object: {err:?}"
                )))
            }
        }

        Ok(path)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.to_tethum.send(ScreenCastToTethum::StopCast {
            session_id: self.id,
        });
    }
}

impl Stream {
    fn new(
        id: CastStreamId,
        session_id: CastSessionId,
        target: StreamTarget,
        cursor_mode: CursorMode,
        to_tethum: calloop::channel::Sender<ScreenCastToTethum>,
    ) -> Self {
        Self {
            id,
            session_id,
            target,
            cursor_mode,
            was_started: Arc::new(AtomicBool::new(false)),
            to_tethum,
        }
    }

    fn start(&self, ctxt: SignalEmitter<'static>) {
        if self.was_started.load(Ordering::SeqCst) {
            return;
        }

        let msg = ScreenCastToTethum::StartCast {
            session_id: self.session_id,
            stream_id: self.id,
            target: self.target.make_id(),
            cursor_mode: self.cursor_mode,
            signal_ctx: ctxt,
        };

        if let Err(err) = self.to_tethum.send(msg) {
            warn!("error sending StartCast to tethum: {err:?}");
        }
    }
}

impl StreamTarget {
    fn make_id(&self) -> StreamTargetId {
        match self {
            StreamTarget::Output(output) => StreamTargetId::Output {
                name: output.name.clone(),
            },
            StreamTarget::Window { id } => StreamTargetId::Window { id: *id },
            StreamTarget::Virtual { size, frame_rate } => StreamTargetId::Virtual {
                size: *size,
                frame_rate: *frame_rate,
            },
        }
    }
}
