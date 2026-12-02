use crate::config::{
    is_autostart_enabled, normalize_opt, set_autostart, Config, Mode, StatusDisplay, TrackFields,
    TrackOverride, DEFAULT_CLIENT_ID,
};
use crate::icons::{
    svg_image, SVG_CLOSE, SVG_DISC, SVG_HEADPHONES, SVG_LIST, SVG_MUSIC, SVG_PAUSE, SVG_PLAY,
    SVG_PLUS, SVG_POWER, SVG_RESET, SVG_SAVE, SVG_SLIDERS, SVG_TRASH,
};
use crate::ipc::{ipc_call, IpcRequest, IpcResponse};
use crate::media::unix_now_ms;
use crate::worker::WorkerStatus;
use eframe::egui;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Main,
    Rules,
    Settings,
}

#[derive(Default)]
struct TrackBuffers {
    title: String,
    artist: String,
    preview: String,
    preview_text: String,
    activity_name: String,
}

impl TrackBuffers {
    fn from_fields(f: &TrackFields) -> Self {
        Self {
            title: f.title.clone().unwrap_or_default(),
            artist: f.artist.clone().unwrap_or_default(),
            preview: f.preview.clone().unwrap_or_default(),
            preview_text: f.preview_text.clone().unwrap_or_default(),
            activity_name: f.activity_name.clone().unwrap_or_default(),
        }
    }

    fn to_fields(&self) -> TrackFields {
        TrackFields {
            title: normalize_opt(Some(self.title.clone())),
            artist: normalize_opt(Some(self.artist.clone())),
            preview: normalize_opt(Some(self.preview.clone())),
            preview_text: normalize_opt(Some(self.preview_text.clone())),
            activity_name: normalize_opt(Some(self.activity_name.clone())),
        }
    }

    fn clear(&mut self) {
        self.title.clear();
        self.artist.clear();
        self.preview.clear();
        self.preview_text.clear();
        self.activity_name.clear();
    }
}

pub struct DrpApp {
    config: Config,
    status: Arc<Mutex<WorkerStatus>>,
    daemon_alive: Arc<AtomicBool>,
    stop_poller: Arc<AtomicBool>,
    cmd_tx: mpsc::Sender<IpcRequest>,

    tab: Tab,
    manual_buf: TrackBuffers,
    auto_buf: TrackBuffers,
    small_image_buf: String,
    small_text_buf: String,
    button_label_buf: String,
    button_url_buf: String,
    default_preview_buf: String,
    app_filter_buf: String,
    blocked_apps_buf: String,
    client_id_buf: String,

    autostart_enabled: bool,
    paused_by_user: bool,
    dirty: bool,
    toast: Option<(String, bool, Instant)>,
    force_quit_daemon: bool,
}

