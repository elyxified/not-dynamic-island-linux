//! Universal Linux Media Controller via MPRIS2 D-Bus (`org.mpris.MediaPlayer2.*`)
//! Event-driven using D-Bus signal listeners (zero polling) with lyrics + artwork integration.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use smithay_client_toolkit::reexports::calloop::channel::Sender;
use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::MatchRule;

use crate::system::artwork::{decode_image_bytes, http_get_bytes, ArtworkManager};
use crate::system::lyrics::{LyricsManager, SyncedLyrics};
use crate::system::AppEvent;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaTrackInfo {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub is_playing: bool,
    pub has_media: bool,
    pub position_secs: u32,
    pub duration_secs: u32,
    pub artwork_pixels: Option<Vec<u32>>,
    pub artwork_w: usize,
    pub artwork_h: usize,
}

pub struct MediaController {
    tx: Sender<AppEvent>,
    current_info: Arc<Mutex<MediaTrackInfo>>,
    active_bus_name: Arc<Mutex<Option<String>>>,
    active_track_id: Arc<Mutex<Option<String>>>,
    running: Arc<AtomicBool>,
    lyrics_mgr: Arc<LyricsManager>,
    artwork_mgr: Arc<ArtworkManager>,
}

impl MediaController {
    pub fn new(tx: Sender<AppEvent>) -> Self {
        Self {
            tx,
            current_info: Arc::new(Mutex::new(MediaTrackInfo::default())),
            active_bus_name: Arc::new(Mutex::new(None)),
            active_track_id: Arc::new(Mutex::new(None)),
            running: Arc::new(AtomicBool::new(true)),
            lyrics_mgr: Arc::new(LyricsManager::new()),
            artwork_mgr: Arc::new(ArtworkManager::new()),
        }
    }

