use crate::config::{normalize_opt, Config, Mode, StatusDisplay, TrackOverride};
use crate::cover::CoverResolver;
use crate::media::MediaTrack;
use discord_rich_presence::{
    activity::{Activity, ActivityType, Assets, Button, StatusDisplayType, Timestamps},
    DiscordIpc, DiscordIpcClient,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default)]
pub struct RuntimeOverrides {
    pub mode: Option<Mode>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub preview: Option<String>,
    pub preview_text: Option<String>,
    pub activity_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresencePayload {
    pub activity_name: Option<String>,
    pub status_display: StatusDisplay,
    pub title: String,
    pub artist: Option<String>,
    pub large_image: Option<String>,
    pub large_text: Option<String>,
    pub small_image: Option<String>,
    pub small_text: Option<String>,
    pub button_label: Option<String>,
    pub button_url: Option<String>,
    pub start_unix_ms: Option<i64>,
    pub end_unix_ms: Option<i64>,
}

impl PresencePayload {
    /// Сравнивает две активности, игнорируя мелкий дрейф таймкодов (< 4 секунд).
    pub fn visually_equivalent(&self, other: &Self) -> bool {
        self.activity_name == other.activity_name
            && self.status_display == other.status_display
            && self.title == other.title
            && self.artist == other.artist
            && self.large_image == other.large_image
            && self.large_text == other.large_text
            && self.small_image == other.small_image
            && self.small_text == other.small_text
            && self.button_label == other.button_label
            && self.button_url == other.button_url
            && timestamps_close(self.start_unix_ms, other.start_unix_ms)
            && timestamps_close(self.end_unix_ms, other.end_unix_ms)
    }
}

fn timestamps_close(a: Option<i64>, b: Option<i64>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => (x - y).abs() < 4_000,
        _ => false,
    }
}

pub fn resolve_presence(
    cfg: &Config,
    track: Option<&MediaTrack>,
    rt: &RuntimeOverrides,
    covers: &mut CoverResolver,
) -> Option<PresencePayload> {
    let mode = rt.mode.unwrap_or(cfg.mode);

    match mode {
        Mode::Manual => {
            let title = first_non_empty(&[
                rt.title.as_deref(),
                cfg.manual.title.as_deref(),
                Some("Своя музыка"),
            ])?;
            let artist = first_non_empty(&[rt.artist.as_deref(), cfg.manual.artist.as_deref()]);
            let large_image = first_non_empty(&[
                rt.preview.as_deref(),
                cfg.manual.preview.as_deref(),
                cfg.default_preview.as_deref(),
            ]);
            let large_text = first_non_empty(&[
                rt.preview_text.as_deref(),
                cfg.manual.preview_text.as_deref(),
                Some(&title),
            ]);
            let activity_name = first_non_empty(&[
                rt.activity_name.as_deref(),
                cfg.manual.activity_name.as_deref(),
            ]);

            Some(PresencePayload {
                activity_name,
                status_display: cfg.status_display,
                title,
                artist,
                large_image,
                large_text,
                small_image: normalize_opt(cfg.extras.small_image.clone()),
                small_text: normalize_opt(cfg.extras.small_text.clone()),
                button_label: normalize_opt(cfg.extras.button_label.clone()),
                button_url: normalize_opt(cfg.extras.button_url.clone()),
                start_unix_ms: None,
                end_unix_ms: None,
            })
        }
        Mode::Auto => {
            let track = track?;
            if !track.is_playing && !cfg.show_when_paused {
                return None;
            }

            let rule = find_override(&cfg.overrides, track);

            let title = first_non_empty(&[
                rt.title.as_deref(),
                cfg.auto_override.title.as_deref(),
                rule.and_then(|r| r.title.as_deref()),
                Some(track.title.as_str()),
            ])?;

            let raw_artist = first_non_empty(&[
                rt.artist.as_deref(),
                cfg.auto_override.artist.as_deref(),
                rule.and_then(|r| r.artist.as_deref()),
                (!track.artist.trim().is_empty()).then_some(track.artist.as_str()),
            ]);

            let artist = if !track.is_playing {
                Some(match raw_artist {
                    Some(a) => format!("(Пауза) {a}"),
                    None => "На паузе".to_string(),
                })
            } else {
                raw_artist
            };

            let explicit_preview = first_non_empty(&[
                rt.preview.as_deref(),
                cfg.auto_override.preview.as_deref(),
                rule.and_then(|r| r.preview.as_deref()),
            ]);

            let large_image = if explicit_preview.is_some() {
                explicit_preview
            } else if cfg.auto_cover {
                covers
                    .lookup(&track.title, &track.artist)
                    .or_else(|| normalize_opt(cfg.default_preview.clone()))
            } else {
                normalize_opt(cfg.default_preview.clone())
            };

            let large_text = first_non_empty(&[
                rt.preview_text.as_deref(),
                cfg.auto_override.preview_text.as_deref(),
                rule.and_then(|r| r.preview_text.as_deref()),
                (!track.album.trim().is_empty()).then_some(track.album.as_str()),
                Some(title.as_str()),
            ]);

            let activity_name = first_non_empty(&[
                rt.activity_name.as_deref(),
                cfg.auto_override.activity_name.as_deref(),
                rule.and_then(|r| r.activity_name.as_deref()),
                Some(track.source_name.as_str()),
            ]);

            let (start_unix_ms, end_unix_ms) = if cfg.show_timestamps && track.is_playing {
                (track.start_unix_ms, track.end_unix_ms)
            } else {
                (None, None)
            };

            Some(PresencePayload {
                activity_name,
                status_display: cfg.status_display,
                title,
                artist,
                large_image,
                large_text,
                small_image: normalize_opt(cfg.extras.small_image.clone()),
                small_text: normalize_opt(cfg.extras.small_text.clone()),
                button_label: normalize_opt(cfg.extras.button_label.clone()),
                button_url: normalize_opt(cfg.extras.button_url.clone()),
                start_unix_ms,
                end_unix_ms,
            })
        }
    }
}