impl DrpApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        initial_config: Config,
        initial_status: WorkerStatus,
    ) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        apply_discord_theme(&cc.egui_ctx);

        let status = Arc::new(Mutex::new(initial_status.clone()));
        let daemon_alive = Arc::new(AtomicBool::new(true));
        let stop_poller = Arc::new(AtomicBool::new(false));
        let (cmd_tx, cmd_rx) = mpsc::channel::<IpcRequest>();

        spawn_ipc_bridge(
            cc.egui_ctx.clone(),
            Arc::clone(&status),
            Arc::clone(&daemon_alive),
            Arc::clone(&stop_poller),
            cmd_rx,
        );

        Self {
            manual_buf: TrackBuffers::from_fields(&initial_config.manual),
            auto_buf: TrackBuffers::from_fields(&initial_config.auto_override),
            small_image_buf: initial_config.extras.small_image.clone().unwrap_or_default(),
            small_text_buf: initial_config.extras.small_text.clone().unwrap_or_default(),
            button_label_buf: initial_config.extras.button_label.clone().unwrap_or_default(),
            button_url_buf: initial_config.extras.button_url.clone().unwrap_or_default(),
            default_preview_buf: initial_config.default_preview.clone().unwrap_or_default(),
            app_filter_buf: initial_config.app_filter.join(", "),
            blocked_apps_buf: initial_config.blocked_apps.join(", "),
            client_id_buf: initial_config.client_id.clone(),
            paused_by_user: initial_status.paused_by_user,
            config: initial_config,
            status,
            daemon_alive,
            stop_poller,
            cmd_tx,
            tab: Tab::Main,
            autostart_enabled: is_autostart_enabled(),
            dirty: false,
            toast: None,
            force_quit_daemon: false,
        }
    }

    fn set_toast(&mut self, msg: impl Into<String>, is_err: bool) {
        self.toast = Some((msg.into(), is_err, Instant::now()));
    }

    fn sync_buffers_to_config(&mut self) {
        self.config.manual = self.manual_buf.to_fields();
        self.config.auto_override = self.auto_buf.to_fields();
        self.config.extras.small_image = normalize_opt(Some(self.small_image_buf.clone()));
        self.config.extras.small_text = normalize_opt(Some(self.small_text_buf.clone()));
        self.config.extras.button_label = normalize_opt(Some(self.button_label_buf.clone()));
        self.config.extras.button_url = normalize_opt(Some(self.button_url_buf.clone()));
        self.config.default_preview = normalize_opt(Some(self.default_preview_buf.clone()));

        self.config.app_filter = self
            .app_filter_buf
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        self.config.blocked_apps = self
            .blocked_apps_buf
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        let cid = self.client_id_buf.trim().to_string();
        if !cid.is_empty() && cid.chars().all(|c| c.is_ascii_digit()) {
            self.config.client_id = cid;
        }
    }

    fn push_config_live(&mut self) {
        self.sync_buffers_to_config();
        let _ = self.cmd_tx.send(IpcRequest::UpdateConfig {
            config: self.config.clone(),
            save: false,
        });
        self.dirty = true;
    }

    fn save_config(&mut self) {
        self.sync_buffers_to_config();
        match ipc_call(&IpcRequest::UpdateConfig {
            config: self.config.clone(),
            save: true,
        }) {
            Ok(IpcResponse::Ok) => {
                self.dirty = false;
                self.set_toast("Сохранено", false);
            }
            Ok(IpcResponse::Err(e)) | Err(e) => self.set_toast(e, true),
            _ => {}
        }
    }

    fn toggle_pause(&mut self) {
        self.paused_by_user = !self.paused_by_user;
        let _ = self.cmd_tx.send(IpcRequest::SetPaused(self.paused_by_user));
    }

    fn reset_active_mode_fields(&mut self) {
        match self.config.mode {
            Mode::Manual => self.manual_buf.clear(),
            Mode::Auto => self.auto_buf.clear(),
        }
        self.small_image_buf.clear();
        self.small_text_buf.clear();
        self.button_label_buf.clear();
        self.button_url_buf.clear();
        self.push_config_live();
        self.set_toast("Поля очищены", false);
    }
}

impl eframe::App for DrpApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.daemon_alive.load(Ordering::SeqCst) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let status = self
            .status
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        self.paused_by_user = status.paused_by_user;

        if status
            .active_payload
            .as_ref()
            .and_then(|p| p.end_unix_ms)
            .is_some()
        {
            ui.ctx()
                .request_repaint_after(Duration::from_millis(500));
        }

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(egui::Color32::from_rgb(30, 31, 34))
                    .inner_margin(egui::Margin::same(16)),
            )
            .show(ui, |ui| {
                self.render_header(ui, &status);
                ui.add_space(10.0);
                self.render_tabs(ui);
                ui.add_space(10.0);

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.tab {
                        Tab::Main => self.render_main_tab(ui, &status),
                        Tab::Rules => self.render_rules_tab(ui, &status),
                        Tab::Settings => self.render_settings_tab(ui, &status),
                    });
            });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop_poller.store(true, Ordering::SeqCst);
        if self.force_quit_daemon || !self.config.minimize_to_tray {
            let _ = ipc_call(&IpcRequest::Quit);
        }
    }
}

