//! Client for tethum's `org.gnome.Mutter.ScreenCast` interface (the same one GNOME's portal uses).
//!
//! The portal backend never talks to PipeWire itself: it asks the compositor for a stream, and gets
//! back a PipeWire node id (via the `PipeWireStreamAdded` signal) plus the stream's `Parameters`.

use anyhow::Context as _;
use futures_util::StreamExt as _;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, Proxy};

/// A stream the compositor created, ready to hand to the portal client.
#[derive(Debug, Clone)]
pub struct Stream {
    pub node_id: u32,
    pub position: (i32, i32),
    pub size: (i32, i32),
}

/// A screencast session on the compositor side.
#[derive(Clone)]
pub struct MutterCast {
    conn: Connection,
    path: OwnedObjectPath,
}

impl MutterCast {
    /// Creates a session object on the compositor.
    pub async fn new(conn: &Connection) -> anyhow::Result<Self> {
        let properties: std::collections::HashMap<&str, Value<'_>> = Default::default();
        let path: OwnedObjectPath = conn
            .call_method(
                Some("org.gnome.Mutter.ScreenCast"),
                "/org/gnome/Mutter/ScreenCast",
                Some("org.gnome.Mutter.ScreenCast"),
                "CreateSession",
                &(properties,),
            )
            .await
            .context("error creating the screen cast session")?
            .body()
            .deserialize()
            .context("error reading the session path")?;

        Ok(Self {
            conn: conn.clone(),
            path,
        })
    }

    /// Records a virtual source: in tethum this is a box streamed at `size` and `frame_rate`.
    ///
    /// Falls back to the compositor's defaults when either is `None`.
    pub async fn record_virtual(
        &self,
        size: Option<(i32, i32)>,
        frame_rate: Option<u32>,
    ) -> anyhow::Result<OwnedObjectPath> {
        let mut properties: std::collections::HashMap<&str, Value<'_>> = Default::default();
        if let Some((width, height)) = size {
            properties.insert("size", Value::from((width, height)));
        }
        if let Some(frame_rate) = frame_rate {
            properties.insert("frame-rate", Value::from(frame_rate));
        }

        self.record("RecordVirtual", &(properties,)).await
    }

    /// Records a monitor by connector name.
    pub async fn record_monitor(&self, connector: &str) -> anyhow::Result<OwnedObjectPath> {
        let properties: std::collections::HashMap<&str, Value<'_>> = Default::default();
        self.record("RecordMonitor", &(connector, properties)).await
    }

    /// Records a window by id.
    pub async fn record_window(&self, id: u64) -> anyhow::Result<OwnedObjectPath> {
        let mut properties: std::collections::HashMap<&str, Value<'_>> = Default::default();
        properties.insert("window-id", Value::from(id));
        self.record("RecordWindow", &(properties,)).await
    }

    async fn record<B>(&self, method: &str, body: &B) -> anyhow::Result<OwnedObjectPath>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        let path: OwnedObjectPath = self
            .conn
            .call_method(
                Some("org.gnome.Mutter.ScreenCast"),
                &self.path,
                Some("org.gnome.Mutter.ScreenCast.Session"),
                method,
                body,
            )
            .await
            .with_context(|| format!("error calling {method}"))?
            .body()
            .deserialize()
            .with_context(|| format!("error reading the stream path from {method}"))?;

        Ok(path)
    }

    /// Starts the session; the compositor creates the PipeWire streams after this.
    pub async fn start(&self) -> anyhow::Result<()> {
        self.conn
            .call_method(
                Some("org.gnome.Mutter.ScreenCast"),
                &self.path,
                Some("org.gnome.Mutter.ScreenCast.Session"),
                "Start",
                &(),
            )
            .await
            .context("error starting the screen cast session")?;
        Ok(())
    }

    /// Stops the session on the compositor, ending its streams.
    pub async fn stop(&self) -> anyhow::Result<()> {
        self.conn
            .call_method(
                Some("org.gnome.Mutter.ScreenCast"),
                &self.path,
                Some("org.gnome.Mutter.ScreenCast.Session"),
                "Stop",
                &(),
            )
            .await
            .context("error stopping the screen cast session")?;
        Ok(())
    }

    /// The proxy for a stream object, created before the session is started.
    ///
    /// Signal subscriptions have to exist *before* `Start`, because the compositor adds the
    /// PipeWire node while `Start` is still running.
    pub async fn stream_proxy(
        conn: &Connection,
        stream_path: &OwnedObjectPath,
    ) -> anyhow::Result<Proxy<'static>> {
        Proxy::new(
            conn,
            "org.gnome.Mutter.ScreenCast",
            stream_path.clone(),
            "org.gnome.Mutter.ScreenCast.Stream",
        )
        .await
        .context("error creating a proxy for the stream object")
    }

    /// Waits for the compositor to hand out the PipeWire node.
    pub async fn wait_for_stream(proxy: &Proxy<'static>) -> anyhow::Result<Stream> {
        let mut signals = proxy
            .receive_signal("PipeWireStreamAdded")
            .await
            .context("error subscribing to the stream signal")?;

        let signal = signals
            .next()
            .await
            .context("the compositor went away before adding the stream")?;
        let node_id: u32 = signal
            .body()
            .deserialize()
            .context("error reading the PipeWire node id")?;

        let parameters: std::collections::HashMap<String, OwnedValue> = proxy
            .get_property("Parameters")
            .await
            .context("error reading the stream parameters")?;

        let position = parameters
            .get("position")
            .and_then(|value| value.downcast_ref::<(i32, i32)>().ok())
            .unwrap_or((0, 0));
        let size = parameters
            .get("size")
            .and_then(|value| value.downcast_ref::<(i32, i32)>().ok())
            .unwrap_or((0, 0));

        Ok(Stream {
            node_id,
            position,
            size,
        })
    }
}