    pub fn start(&self) {
        let tx = self.tx.clone();
        let info_arc = self.current_info.clone();
        let bus_arc = self.active_bus_name.clone();
        let track_id_arc = self.active_track_id.clone();
        let running = self.running.clone();
        let lyrics_mgr = self.lyrics_mgr.clone();
        let artwork_mgr = self.artwork_mgr.clone();

        thread::Builder::new()
            .name("MprisMediaWorker".to_string())
            .spawn(move || {
                let Ok(conn) = Connection::session() else {
                    return;
                };

                let mut last_info = MediaTrackInfo::default();
                let mut art_cache: Option<(String, String, Option<Vec<u32>>, usize, usize)> = None;

                // Initial query
                Self::sync_once(
                    &conn,
                    &tx,
                    &info_arc,
                    &bus_arc,
                    &track_id_arc,
                    &lyrics_mgr,
                    &artwork_mgr,
                    &mut last_info,
                    &mut art_cache,
                );

                // Subscribe to PropertiesChanged & Seeked on MPRIS2 + NameOwnerChanged
                let rule_props = MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .interface("org.freedesktop.DBus.Properties")
                    .and_then(|b| b.member("PropertiesChanged"))
                    .and_then(|b| b.path("/org/mpris/MediaPlayer2"))
                    .map(|b| b.build());
                let rule_seeked = MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .interface("org.mpris.MediaPlayer2.Player")
                    .and_then(|b| b.member("Seeked"))
                    .and_then(|b| b.path("/org/mpris/MediaPlayer2"))
                    .map(|b| b.build());
                let rule_names = MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .sender("org.freedesktop.DBus")
                    .and_then(|b| b.interface("org.freedesktop.DBus"))
                    .and_then(|b| b.member("NameOwnerChanged"))
                    .map(|b| b.build());

                if let (Ok(rp), Ok(rs), Ok(rn)) = (rule_props, rule_seeked, rule_names) {
                    let _ = MessageIterator::for_match_rule(rs, &conn, Some(16));
                    let _ = MessageIterator::for_match_rule(rn, &conn, Some(16));
                    if let Ok(mut iter) = MessageIterator::for_match_rule(rp, &conn, Some(32)) {
                        for msg in &mut iter {
                            if !running.load(Ordering::Relaxed) {
                                break;
                            }
                            let Ok(_msg) = msg else { continue };
                            Self::sync_once(
                                &conn,
                                &tx,
                                &info_arc,
                                &bus_arc,
                                &track_id_arc,
                                &lyrics_mgr,
                                &artwork_mgr,
                                &mut last_info,
                                &mut art_cache,
                            );
                        }
                        return;
                    }
                }

                // Fallback low-rate check if signal rules failed
                while running.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(1200));
                    Self::sync_once(
                        &conn,
                        &tx,
                        &info_arc,
                        &bus_arc,
                        &track_id_arc,
                        &lyrics_mgr,
                        &artwork_mgr,
                        &mut last_info,
                        &mut art_cache,
                    );
                }
            })
            .ok();
    }

    #[allow(clippy::too_many_arguments)]
    fn sync_once(
        conn: &Connection,
        tx: &Sender<AppEvent>,
        info_arc: &Arc<Mutex<MediaTrackInfo>>,
        bus_arc: &Arc<Mutex<Option<String>>>,
        track_id_arc: &Arc<Mutex<Option<String>>>,
        lyrics_mgr: &Arc<LyricsManager>,
        artwork_mgr: &Arc<ArtworkManager>,
        last_info: &mut MediaTrackInfo,
        art_cache: &mut Option<(String, String, Option<Vec<u32>>, usize, usize)>,
    ) {
        let (detected, chosen_bus, track_id) =
            Self::query_best_mpris(conn, tx, info_arc, artwork_mgr, art_cache);

        if let Ok(mut b) = bus_arc.lock() {
            *b = chosen_bus;
        }
        if let Ok(mut tid) = track_id_arc.lock() {
            *tid = track_id;
        }

        let track_changed =
            detected.title != last_info.title || detected.artist != last_info.artist;
        let state_changed = detected.is_playing != last_info.is_playing
            || detected.has_media != last_info.has_media
            || (detected.position_secs as i64 - last_info.position_secs as i64).abs() >= 2
            || detected.duration_secs != last_info.duration_secs
            || detected.artwork_pixels.is_some() != last_info.artwork_pixels.is_some();

        if track_changed || state_changed {
            if track_changed {
                if detected.has_media && !detected.title.is_empty() {
                    lyrics_mgr.fetch_for_track(&detected.title, &detected.artist);
                } else {
                    lyrics_mgr.clear();
                }
            }

            if let Ok(mut info) = info_arc.lock() {
                *info = detected.clone();
            }
            *last_info = detected;
            let _ = tx.send(AppEvent::MediaChanged);
        }
    }

    fn query_best_mpris(
        conn: &Connection,
        tx: &Sender<AppEvent>,
        info_arc: &Arc<Mutex<MediaTrackInfo>>,
        artwork_mgr: &Arc<ArtworkManager>,
        art_cache: &mut Option<(String, String, Option<Vec<u32>>, usize, usize)>,
    ) -> (MediaTrackInfo, Option<String>, Option<String>) {
        let Ok(dbus_proxy) = Proxy::new(
            conn,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        ) else {
            return (MediaTrackInfo::default(), None, None);
        };

        let Ok(names) = dbus_proxy.call::<_, _, Vec<String>>("ListNames", &()) else {
            return (MediaTrackInfo::default(), None, None);
        };

        let mut players: Vec<String> = names
            .into_iter()
            .filter(|n| n.starts_with("org.mpris.MediaPlayer2."))
            .collect();
        // Prioritize dedicated players (LastWave / Spotify) over browser tabs when tied
        players.sort_by_key(|n| {
            let l = n.to_lowercase();
            if l.contains("lastwave") || l.contains("rustwave") || l.contains("spotify") {
                0
            } else if l.contains("chromium") || l.contains("chrome") || l.contains("firefox") {
                2
            } else {
                1
            }
        });

        let mut fallback: Option<(MediaTrackInfo, String, Option<String>)> = None;

        for bus_name in players {
            let Ok(player) = Proxy::new(
                conn,
                bus_name.clone(),
                "/org/mpris/MediaPlayer2",
                "org.mpris.MediaPlayer2.Player",
            ) else {
                continue;
            };

            let status: String = player.get_property("PlaybackStatus").unwrap_or_default();
            let is_playing = status == "Playing";

            let Ok(meta) = player.get_property::<HashMap<String, OwnedValue>>("Metadata") else {
                continue;
            };

            let title = meta
                .get("xesam:title")
                .and_then(|v| v.downcast_ref::<&str>().ok())
                .unwrap_or("")
                .trim()
                .to_string();
            if title.is_empty() {
                continue;
            }

            let artist = extract_artist(&meta);
            let album = meta
                .get("xesam:album")
                .and_then(|v| v.downcast_ref::<&str>().ok())
                .unwrap_or("")
                .trim()
                .to_string();

            let duration_us = meta
                .get("mpris:length")
                .and_then(|v| extract_i64_or_u64(v))
                .unwrap_or(0);
            let duration_secs = (duration_us / 1_000_000) as u32;

            let pos_us = player.get_property::<i64>("Position").unwrap_or(0).max(0) as u64;
            let position_secs = (pos_us / 1_000_000) as u32;

            let track_id = meta
                .get("mpris:trackid")
                .and_then(|v| match &**v {
                    Value::ObjectPath(p) => Some(p.as_str().to_string()),
                    Value::Str(s) => Some(s.as_str().to_string()),
                    _ => None,
                });

            let art_url = meta
                .get("mpris:artUrl")
                .and_then(|v| v.downcast_ref::<&str>().ok())
                .map(|s| s.to_string());

            let (artwork_pixels, artwork_w, artwork_h) = match art_cache {
                Some((ct, ca, Some(px), w, h)) if ct == &title && ca == &artist => {
                    (Some(px.clone()), *w, *h)
                }
                _ => {
                    if let Some(decoded) = art_url.as_deref().and_then(load_art_url) {
                        *art_cache = Some((
                            title.clone(),
                            artist.clone(),
                            Some(decoded.0.clone()),
                            decoded.1,
                            decoded.2,
                        ));
                        (Some(decoded.0), decoded.1, decoded.2)
                    } else if let Some((p, w, h)) = artwork_mgr.get_cached(&title) {
                        *art_cache =
                            Some((title.clone(), artist.clone(), Some(p.clone()), w, h));
                        (Some(p), w, h)
                    } else {
                        artwork_mgr.fetch_for_media(
                            tx.clone(),
                            &title,
                            &artist,
                            info_arc.clone(),
                        );
                        *art_cache = Some((title.clone(), artist.clone(), None, 0, 0));
                        (None, 0, 0)
                    }
                }
            };

            let info = MediaTrackInfo {
                title,
                artist,
                album,
                is_playing,
                has_media: true,
                position_secs,
                duration_secs,
                artwork_pixels,
                artwork_w,
                artwork_h,
            };

            if is_playing {
                return (info, Some(bus_name), track_id);
            }
            if fallback.is_none() {
                fallback = Some((info, bus_name, track_id));
            }
        }

        if let Some((info, bus, tid)) = fallback {
            (info, Some(bus), tid)
        } else {
            (MediaTrackInfo::default(), None, None)
        }
    }

    pub fn get_info(&self) -> MediaTrackInfo {
        self.current_info
            .lock()
            .map(|i| i.clone())
            .unwrap_or_default()
    }

    pub fn get_lyrics(&self) -> SyncedLyrics {
        self.lyrics_mgr.get_lyrics()
    }

    pub fn toggle_play_pause(&self) {
        self.call_player_method("PlayPause");
    }

    pub fn skip_next(&self) {
        self.call_player_method("Next");
    }

    pub fn skip_previous(&self) {
        self.call_player_method("Previous");
    }

    pub fn seek_to(&self, seconds: u32) {
        let bus = self.active_bus_name.lock().ok().and_then(|g| g.clone());
        let tid = self.active_track_id.lock().ok().and_then(|g| g.clone());
        if let Some(bus_name) = bus {
            let pos_us = (seconds as i64) * 1_000_000;
            thread::spawn(move || {
                if let Ok(conn) = Connection::session() {
                    if let Ok(proxy) = Proxy::new(
                        &conn,
                        bus_name.as_str(),
                        "/org/mpris/MediaPlayer2",
                        "org.mpris.MediaPlayer2.Player",
                    ) {
                        if let Some(track_id_str) = tid {
                            if let Ok(obj_path) = OwnedObjectPath::try_from(track_id_str) {
                                if proxy.call::<_, _, ()>("SetPosition", &(obj_path, pos_us)).is_ok() {
                                    return;
                                }
                            }
                        }
                        let _ = proxy.call::<_, _, ()>("Seek", &(0i64));
                    }
                }
            });
        }
    }

    fn call_player_method(&self, method: &'static str) {
        let bus = self.active_bus_name.lock().ok().and_then(|g| g.clone());
        if let Some(bus_name) = bus {
            thread::spawn(move || {
                if let Ok(conn) = Connection::session() {
                    if let Ok(proxy) = Proxy::new(
                        &conn,
                        bus_name.as_str(),
                        "/org/mpris/MediaPlayer2",
                        "org.mpris.MediaPlayer2.Player",
                    ) {
                        let _ = proxy.call::<_, _, ()>(method, &());
                    }
                }
            });
        }
    }
}