fn spawn_ipc_bridge(
    ctx: egui::Context,
    status: Arc<Mutex<WorkerStatus>>,
    daemon_alive: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    cmd_rx: mpsc::Receiver<IpcRequest>,
) {
    thread::spawn(move || {
        let mut last_poll = Instant::now() - Duration::from_secs(5);
        while !stop_flag.load(Ordering::SeqCst) {
            let mut needs_poll = false;
            while let Ok(req) = cmd_rx.try_recv() {
                let _ = ipc_call(&req);
                needs_poll = true;
            }

            if needs_poll || last_poll.elapsed() >= Duration::from_millis(450) {
                last_poll = Instant::now();
                match ipc_call(&IpcRequest::GetState) {
                    Ok(IpcResponse::State { status: st, .. }) => {
                        if let Ok(mut guard) = status.lock() {
                            *guard = st;
                        }
                        ctx.request_repaint();
                    }
                    Err(_) => {
                        daemon_alive.store(false, Ordering::SeqCst);
                        ctx.request_repaint();
                        break;
                    }
                    _ => {}
                }
            }

            thread::sleep(Duration::from_millis(50));
        }
    });
}

impl DrpApp {
    fn render_header(&mut self, ui: &mut egui::Ui, status: &WorkerStatus) {
        ui.horizontal(|ui| {
            ui.horizontal(|ui| {
                ui.add(svg_image(
                    "bytes://music_hdr.svg",
                    SVG_MUSIC,
                    18.0,
                    egui::Color32::from_rgb(181, 186, 193),
                ));
                ui.label(
                    egui::RichText::new("drp")
                        .size(18.0)
                        .strong()
                        .color(egui::Color32::WHITE),
                );
            });

            ui.add_space(6.0);
            let (status_col, status_text) = if status.paused_by_user {
                (egui::Color32::from_rgb(240, 178, 50), "На паузе")
            } else if status.discord_connected {
                (egui::Color32::from_rgb(181, 186, 193), "Подключён к Discord")
            } else if status.waiting_for_discord {
                (egui::Color32::from_rgb(240, 178, 50), "Ожидание Discord")
            } else {
                (egui::Color32::from_rgb(148, 155, 164), "Отключён")
            };

            egui::Frame::new()
                .fill(egui::Color32::from_rgb(43, 45, 49))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(svg_image(
                            "bytes://headphones_hdr.svg",
                            SVG_HEADPHONES,
                            13.0,
                            status_col,
                        ));
                        ui.label(egui::RichText::new(status_text).size(12.0).color(status_col));
                    });
                });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (icon_uri, icon_bytes, pause_text) = if self.paused_by_user {
                    ("bytes://play_hdr.svg", SVG_PLAY, "Включить")
                } else {
                    ("bytes://pause_hdr.svg", SVG_PAUSE, "Пауза")
                };
                if icon_button(
                    ui,
                    icon_uri,
                    icon_bytes,
                    pause_text,
                    egui::Color32::from_rgb(43, 45, 49),
                    egui::Color32::from_rgb(219, 222, 225),
                )
                .clicked()
                {
                    self.toggle_pause();
                }

                if let Some((ref msg, is_err, ts)) = self.toast {
                    if ts.elapsed().as_secs() < 4 {
                        let col = if is_err {
                            egui::Color32::from_rgb(242, 63, 67)
                        } else {
                            egui::Color32::from_rgb(181, 186, 193)
                        };
                        ui.label(egui::RichText::new(msg).size(12.0).color(col));
                    }
                }
            });
        });

        if let Some(ref err) = status.last_error {
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(egui::Color32::from_rgba_unmultiplied(242, 63, 67, 35))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(format!("Ошибка: {err}"))
                            .size(12.0)
                            .color(egui::Color32::from_rgb(255, 140, 142)),
                    );
                });
        }
    }

    fn render_tabs(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            for (tab, uri, svg, label) in [
                (Tab::Main, "bytes://tab_disc.svg", SVG_DISC, "Главная"),
                (Tab::Rules, "bytes://tab_list.svg", SVG_LIST, "Правила треков"),
                (Tab::Settings, "bytes://tab_sliders.svg", SVG_SLIDERS, "Настройки"),
            ] {
                let selected = self.tab == tab;
                let fill = if selected {
                    egui::Color32::from_rgb(88, 101, 242)
                } else {
                    egui::Color32::from_rgb(43, 45, 49)
                };
                let text_col = if selected {
                    egui::Color32::WHITE
                } else {
                    egui::Color32::from_rgb(181, 186, 193)
                };
                if icon_button(ui, uri, svg, label, fill, text_col).clicked() {
                    self.tab = tab;
                }
            }
        });
    }

    fn render_main_tab(&mut self, ui: &mut egui::Ui, status: &WorkerStatus) {
        card_frame().show(ui, |ui| {
            ui.label(
                egui::RichText::new("СЕЙЧАС В DISCORD")
                    .size(11.0)
                    .strong()
                    .color(egui::Color32::from_rgb(148, 155, 164)),
            );
            ui.add_space(8.0);

            if let Some(ref payload) = status.active_payload {
                ui.horizontal(|ui| {
                    render_preview_thumb(ui, payload.large_image.as_deref());
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.set_max_width(ui.available_width());
                        let src = payload.activity_name.as_deref().unwrap_or("Music");
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(format!("Слушает {src}"))
                                    .size(12.0)
                                    .color(egui::Color32::from_rgb(181, 186, 193)),
                            )
                            .truncate(),
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&payload.title)
                                    .size(16.0)
                                    .strong()
                                    .color(egui::Color32::WHITE),
                            )
                            .truncate(),
                        );
                        if let Some(ref artist) = payload.artist {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(artist)
                                        .size(13.5)
                                        .color(egui::Color32::from_rgb(219, 222, 225)),
                                )
                                .truncate(),
                            );
                        }
                        if let Some(ref ltext) = payload.large_text {
                            if ltext != &payload.title {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(ltext)
                                            .size(12.0)
                                            .color(egui::Color32::from_rgb(148, 155, 164)),
                                    )
                                    .truncate(),
                                );
                            }
                        }

                        if let (Some(start), Some(end)) =
                            (payload.start_unix_ms, payload.end_unix_ms)
                        {
                            let total = (end - start).max(1);
                            let elapsed = (unix_now_ms() - start).clamp(0, total);
                            let frac = (elapsed as f32 / total as f32).clamp(0.0, 1.0);
                            ui.add_space(6.0);
                            paint_progress_bar(ui, ui.available_width().min(280.0), frac);
                            ui.add_space(2.0);
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} / {}",
                                    fmt_mmss(elapsed),
                                    fmt_mmss(total)
                                ))
                                .size(11.0)
                                .color(egui::Color32::from_rgb(148, 155, 164)),
                            );
                        }
                    });
                });
            } else {
                ui.label(
                    egui::RichText::new(if status.paused_by_user {
                        "Статус поставлен на паузу."
                    } else if status.waiting_for_discord {
                        "Ожидание запуска Discord — мониторинг отключён, ничего с ПК не читается."
                    } else if self.config.mode == Mode::Auto {
                        "Сейчас ничего не играет (или плеер на паузе)."
                    } else {
                        "Введите название трека в полях ниже."
                    })
                    .size(13.0)
                    .color(egui::Color32::from_rgb(148, 155, 164)),
                );
            }

            if let Some(ref t) = status.detected_track {
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);
                let artist_disp = if t.artist.is_empty() {
                    "—"
                } else {
                    t.artist.as_str()
                };
                ui.horizontal(|ui| {
                    let (uri, svg) = if t.is_playing {
                        ("bytes://smtc_play.svg", SVG_PLAY)
                    } else {
                        ("bytes://smtc_pause.svg", SVG_PAUSE)
                    };
                    ui.add(svg_image(
                        uri,
                        svg,
                        12.0,
                        egui::Color32::from_rgb(148, 155, 164),
                    ));
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!(
                                "[{}] {} — {}",
                                t.source_name, t.title, artist_disp
                            ))
                            .size(12.0)
                            .color(egui::Color32::from_rgb(148, 155, 164)),
                        )
                        .truncate(),
                    );
                });
            }
        });

        ui.add_space(10.0);

        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Название и превью")
                        .size(15.0)
                        .strong()
                        .color(egui::Color32::WHITE),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut mode = self.config.mode;
                    if ui
                        .selectable_label(mode == Mode::Manual, "Ручной")
                        .clicked()
                    {
                        mode = Mode::Manual;
                    }
                    if ui
                        .selectable_label(mode == Mode::Auto, "Авто (Windows)")
                        .clicked()
                    {
                        mode = Mode::Auto;
                    }
                    if mode != self.config.mode {
                        self.config.mode = mode;
                        self.push_config_live();
                    }
                });
            });

            let hint_mode = if self.config.mode == Mode::Auto {
                "Авто-режим берёт трек и обложку из Windows. Поля ниже — только если нужно что-то подменить поверх."
            } else {
                "Ручной режим показывает только ваши данные ниже (поля не пересекаются с авто-режимом)."
            };
            ui.label(
                egui::RichText::new(hint_mode)
                    .size(12.0)
                    .color(egui::Color32::from_rgb(148, 155, 164)),
            );
            ui.add_space(8.0);

            let active_buf = match self.config.mode {
                Mode::Manual => &mut self.manual_buf,
                Mode::Auto => &mut self.auto_buf,
            };

            let mut changed = false;
            changed |= clearable_field(
                ui,
                "Название трека",
                &mut active_buf.title,
                "Например: Ночной вайб",
            );
            changed |= clearable_field(
                ui,
                "Исполнитель",
                &mut active_buf.artist,
                "Например: Lo-Fi Beats",
            );
            changed |= clearable_field(
                ui,
                "Превью (URL / Asset)",
                &mut active_buf.preview,
                "https://... ссылка на картинку или ключ ассета",
            );
            changed |= clearable_field(
                ui,
                "Текст на превью",
                &mut active_buf.preview_text,
                "Подпись при наведении на обложку",
            );
            changed |= clearable_field(
                ui,
                "Источник («Слушает ...»)",
                &mut active_buf.activity_name,
                "Например: Spotify / Мой плеер",
            );

            ui.add_space(4.0);
            ui.collapsing("Дополнительно (маленькая иконка и кнопка в профиле)", |ui| {
                changed |= clearable_field(
                    ui,
                    "Маленькая иконка",
                    &mut self.small_image_buf,
                    "https://... или ключ ассета",
                );
                changed |= clearable_field(
                    ui,
                    "Текст иконки",
                    &mut self.small_text_buf,
                    "Подпись при наведении",
                );
                changed |= clearable_field(
                    ui,
                    "Текст кнопки",
                    &mut self.button_label_buf,
                    "Например: Слушать трек",
                );
                changed |= clearable_field(
                    ui,
                    "Ссылка кнопки",
                    &mut self.button_url_buf,
                    "https://...",
                );
            });

            if changed {
                self.push_config_live();
            }

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let save_label = if self.dirty {
                    "Сохранить*"
                } else {
                    "Сохранить"
                };
                if icon_button(
                    ui,
                    "bytes://save_main.svg",
                    SVG_SAVE,
                    save_label,
                    egui::Color32::from_rgb(88, 101, 242),
                    egui::Color32::WHITE,
                )
                .clicked()
                {
                    self.save_config();
                }

                if icon_button(
                    ui,
                    "bytes://reset_main.svg",
                    SVG_RESET,
                    "Сбросить",
                    egui::Color32::from_rgb(56, 58, 64),
                    egui::Color32::from_rgb(219, 222, 225),
                )
                .clicked()
                {
                    self.reset_active_mode_fields();
                }
            });
        });
    }

    fn render_rules_tab(&mut self, ui: &mut egui::Ui, status: &WorkerStatus) {
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Правила для отдельных треков")
                        .size(15.0)
                        .strong()
                        .color(egui::Color32::WHITE),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_button(
                        ui,
                        "bytes://plus_empty.svg",
                        SVG_PLUS,
                        "Пустое",
                        egui::Color32::from_rgb(56, 58, 64),
                        egui::Color32::from_rgb(219, 222, 225),
                    )
                    .clicked()
                    {
                        self.config.overrides.push(TrackOverride::default());
                        self.push_config_live();
                    }
                    if let Some(ref t) = status.detected_track {
                        if icon_button(
                            ui,
                            "bytes://plus_curr.svg",
                            SVG_PLUS,
                            "Из текущего трека",
                            egui::Color32::from_rgb(88, 101, 242),
                            egui::Color32::WHITE,
                        )
                        .clicked()
                        {
                            self.config.overrides.push(TrackOverride {
                                match_title: Some(t.title.clone()),
                                match_artist: (!t.artist.is_empty()).then(|| t.artist.clone()),
                                title: Some(t.title.clone()),
                                artist: (!t.artist.is_empty()).then(|| t.artist.clone()),
                                preview: None,
                                preview_text: None,
                                activity_name: None,
                            });
                            self.push_config_live();
                        }
                    }
                });
            });

            ui.label(
                egui::RichText::new(
                    "Если название или исполнитель содержит указанный текст, программа подменит трек и превью.",
                )
                .size(12.0)
                .color(egui::Color32::from_rgb(148, 155, 164)),
            );
            ui.add_space(8.0);

            if self.config.overrides.is_empty() {
                ui.label(
                    egui::RichText::new("Пока нет ни одного правила.")
                        .color(egui::Color32::from_rgb(148, 155, 164)),
                );
            }

            let mut to_remove: Option<usize> = None;
            let mut changed = false;

            for (idx, rule) in self.config.overrides.iter_mut().enumerate() {
                ui.add_space(6.0);
                egui::Frame::new()
                    .fill(egui::Color32::from_rgb(35, 37, 41))
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!("Правило #{}", idx + 1))
                                    .strong()
                                    .color(egui::Color32::WHITE),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if icon_button(
                                        ui,
                                        "bytes://trash_rule.svg",
                                        SVG_TRASH,
                                        "Удалить",
                                        egui::Color32::from_rgb(66, 40, 44),
                                        egui::Color32::from_rgb(255, 160, 162),
                                    )
                                    .clicked()
                                    {
                                        to_remove = Some(idx);
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        changed |= opt_edit(ui, "Искать в названии", &mut rule.match_title, "Часть названия");
                        changed |= opt_edit(ui, "Искать в артисте", &mut rule.match_artist, "Часть имени");
                        changed |= opt_edit(ui, "Своё название", &mut rule.title, "Заменить название");
                        changed |= opt_edit(ui, "Свой артист", &mut rule.artist, "Заменить артиста");
                        changed |= opt_edit(ui, "Своё превью", &mut rule.preview, "https://... или asset");
                        changed |= opt_edit(ui, "Свой источник", &mut rule.activity_name, "Слушает ...");
                    });
            }

            if let Some(idx) = to_remove {
                self.config.overrides.remove(idx);
                changed = true;
            }
            if changed {
                self.push_config_live();
            }

            ui.add_space(10.0);
            if icon_button(
                ui,
                "bytes://save_rules.svg",
                SVG_SAVE,
                "Сохранить правила",
                egui::Color32::from_rgb(88, 101, 242),
                egui::Color32::WHITE,
            )
            .clicked()
            {
                self.save_config();
            }
        });
    }

    fn render_settings_tab(&mut self, ui: &mut egui::Ui, status: &WorkerStatus) {
        card_frame().show(ui, |ui| {
            ui.label(
                egui::RichText::new("Поведение и отображение")
                    .size(15.0)
                    .strong()
                    .color(egui::Color32::WHITE),
            );
            ui.add_space(6.0);

            let mut changed = false;
            changed |= ui
                .checkbox(&mut self.config.show_timestamps, "Показывать полоску прогресса трека")
                .changed();
            changed |= ui
                .checkbox(&mut self.config.auto_cover, "Искать обложки автоматически (iTunes API), если не задано своё превью")
                .changed();
            changed |= ui
                .checkbox(&mut self.config.show_when_paused, "Показывать трек даже на паузе")
                .changed();
            changed |= ui
                .checkbox(&mut self.config.minimize_to_tray, "Сворачивать в трей при закрытии окна")
                .changed();
            changed |= ui
                .checkbox(&mut self.config.start_minimized, "Запускать свёрнутым в трей")
                .changed();

            let mut autostart = self.autostart_enabled;
            if ui.checkbox(&mut autostart, "Автозапуск вместе с Windows").changed() {
                match set_autostart(autostart) {
                    Ok(()) => {
                        self.autostart_enabled = autostart;
                        self.set_toast(
                            if autostart {
                                "Автозапуск включён"
                            } else {
                                "Автозапуск отключён"
                            },
                            false,
                        );
                    }
                    Err(e) => self.set_toast(e, true),
                }
            }

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(150.0, 22.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label("Статус в списке");
                    },
                );
                egui::ComboBox::from_id_salt("status_display_combo")
                    .selected_text(match self.config.status_display {
                        StatusDisplay::Details => "Название трека",
                        StatusDisplay::State => "Исполнитель",
                        StatusDisplay::Name => "Имя плеера",
                    })
                    .show_ui(ui, |ui| {
                        changed |= ui
                            .selectable_value(
                                &mut self.config.status_display,
                                StatusDisplay::Details,
                                "Название трека",
                            )
                            .changed();
                        changed |= ui
                            .selectable_value(
                                &mut self.config.status_display,
                                StatusDisplay::State,
                                "Исполнитель",
                            )
                            .changed();
                        changed |= ui
                            .selectable_value(
                                &mut self.config.status_display,
                                StatusDisplay::Name,
                                "Имя плеера",
                            )
                            .changed();
                    });
            });

            ui.add_space(6.0);
            changed |= clearable_field(
                ui,
                "Превью по умолчанию",
                &mut self.default_preview_buf,
                "https://... если обложка не нашлась",
            );

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new("Фильтр источников (YouTube, браузеры, плееры)")
                    .size(14.0)
                    .strong()
                    .color(egui::Color32::WHITE),
            );
            ui.add_space(4.0);

            changed |= ui
                .checkbox(
                    &mut self.config.ignore_browsers,
                    "Не показывать из браузеров (YouTube, сайты и т.д.)",
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.config.ignore_video,
                    "Игнорировать видео (показывать только музыку)",
                )
                .changed();

            ui.add_space(4.0);
            changed |= clearable_field(
                ui,
                "Не показывать из",
                &mut self.blocked_apps_buf,
                "Чёрный список: Chrome, Edge, Telegram",
            );
            changed |= clearable_field(
                ui,
                "Только из программ",
                &mut self.app_filter_buf,
                "Белый список: Spotify, Yandex (пусто = все)",
            );

            if !status.seen_sources.is_empty() {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new("Обнаружено в Windows (нажмите чтобы скрыть):")
                            .size(11.5)
                            .color(egui::Color32::from_rgb(148, 155, 164)),
                    );
                    for src in &status.seen_sources {
                        let is_blocked = self
                            .config
                            .blocked_apps
                            .iter()
                            .any(|b| b.eq_ignore_ascii_case(src));
                        let (fill, text_col, label) = if is_blocked {
                            (
                                egui::Color32::from_rgb(76, 40, 44),
                                egui::Color32::from_rgb(255, 160, 162),
                                format!("{src} (скрыт)"),
                            )
                        } else {
                            (
                                egui::Color32::from_rgb(56, 58, 64),
                                egui::Color32::from_rgb(219, 222, 225),
                                src.clone(),
                            )
                        };
                        let btn = egui::Button::new(
                            egui::RichText::new(label).size(11.5).color(text_col),
                        )
                        .fill(fill)
                        .corner_radius(6.0);
                        if ui.add(btn).clicked() {
                            let mut list: Vec<String> = self
                                .blocked_apps_buf
                                .split(',')
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty())
                                .collect();
                            if is_blocked {
                                list.retain(|b| !b.eq_ignore_ascii_case(src));
                            } else {
                                list.push(src.clone());
                            }
                            self.blocked_apps_buf = list.join(", ");
                            changed = true;
                        }
                    }
                });
            }

            ui.add_space(8.0);
            ui.collapsing("Продвинутое: свой Discord Application ID", |ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "По умолчанию используется встроенный ID ({DEFAULT_CLIENT_ID}) — ничего менять не нужно."
                    ))
                    .size(12.0)
                    .color(egui::Color32::from_rgb(148, 155, 164)),
                );
                ui.horizontal(|ui| {
                    ui.label("Client ID:");
                    if ui.text_edit_singleline(&mut self.client_id_buf).changed() {
                        changed = true;
                    }
                    if ui.button("Сбросить").clicked() {
                        self.client_id_buf = DEFAULT_CLIENT_ID.to_string();
                        changed = true;
                    }
                });
            });

            if changed {
                self.push_config_live();
            }

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if icon_button(
                    ui,
                    "bytes://save_settings.svg",
                    SVG_SAVE,
                    "Сохранить настройки",
                    egui::Color32::from_rgb(88, 101, 242),
                    egui::Color32::WHITE,
                )
                .clicked()
                {
                    self.save_config();
                }

                if icon_button(
                    ui,
                    "bytes://power_exit.svg",
                    SVG_POWER,
                    "Выйти полностью",
                    egui::Color32::from_rgb(56, 58, 64),
                    egui::Color32::from_rgb(219, 222, 225),
                )
                .clicked()
                {
                    self.force_quit_daemon = true;
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
        });
    }
}

fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(egui::Color32::from_rgb(43, 45, 49))
        .corner_radius(10.0)
        .inner_margin(egui::Margin::same(14))
}

fn icon_button(
    ui: &mut egui::Ui,
    uri: &'static str,
    svg: &'static [u8],
    text: &str,
    fill: egui::Color32,
    text_color: egui::Color32,
) -> egui::Response {
    let img = egui::Image::from_bytes(uri, svg)
        .fit_to_exact_size(egui::vec2(14.0, 14.0))
        .tint(text_color);
    let btn = egui::Button::image_and_text(
        img,
        egui::RichText::new(text).size(13.0).color(text_color),
    )
    .fill(fill)
    .corner_radius(7.0);
    ui.add(btn)
}

fn clearable_field(ui: &mut egui::Ui, label: &str, buf: &mut String, hint: &str) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(150.0, 24.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.label(egui::RichText::new(label).color(egui::Color32::from_rgb(219, 222, 225)));
            },
        );

        let input_w = (ui.available_width() - 28.0).max(120.0);
        let edit = egui::TextEdit::singleline(buf)
            .hint_text(hint)
            .desired_width(input_w);
        if ui.add(edit).changed() {
            changed = true;
        }

        if !buf.is_empty() {
            let clear_img = svg_image(
                "bytes://clear_x.svg",
                SVG_CLOSE,
                12.0,
                egui::Color32::from_rgb(181, 186, 193),
            );
            if ui
                .add(egui::Button::image(clear_img).frame(false))
                .on_hover_text("Очистить")
                .clicked()
            {
                buf.clear();
                changed = true;
            }
        }
    });
    changed
}

