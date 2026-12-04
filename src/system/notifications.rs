//! Real-Time Linux Desktop Notification Listener
//! Uses D-Bus `org.freedesktop.DBus.Monitoring.BecomeMonitor` to non-destructively observe
//! `org.freedesktop.Notifications.Notify` calls while leaving existing daemons (SwayNC/Mako/Dunst) intact.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use smithay_client_toolkit::reexports::calloop::channel::Sender;
use zbus::blocking::fdo::MonitoringProxy;
use zbus::blocking::{Connection, MessageIterator};
use zbus::MatchRule;

use crate::system::AppEvent;

#[derive(Clone, Debug)]
pub struct ToastNotificationPayload {
    pub app_name: String,
    pub title: String,
    pub message: String,
}

pub struct NotificationListener {
    running: Arc<AtomicBool>,
}

impl NotificationListener {
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn start(&mut self, tx: Sender<AppEvent>) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let running = Arc::clone(&self.running);

        thread::Builder::new()
            .name("DbusNotificationMonitor".to_string())
            .spawn(move || {
                let Ok(conn) = Connection::session() else {
                    return;
                };
                let Ok(rule) = MatchRule::builder()
                    .msg_type(zbus::message::Type::MethodCall)
                    .interface("org.freedesktop.Notifications")
                    .and_then(|b| b.member("Notify"))
                    .map(|b| b.build())
                else {
                    return;
                };

                let Ok(monitor_proxy) = MonitoringProxy::new(&conn) else {
                    return;
                };
                if monitor_proxy.become_monitor(&[rule], 0).is_err() {
                    return;
                }

                let iter = MessageIterator::from(&conn);
                for msg_res in iter {
                    if !running.load(Ordering::Relaxed) {
                        break;
                    }
                    let Ok(msg) = msg_res else { continue };
                    // Notify signature: (app_name: s, replaces_id: u, app_icon: s, summary: s, body: s, ...)
                    if let Ok((app_name, _replaces_id, _icon, summary, body)) =
                        msg.body().deserialize::<(String, u32, String, String, String)>()
                    {
                        let clean_app = app_name.trim().to_string();
                        if clean_app.eq_ignore_ascii_case("NotDynamicIsland") {
                            continue;
                        }
                        if !summary.trim().is_empty() || !body.trim().is_empty() {
                            let _ = tx.send(AppEvent::NotificationArrived(ToastNotificationPayload {
                                app_name: if clean_app.is_empty() {
                                    "Notification".to_string()
                                } else {
                                    clean_app
                                },
                                title: summary.trim().to_string(),
                                message: body.trim().to_string(),
                            }));
                        }
                    }
                }
            })
            .ok();
    }
}

impl Drop for NotificationListener {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
}