impl Drop for MediaController {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
    }
}

fn extract_artist(meta: &HashMap<String, OwnedValue>) -> String {
    if let Some(val) = meta.get("xesam:artist") {
        if let Value::Array(arr) = &**val {
            let parts: Vec<String> = arr
                .iter()
                .filter_map(|item| item.downcast_ref::<&str>().ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if !parts.is_empty() {
                return parts.join(", ");
            }
        } else if let Ok(s) = val.downcast_ref::<&str>() {
            return s.trim().to_string();
        }
    }
    String::new()
}

fn extract_i64_or_u64(val: &OwnedValue) -> Option<u64> {
    match &**val {
        Value::I64(n) => (*n >= 0).then_some(*n as u64),
        Value::U64(n) => Some(*n),
        Value::I32(n) => (*n >= 0).then_some(*n as u64),
        Value::U32(n) => Some(*n as u64),
        _ => None,
    }
}

fn load_art_url(url: &str) -> Option<(Vec<u32>, usize, usize)> {
    if let Some(path) = url.strip_prefix("file://") {
        let decoded = crate::window::wayland::parse_uri_list(&format!("file://{}", path));
        let target = decoded.into_iter().next()?;
        let bytes = std::fs::read(target).ok()?;
        return decode_image_bytes(&bytes, 48, 48);
    }
    if url.starts_with("https://") || url.starts_with("http://") {
        let bytes = http_get_bytes(url)?;
        return decode_image_bytes(&bytes, 48, 48);
    }
    None
}