fn opt_edit(ui: &mut egui::Ui, label: &str, opt: &mut Option<String>, hint: &str) -> bool {
    let mut buf = opt.clone().unwrap_or_default();
    if clearable_field(ui, label, &mut buf, hint) {
        *opt = normalize_opt(Some(buf));
        true
    } else {
        false
    }
}

fn render_preview_thumb(ui: &mut egui::Ui, preview: Option<&str>) {
    let size = egui::vec2(88.0, 88.0);
    if let Some(img) = preview {
        if img.starts_with("http://") || img.starts_with("https://") {
            ui.add(
                egui::Image::from_uri(img)
                    .fit_to_exact_size(size)
                    .corner_radius(10.0),
            );
            return;
        }
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        ui.painter()
            .rect_filled(rect, 10.0, egui::Color32::from_rgb(88, 101, 242));
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            format!("Asset:\n{img}"),
            egui::FontId::proportional(11.0),
            egui::Color32::WHITE,
        );
        return;
    }

    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, 10.0, egui::Color32::from_rgb(56, 58, 64));
    let icon_rect = egui::Rect::from_center_size(rect.center(), egui::vec2(34.0, 34.0));
    svg_image(
        "bytes://music_ph.svg",
        SVG_MUSIC,
        34.0,
        egui::Color32::from_rgb(181, 186, 193),
    )
    .paint_at(ui, icon_rect);
}

fn paint_progress_bar(ui: &mut egui::Ui, width: f32, frac: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 4.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, 2.0, egui::Color32::from_rgb(63, 65, 71));
    let fill_w = (rect.width() * frac.clamp(0.0, 1.0)).max(2.0);
    let fill_rect = egui::Rect::from_min_size(rect.min, egui::vec2(fill_w, rect.height()));
    ui.painter()
        .rect_filled(fill_rect, 2.0, egui::Color32::WHITE);
}

fn fmt_mmss(ms: i64) -> String {
    let secs = (ms / 1000).max(0);
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

fn apply_discord_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = egui::Color32::from_rgb(30, 31, 34);
    visuals.panel_fill = egui::Color32::from_rgb(30, 31, 34);
    visuals.extreme_bg_color = egui::Color32::from_rgb(24, 25, 28);
    visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(56, 58, 64);
    visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(70, 73, 80);
    visuals.widgets.active.bg_fill = egui::Color32::from_rgb(88, 101, 242);
    visuals.selection.bg_fill = egui::Color32::from_rgb(88, 101, 242);
    ctx.set_visuals(visuals);
}