fn find_override<'a>(rules: &'a [TrackOverride], track: &MediaTrack) -> Option<&'a TrackOverride> {
    let t_low = track.title.to_lowercase();
    let a_low = track.artist.to_lowercase();

    rules.iter().find(|r| {
        let title_ok = match normalize_opt(r.match_title.clone()) {
            Some(m) => t_low.contains(&m.to_lowercase()),
            None => true,
        };
        let artist_ok = match normalize_opt(r.match_artist.clone()) {
            Some(m) => a_low.contains(&m.to_lowercase()),
            None => true,
        };
        (r.match_title.is_some() || r.match_artist.is_some()) && title_ok && artist_ok
    })
}

fn first_non_empty(candidates: &[Option<&str>]) -> Option<String> {
    for c in candidates.iter().flatten() {
        let trimmed = c.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

/// Discord отклоняет строки короче 2 или длиннее 128 символов в details/state/assets text.
fn sanitize_discord_str(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    let mut out = if trimmed.chars().count() > max_chars {
        let end: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{end}…")
    } else {
        trimmed.to_string()
    };

    if out.chars().count() == 1 {
        out.push(' ');
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncOutcome {
    WaitingForDiscord,
    Updated,
    Cleared,
    Unchanged,
}

pub struct DiscordRpcManager {
    client_id: String,
    client: Option<DiscordIpcClient>,
    last_sent: Option<PresencePayload>,
    is_cleared: bool,
}

impl DiscordRpcManager {
    pub fn new(client_id: String) -> Self {
        Self {
            client_id,
            client: None,
            last_sent: None,
            is_cleared: false,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.client.is_some()
    }

    pub fn sync(
        &mut self,
        client_id: &str,
        desired: Option<&PresencePayload>,
    ) -> Result<SyncOutcome, String> {
        if self.client_id != client_id {
            self.disconnect();
            self.client_id = client_id.to_string();
        }

        if self.client.is_none() {
            let mut client = DiscordIpcClient::new(&self.client_id);
            if client.connect().is_err() {
                return Ok(SyncOutcome::WaitingForDiscord);
            }
            self.client = Some(client);
            self.last_sent = None;
            self.is_cleared = false;
        }

        match desired {
            None => {
                if self.is_cleared {
                    return Ok(SyncOutcome::Unchanged);
                }
                let Some(client) = self.client.as_mut() else {
                    return Ok(SyncOutcome::WaitingForDiscord);
                };
                if let Err(e) = client.clear_activity() {
                    self.disconnect();
                    return Err(format!("Discord IPC clear_activity: {e}"));
                }
                let _ = drain_ipc_reply(client);
                self.last_sent = None;
                self.is_cleared = true;
                Ok(SyncOutcome::Cleared)
            }
            Some(payload) => {
                if let Some(prev) = &self.last_sent {
                    if prev.visually_equivalent(payload) {
                        return Ok(SyncOutcome::Unchanged);
                    }
                }

                let details = sanitize_discord_str(&payload.title, 128);
                let state = payload
                    .artist
                    .as_deref()
                    .map(|s| sanitize_discord_str(s, 128));
                let act_name = payload
                    .activity_name
                    .as_deref()
                    .map(|s| sanitize_discord_str(s, 128));

                let mut activity = Activity::new()
                    .activity_type(ActivityType::Listening)
                    .status_display_type(match payload.status_display {
                        StatusDisplay::Details => StatusDisplayType::Details,
                        StatusDisplay::State => StatusDisplayType::State,
                        StatusDisplay::Name => StatusDisplayType::Name,
                    })
                    .details(&details);

                if let Some(ref st) = state {
                    activity = activity.state(st);
                }
                if let Some(ref name) = act_name {
                    activity = activity.name(name);
                }

                if let (Some(start), Some(end)) = (payload.start_unix_ms, payload.end_unix_ms) {
                    activity = activity.timestamps(Timestamps::new().start(start).end(end));
                }

                let large_text = payload
                    .large_text
                    .as_deref()
                    .map(|s| sanitize_discord_str(s, 128));
                let small_text = payload
                    .small_text
                    .as_deref()
                    .map(|s| sanitize_discord_str(s, 128));

                if payload.large_image.is_some() || payload.small_image.is_some() {
                    let mut assets = Assets::new();
                    if let Some(ref img) = payload.large_image {
                        assets = assets.large_image(img);
                        if let Some(ref txt) = large_text {
                            assets = assets.large_text(txt);
                        }
                    }
                    if let Some(ref img) = payload.small_image {
                        assets = assets.small_image(img);
                        if let Some(ref txt) = small_text {
                            assets = assets.small_text(txt);
                        }
                    }
                    activity = activity.assets(assets);
                }

                let btn_label = payload
                    .button_label
                    .as_deref()
                    .map(|s| sanitize_discord_str(s, 32));
                if let (Some(label), Some(url)) = (&btn_label, &payload.button_url) {
                    if url.starts_with("http://") || url.starts_with("https://") {
                        activity = activity.buttons(vec![Button::new(label, url)]);
                    }
                }

                let Some(client) = self.client.as_mut() else {
                    return Ok(SyncOutcome::WaitingForDiscord);
                };

                if let Err(e) = client.set_activity(activity) {
                    self.disconnect();
                    return Err(format!("Discord IPC set_activity: {e}"));
                }

                if let Err(err_msg) = drain_ipc_reply(client) {
                    return Err(err_msg);
                }

                self.last_sent = Some(payload.clone());
                self.is_cleared = false;
                Ok(SyncOutcome::Updated)
            }
        }
    }

    pub fn disconnect(&mut self) {
        if let Some(mut client) = self.client.take() {
            let _ = client.clear_activity();
            let _ = client.close();
        }
        self.last_sent = None;
        self.is_cleared = false;
    }

    pub fn disconnect_quiet(&mut self) {
        self.client = None;
        self.last_sent = None;
        self.is_cleared = false;
    }
}

impl Drop for DiscordRpcManager {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn drain_ipc_reply(client: &mut DiscordIpcClient) -> Result<(), String> {
    let (_, val) = client
        .recv()
        .map_err(|e| format!("Discord IPC recv: {e}"))?;
    if val.get("evt").and_then(|v| v.as_str()) == Some("ERROR") {
        let msg = val
            .get("data")
            .and_then(|d| d.get("message"))
            .and_then(|m| m.as_str())
            .unwrap_or("Неизвестная ошибка Discord RPC");
        return Err(format!("Discord отклонил активность: {msg}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_track() -> MediaTrack {
        MediaTrack {
            title: "Nightcall".to_string(),
            artist: "Kavinsky".to_string(),
            album: "OutRun".to_string(),
            source_raw: "Spotify.exe".to_string(),
            source_name: "Spotify".to_string(),
            is_playing: true,
            start_unix_ms: Some(1_700_000_000_000),
            end_unix_ms: Some(1_700_000_240_000),
        }
    }

    #[test]
    fn sanitize_pads_single_char_and_truncates_utf8() {
        assert_eq!(sanitize_discord_str("A", 128), "A ");
        let long = "Я".repeat(140);
        let sanitized = sanitize_discord_str(&long, 128);
        assert_eq!(sanitized.chars().count(), 128);
        assert!(sanitized.ends_with('…'));
    }

    #[test]
    fn manual_fields_do_not_leak_into_auto_mode() {
        let mut cfg = Config::default();
        cfg.auto_cover = false;
        cfg.mode = Mode::Manual;
        cfg.manual.title = Some("Мой ручной трек".to_string());
        cfg.manual.artist = Some("Мой артист".to_string());

        let rt = RuntimeOverrides::default();
        let mut covers = CoverResolver::new();
        let track = sample_track();

        let manual_res = resolve_presence(&cfg, Some(&track), &rt, &mut covers).unwrap();
        assert_eq!(manual_res.title, "Мой ручной трек");

        // Переключение обратно на Авто должно показать реальный трек из Windows, а не ручной!
        cfg.mode = Mode::Auto;
        let auto_res = resolve_presence(&cfg, Some(&track), &rt, &mut covers).unwrap();
        assert_eq!(auto_res.title, "Nightcall");
        assert_eq!(auto_res.artist.as_deref(), Some("Kavinsky"));
    }

    #[test]
    fn auto_mode_applies_auto_override_and_per_track_rules() {
        let mut cfg = Config::default();
        cfg.auto_cover = false;
        cfg.overrides.push(TrackOverride {
            match_title: Some("nightcall".to_string()),
            match_artist: None,
            title: Some("Drive OST".to_string()),
            artist: None,
            preview: Some("https://example.com/drive.jpg".to_string()),
            preview_text: Some("Drive".to_string()),
            activity_name: Some("Car Radio".to_string()),
        });

        let track = sample_track();
        let rt = RuntimeOverrides::default();
        let mut covers = CoverResolver::new();

        let p1 = resolve_presence(&cfg, Some(&track), &rt, &mut covers).unwrap();
        assert_eq!(p1.title, "Drive OST");
        assert_eq!(p1.artist.as_deref(), Some("Kavinsky"));
        assert_eq!(
            p1.large_image.as_deref(),
            Some("https://example.com/drive.jpg")
        );
        assert_eq!(p1.activity_name.as_deref(), Some("Car Radio"));

        cfg.auto_override.title = Some("Авто оверрайд".to_string());
        cfg.auto_override.preview = Some("my_asset".to_string());
        let p2 = resolve_presence(&cfg, Some(&track), &rt, &mut covers).unwrap();
        assert_eq!(p2.title, "Авто оверрайд");
        assert_eq!(p2.large_image.as_deref(), Some("my_asset"));
    }
}
