// SPDX-License-Identifier: GPL-3.0-only

use cosmic_ext_applet_drives::get_all_devices;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::sync::mpsc;

const POLL_INTERVAL: Duration = Duration::from_secs(3);

pub struct DriveMonitor {
    pub event_rx: Arc<Mutex<mpsc::UnboundedReceiver<()>>>,
}

impl DriveMonitor {
    pub fn new() -> Self {
        let (event_tx, event_rx) = mpsc::unbounded_channel::<()>();

        std::thread::spawn(move || {
            let mut last = get_all_devices().unwrap_or_default();
            loop {
                std::thread::sleep(POLL_INTERVAL);
                let current = get_all_devices().unwrap_or_default();
                if current != last {
                    last = current;
                    if event_tx.send(()).is_err() {
                        break;
                    }
                }
            }
        });

        Self {
            event_rx: Arc::new(Mutex::new(event_rx)),
        }
    }
}
