use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
use winreg::RegKey;

/// Встроенный общий Discord Application ID (работает для всех пользователей из коробки).
pub const DEFAULT_CLIENT_ID: &str = "1577754520266608753";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Auto,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum StatusDisplay {
    /// "Слушает <название трека>"
    #[default]
    Details,
    /// "Слушает <исполнитель>"
    State,
    /// "Слушает <название приложения>"
    Name,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct TrackFields {
    /// Своё название трека
    pub title: Option<String>,
    /// Свой исполнитель
    pub artist: Option<String>,
    /// Своё превью: прямая ссылка https://... или ключ ассета из Discord Developer Portal
    pub preview: Option<String>,
    /// Текст при наведении на большое превью
    pub preview_text: Option<String>,
    /// Название источника в статусе ("Слушает <...>")
    pub activity_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ExtrasConfig {
    /// Маленькая иконка в углу превью (URL или ключ ассета)
    pub small_image: Option<String>,
    /// Текст при наведении на маленькую иконку
    pub small_text: Option<String>,
    /// Текст кнопки в профиле (опционально)
    pub button_label: Option<String>,
    /// Ссылка для кнопки в профиле (опционально)
    pub button_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct TrackOverride {
    /// Подстрока в названии трека (без учёта регистра)
    pub match_title: Option<String>,
    /// Подстрока в имени исполнителя (без учёта регистра)
    pub match_artist: Option<String>,
    /// Заменить название трека
    pub title: Option<String>,
    /// Заменить исполнителя
    pub artist: Option<String>,
    /// Заменить превью (URL или ключ ассета)
    pub preview: Option<String>,
    /// Заменить текст при наведении на превью
    pub preview_text: Option<String>,
    /// Заменить название приложения ("Слушает <...>")
    pub activity_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Client ID приложения Discord (по умолчанию используется встроенный общий ID)
    pub client_id: String,
    /// Режим работы: "auto" (читает треки из Windows) или "manual" (только ваш трек и превью)
    pub mode: Mode,
    /// Что показывать в коротком статусе: "details" (трек), "state" (артист), "name" (приложение)
    pub status_display: StatusDisplay,
    /// Показывать ли трек, когда воспроизведение на паузе
    pub show_when_paused: bool,
    /// Показывать ли полоску прогресса трека
    pub show_timestamps: bool,
    /// Искать ли обложку автоматически через iTunes API, если не задано своё превью
    pub auto_cover: bool,
    /// Дефолтное превью (URL или ключ ассета), если нет своего превью и обложка не нашлась
    pub default_preview: Option<String>,
    /// Интервал проверки трека в миллисекундах
    pub poll_interval_ms: u64,
    /// Разрешить только указанные плееры (белый список, например ["Spotify"]). Пустой список = все
    pub app_filter: Vec<String>,
    /// Игнорировать указанные программы (чёрный список, например ["Chrome", "Telegram"])
    pub blocked_apps: Vec<String>,
    /// Не показывать музыку и видео из браузеров (YouTube, сайты и т.д.)
    pub ignore_browsers: bool,
    /// Игнорировать видео (показывать только аудио/музыку, полезно против YouTube/клипов)
    pub ignore_video: bool,
    /// Сворачивать в системный трей при закрытии окна
    pub minimize_to_tray: bool,
    /// Запускать программу сразу свёрнутой в трей
    pub start_minimized: bool,
    /// Данные для ручного режима (не влияют на авто-режим)
    pub manual: TrackFields,
    /// Подмена полей поверх авто-режима (не влияет на ручной режим)
    pub auto_override: TrackFields,
    /// Дополнительные элементы (маленькая иконка и кнопка)
    pub extras: ExtrasConfig,
    /// Персональные правила подмены для конкретных треков
    #[serde(default)]
    pub overrides: Vec<TrackOverride>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            client_id: DEFAULT_CLIENT_ID.to_string(),
            mode: Mode::Auto,
            status_display: StatusDisplay::Details,
            show_when_paused: false,
            show_timestamps: true,
            auto_cover: true,
            default_preview: None,
            poll_interval_ms: 1500,
            app_filter: Vec::new(),
            blocked_apps: Vec::new(),
            ignore_browsers: false,
            ignore_video: false,
            minimize_to_tray: true,
            start_minimized: false,
            manual: TrackFields::default(),
            auto_override: TrackFields::default(),
            extras: ExtrasConfig::default(),
            overrides: Vec::new(),
        }
    }
}

impl Config {
    pub fn effective_client_id(&self) -> &str {
        let trimmed = self.client_id.trim();
        if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
            trimmed
        } else {
            DEFAULT_CLIENT_ID
        }
    }

    pub fn load_or_create(path: &Path) -> Result<Self, String> {
        if !path.exists() {
            let default_cfg = Self::default();
            let _ = default_cfg.save_pretty(path);
            return Ok(default_cfg);
        }

        let raw = fs::read_to_string(path)
            .map_err(|e| format!("Не удалось прочитать {}: {e}", path.display()))?;
        let mut cfg = toml::from_str::<Config>(&raw)
            .map_err(|e| format!("Ошибка в конфиге {}: {e}", path.display()))?;
        if cfg.client_id.trim().is_empty() || cfg.client_id.trim() == "YOUR_DISCORD_CLIENT_ID" {
            cfg.client_id = DEFAULT_CLIENT_ID.to_string();
        }
        Ok(cfg)
    }

    pub fn save_pretty(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        let body = toml::to_string_pretty(self)
            .map_err(|e| format!("Не удалось сериализовать конфиг: {e}"))?;
        let header = "# Конфиг Discord Rich Presence для музыки (drp)\n\n";
        fs::write(path, format!("{header}{body}"))
            .map_err(|e| format!("Не удалось сохранить {}: {e}", path.display()))
    }
}

pub fn default_config_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let beside_exe = dir.join("config.toml");
            if beside_exe.exists() {
                return beside_exe;
            }
        }
    }
    let cwd_cfg = PathBuf::from("config.toml");
    if cwd_cfg.exists() {
        return cwd_cfg;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join("config.toml");
        }
    }
    cwd_cfg
}

pub fn normalize_opt(s: Option<String>) -> Option<String> {
    s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

const RUN_REG_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const AUTOSTART_NAME: &str = "drp_music_rpc";

pub fn is_autostart_enabled() -> bool {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(run_key) = hkcu.open_subkey_with_flags(RUN_REG_PATH, KEY_READ) else {
        return false;
    };
    run_key.get_value::<String, _>(AUTOSTART_NAME).is_ok()
}

pub fn set_autostart(enabled: bool) -> Result<(), String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (run_key, _) = hkcu
        .create_subkey_with_flags(RUN_REG_PATH, KEY_WRITE)
        .map_err(|e| format!("Не удалось открыть реестр автозапуска: {e}"))?;

    if enabled {
        let exe = std::env::current_exe()
            .map_err(|e| format!("Не удалось определить путь к exe: {e}"))?;
        let cmd = format!("\"{}\" --minimized", exe.display());
        run_key
            .set_value(AUTOSTART_NAME, &cmd)
            .map_err(|e| format!("Не удалось включить автозапуск: {e}"))?;
    } else {
        let _ = run_key.delete_value(AUTOSTART_NAME);
    }
    Ok(())
}
