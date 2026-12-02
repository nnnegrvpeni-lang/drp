use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Media::MediaPlaybackType;

/// Разница между эпохой Windows FILETIME (1601-01-01) и Unix (1970-01-01) в миллисекундах.
const WINDOWS_TO_UNIX_EPOCH_MS: i64 = 11_644_473_600_000;
/// 1 миллисекунда в 100-наносекундных интервалах.
const TICKS_PER_MS: i64 = 10_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaTrack {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub source_raw: String,
    pub source_name: String,
    pub is_playing: bool,
    pub start_unix_ms: Option<i64>,
    pub end_unix_ms: Option<i64>,
}

pub struct MediaFilter<'a> {
    pub allow_apps: &'a [String],
    pub blocked_apps: &'a [String],
    pub ignore_browsers: bool,
    pub ignore_video: bool,
}

pub struct MediaReader {
    manager: Option<GlobalSystemMediaTransportControlsSessionManager>,
}

impl MediaReader {
    pub fn new() -> Self {
        Self { manager: None }
    }

    pub fn reset(&mut self) {
        self.manager = None;
    }

    pub fn current_track(
        &mut self,
        filter: &MediaFilter<'_>,
    ) -> Result<(Option<MediaTrack>, Vec<String>), String> {
        if self.manager.is_none() {
            let mgr = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                .map_err(|e| format!("SMTC RequestAsync: {e}"))?
                .join()
                .map_err(|e| format!("SMTC join: {e}"))?;
            self.manager = Some(mgr);
        }

        let Some(manager) = &self.manager else {
            return Ok((None, Vec::new()));
        };

        let seen_sources = collect_session_sources(manager);

        let session = match pick_best_session(manager, filter) {
            Ok(Some(s)) => s,
            Ok(None) => return Ok((None, seen_sources)),
            Err(e) => {
                self.manager = None;
                return Err(e);
            }
        };

        let track = read_session(&session, filter.ignore_video)?;
        Ok((track, seen_sources))
    }
}

