use std::collections::HashMap;
use std::path::PathBuf;

use tethum_ipc::PickedColor;
use zbus::zvariant::OwnedValue;
use zbus::{fdo, interface, zvariant};

use super::{request_name, Start};

pub struct Screenshot {
    to_tethum: calloop::channel::Sender<ScreenshotToTethum>,
    from_tethum: async_channel::Receiver<TethumToScreenshot>,
}

pub enum ScreenshotToTethum {
    TakeScreenshot { include_cursor: bool },
    PickColor(async_channel::Sender<Option<PickedColor>>),
}

pub enum TethumToScreenshot {
    ScreenshotResult(Option<PathBuf>),
}

#[interface(name = "org.gnome.Shell.Screenshot")]
impl Screenshot {
    async fn screenshot(
        &self,
        include_cursor: bool,
        _flash: bool,
        _filename: PathBuf,
    ) -> fdo::Result<(bool, PathBuf)> {
        if let Err(err) = self
            .to_tethum
            .send(ScreenshotToTethum::TakeScreenshot { include_cursor })
        {
            warn!("error sending message to tethum: {err:?}");
            return Err(fdo::Error::Failed("internal error".to_owned()));
        }

        let filename = match self.from_tethum.recv().await {
            Ok(TethumToScreenshot::ScreenshotResult(Some(filename))) => filename,
            Ok(TethumToScreenshot::ScreenshotResult(None)) => {
                return Err(fdo::Error::Failed("internal error".to_owned()));
            }
            Err(err) => {
                warn!("error receiving message from tethum: {err:?}");
                return Err(fdo::Error::Failed("internal error".to_owned()));
            }
        };

        Ok((true, filename))
    }

    async fn pick_color(&self) -> fdo::Result<HashMap<String, OwnedValue>> {
        let (tx, rx) = async_channel::bounded(1);
        if let Err(err) = self.to_tethum.send(ScreenshotToTethum::PickColor(tx)) {
            warn!("error sending pick color message to tethum: {err:?}");
            return Err(fdo::Error::Failed("internal error".to_owned()));
        }

        let color = match rx.recv().await {
            Ok(Some(color)) => color,
            Ok(None) => {
                return Err(fdo::Error::Failed("no color picked".to_owned()));
            }
            Err(err) => {
                warn!("error receiving message from tethum: {err:?}");
                return Err(fdo::Error::Failed("internal error".to_owned()));
            }
        };

        let mut result = HashMap::new();
        let [r, g, b] = color.rgb;
        result.insert(
            "color".to_string(),
            zvariant::OwnedValue::try_from(zvariant::Value::from((r, g, b))).unwrap(),
        );

        Ok(result)
    }
}

impl Screenshot {
    pub fn new(
        to_tethum: calloop::channel::Sender<ScreenshotToTethum>,
        from_tethum: async_channel::Receiver<TethumToScreenshot>,
    ) -> Self {
        Self { to_tethum, from_tethum }
    }
}

impl Start for Screenshot {
    fn start(self, monitor: bool) -> anyhow::Result<zbus::blocking::Connection> {
        let conn = zbus::blocking::Connection::session()?;
        conn.object_server()
            .at("/org/gnome/Shell/Screenshot", self)?;
        request_name(&conn, "org.gnome.Shell.Screenshot", monitor)?;

        Ok(conn)
    }
}
