#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod cover;
mod daemon;
mod icon;
mod icons;
mod ipc;
mod media;
mod rpc;
mod worker;

use app::DrpApp;
use config::{default_config_path, Config};
use daemon::{focus_existing_gui, run_daemon, spawn_daemon_process, GUI_WINDOW_TITLE};
use eframe::egui;
use icon::generate_app_icon_rgba;
use ipc::{ipc_call, wait_for_daemon, IpcRequest, IpcResponse};
use std::sync::Arc;
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|a| a == "--daemon") {
        run_daemon();
        return;
    }

    if args.iter().any(|a| a == "--minimized" || a == "-m") {
        run_daemon();
        return;
    }

    let only_gui = args.iter().any(|a| a == "--gui");

    if !only_gui {
        let cfg = Config::load_or_create(&default_config_path()).unwrap_or_default();
        if !matches!(ipc_call(&IpcRequest::GetState), Ok(IpcResponse::State { .. })) {
            spawn_daemon_process();
            let _ = wait_for_daemon(Duration::from_secs(3));
        }
        if cfg.start_minimized {
            return;
        }
    }

    if focus_existing_gui() {
        return;
    }

    let _ = run_gui();
}

fn run_gui() -> eframe::Result<()> {
    let (cfg, status) = match ipc_call(&IpcRequest::GetState) {
        Ok(IpcResponse::State { config, status }) => (config, status),
        _ => (
            Config::load_or_create(&default_config_path()).unwrap_or_default(),
            Default::default(),
        ),
    };

    let (rgba, width, height) = generate_app_icon_rgba();
    let viewport = egui::ViewportBuilder::default()
        .with_title(GUI_WINDOW_TITLE)
        .with_inner_size([560.0, 640.0])
        .with_min_inner_size([460.0, 500.0])
        .with_icon(Arc::new(egui::IconData {
            rgba,
            width,
            height,
        }));

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "drp",
        options,
        Box::new(move |cc| Ok(Box::new(DrpApp::new(cc, cfg, status)))),
    )
}
