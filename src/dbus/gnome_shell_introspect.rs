use std::collections::HashMap;

use zbus::object_server::SignalEmitter;
use zbus::zvariant::{SerializeDict, Type, Value};
use zbus::{fdo, interface};

use super::{request_name, Start};

pub struct Introspect {
    to_europa: calloop::channel::Sender<IntrospectToEuropa>,
    from_europa: async_channel::Receiver<EuropaToIntrospect>,
}

pub enum IntrospectToEuropa {
    GetWindows,
}

pub enum EuropaToIntrospect {
    Windows(HashMap<u64, WindowProperties>),
}

#[derive(Debug, SerializeDict, Type, Value)]
#[zvariant(signature = "dict")]
pub struct WindowProperties {
    /// Window title.
    pub title: String,
    /// Window app ID.
    ///
    /// This is actually the name of the .desktop file, and Shell does internal tracking to match
    /// Wayland app IDs to desktop files. We don't do that yet, which is the reason why
    /// xdg-desktop-portal-gnome's window list is missing icons.
    #[zvariant(rename = "app-id")]
    pub app_id: String,
}

#[interface(name = "org.gnome.Shell.Introspect")]
impl Introspect {
    async fn get_windows(&self) -> fdo::Result<HashMap<u64, WindowProperties>> {
        if let Err(err) = self.to_europa.send(IntrospectToEuropa::GetWindows) {
            warn!("error sending message to europa: {err:?}");
            return Err(fdo::Error::Failed("internal error".to_owned()));
        }

        match self.from_europa.recv().await {
            Ok(EuropaToIntrospect::Windows(windows)) => Ok(windows),
            Err(err) => {
                warn!("error receiving message from europa: {err:?}");
                Err(fdo::Error::Failed("internal error".to_owned()))
            }
        }
    }

    // FIXME: call this upon window changes, once more of the infrastructure is there (will be
    // needed for the event stream IPC anyway).
    #[zbus(signal)]
    pub async fn windows_changed(ctxt: &SignalEmitter<'_>) -> zbus::Result<()>;
}

impl Introspect {
    pub fn new(
        to_europa: calloop::channel::Sender<IntrospectToEuropa>,
        from_europa: async_channel::Receiver<EuropaToIntrospect>,
    ) -> Self {
        Self { to_europa, from_europa }
    }
}

impl Start for Introspect {
    fn start(self, monitor: bool) -> anyhow::Result<zbus::blocking::Connection> {
        let conn = zbus::blocking::Connection::session()?;
        conn.object_server()
            .at("/org/gnome/Shell/Introspect", self)?;
        request_name(&conn, "org.gnome.Shell.Introspect", monitor)?;

        Ok(conn)
    }
}