fn collect_session_sources(manager: &GlobalSystemMediaTransportControlsSessionManager) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(sessions) = manager.GetSessions() else {
        return out;
    };
    for session in sessions {
        if let Ok(raw) = session.SourceAppUserModelId() {
            let name = prettify_source_name(&raw.to_string_lossy());
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

fn pick_best_session(
    manager: &GlobalSystemMediaTransportControlsSessionManager,
    filter: &MediaFilter<'_>,
) -> Result<Option<GlobalSystemMediaTransportControlsSession>, String> {
    let current = manager.GetCurrentSession().ok();
    if let Some(ref cur) = current {
        if session_allowed(cur, filter) && is_session_playing(cur) {
            return Ok(Some(cur.clone()));
        }
    }

    let sessions = manager
        .GetSessions()
        .map_err(|e| format!("SMTC GetSessions: {e}"))?;

    let mut fallback: Option<GlobalSystemMediaTransportControlsSession> = None;
    for session in sessions {
        if !session_allowed(&session, filter) {
            continue;
        }
        if is_session_playing(&session) {
            return Ok(Some(session));
        }
        if fallback.is_none() {
            fallback = Some(session);
        }
    }

    if let Some(cur) = current {
        if session_allowed(&cur, filter) {
            return Ok(Some(cur));
        }
    }

    Ok(fallback)
}

fn is_session_playing(session: &GlobalSystemMediaTransportControlsSession) -> bool {
    session
        .GetPlaybackInfo()
        .and_then(|info| info.PlaybackStatus())
        .map(|status| status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
        .unwrap_or(false)
}

fn session_allowed(
    session: &GlobalSystemMediaTransportControlsSession,
    filter: &MediaFilter<'_>,
) -> bool {
    let raw = session
        .SourceAppUserModelId()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let pretty = prettify_source_name(&raw).to_lowercase();

    if filter.ignore_browsers && is_browser_source(&raw) {
        return false;
    }

    if filter.blocked_apps.iter().any(|b| {
        let needle = b.trim().to_lowercase();
        !needle.is_empty() && (raw.contains(&needle) || pretty.contains(&needle))
    }) {
        return false;
    }

    if !filter.allow_apps.is_empty() {
        let allowed = filter.allow_apps.iter().any(|f| {
            let needle = f.trim().to_lowercase();
            !needle.is_empty() && (raw.contains(&needle) || pretty.contains(&needle))
        });
        if !allowed {
            return false;
        }
    }

    if filter.ignore_video && is_playback_info_video(session) {
        return false;
    }

    true
}

fn is_playback_info_video(session: &GlobalSystemMediaTransportControlsSession) -> bool {
    session
        .GetPlaybackInfo()
        .ok()
        .and_then(|info| info.PlaybackType().ok())
        .and_then(|r| r.Value().ok())
        .map(|t| t == MediaPlaybackType::Video)
        .unwrap_or(false)
}

fn read_session(
    session: &GlobalSystemMediaTransportControlsSession,
    ignore_video: bool,
) -> Result<Option<MediaTrack>, String> {
    let playback = session
        .GetPlaybackInfo()
        .map_err(|e| format!("SMTC GetPlaybackInfo: {e}"))?;
    let status = playback
        .PlaybackStatus()
        .map_err(|e| format!("SMTC PlaybackStatus: {e}"))?;

    if status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Closed
        || status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Stopped
    {
        return Ok(None);
    }

    let is_playing = status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing;

    let props = session
        .TryGetMediaPropertiesAsync()
        .map_err(|e| format!("SMTC TryGetMediaPropertiesAsync: {e}"))?
        .join()
        .map_err(|e| format!("SMTC MediaProperties join: {e}"))?;

    if ignore_video {
        let prop_video = props
            .PlaybackType()
            .ok()
            .and_then(|r| r.Value().ok())
            .map(|t| t == MediaPlaybackType::Video)
            .unwrap_or(false);
        if prop_video {
            return Ok(None);
        }
    }

    let title = props
        .Title()
        .map(|s| s.to_string_lossy().trim().to_string())
        .unwrap_or_default();
    if title.is_empty() {
        return Ok(None);
    }

    let artist = props
        .Artist()
        .map(|s| s.to_string_lossy().trim().to_string())
        .unwrap_or_default();
    let album = props
        .AlbumTitle()
        .map(|s| s.to_string_lossy().trim().to_string())
        .unwrap_or_default();

    let source_raw = session
        .SourceAppUserModelId()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();
    let source_name = prettify_source_name(&source_raw);

    let (start_unix_ms, end_unix_ms) = if is_playing {
        compute_timestamps(session)
    } else {
        (None, None)
    };

    Ok(Some(MediaTrack {
        title,
        artist,
        album,
        source_raw,
        source_name,
        is_playing,
        start_unix_ms,
        end_unix_ms,
    }))
}

fn compute_timestamps(session: &GlobalSystemMediaTransportControlsSession) -> (Option<i64>, Option<i64>) {
    let Ok(timeline) = session.GetTimelineProperties() else {
        return (None, None);
    };

    let Ok(start_t) = timeline.StartTime() else {
        return (None, None);
    };
    let Ok(end_t) = timeline.EndTime() else {
        return (None, None);
    };
    let Ok(pos_t) = timeline.Position() else {
        return (None, None);
    };

    let duration_ms = (end_t.duration - start_t.duration) / TICKS_PER_MS;
    if duration_ms <= 1_000 {
        return (None, None);
    }

    let now_ms = unix_now_ms();
    let mut pos_ms = (pos_t.duration - start_t.duration) / TICKS_PER_MS;

    if let Ok(last_updated) = timeline.LastUpdatedTime() {
        if last_updated.universal_time > 0 {
            let updated_unix_ms = (last_updated.universal_time / TICKS_PER_MS) - WINDOWS_TO_UNIX_EPOCH_MS;
            let drift_ms = now_ms - updated_unix_ms;
            if (0..=14_400_000).contains(&drift_ms) {
                pos_ms += drift_ms;
            }
        }
    }

    let pos_ms = pos_ms.clamp(0, duration_ms);
    let start_unix_ms = now_ms - pos_ms;
    let end_unix_ms = start_unix_ms + duration_ms;

    (Some(start_unix_ms), Some(end_unix_ms))
}

pub fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn is_browser_source(raw: &str) -> bool {
    let lower = raw.to_lowercase();
    [
        "chrome",
        "msedge",
        "edge",
        "firefox",
        "opera",
        "brave",
        "yandexbrowser",
        "vivaldi",
        "waterfox",
        "chromium",
        "arc.exe",
        "zen.exe",
        "browser.exe",
    ]
    .iter()
    .any(|b| lower.contains(b))
}

fn prettify_source_name(raw: &str) -> String {
    let lower = raw.to_lowercase();
    let known = [
        ("yandexbrowser", "Yandex Browser"),
        ("spotify", "Spotify"),
        ("yandex", "Yandex Music"),
        ("applemusic", "Apple Music"),
        ("itunes", "iTunes"),
        ("aimp", "AIMP"),
        ("foobar2000", "foobar2000"),
        ("vlc", "VLC"),
        ("musicbee", "MusicBee"),
        ("winamp", "Winamp"),
        ("chrome", "Chrome"),
        ("msedge", "Edge"),
        ("firefox", "Firefox"),
        ("opera", "Opera"),
        ("brave", "Brave"),
        ("vivaldi", "Vivaldi"),
        ("telegram", "Telegram"),
        ("zune", "Media Player"),
    ];
    for (needle, label) in known {
        if lower.contains(needle) {
            return label.to_string();
        }
    }

    let base = raw
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(raw)
        .split('!')
        .next()
        .unwrap_or(raw)
        .trim_end_matches(".exe")
        .trim_end_matches(".EXE")
        .trim();

    if base.is_empty() {
        "Music".to_string()
    } else {
        base.to_string()
    }
}
