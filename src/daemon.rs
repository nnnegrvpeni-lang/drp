use crate::config::{default_config_path, Config};
use crate::icon::generate_app_icon_rgba;
use crate::ipc::{bind_loopback, remove_port_file, write_port_file, IpcRequest, IpcResponse};
use crate::worker::RpcWorker;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::Duration;
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{
    Icon as TrayIconImg, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
};
use windows::core::HSTRING;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HANDLE, LPARAM, WPARAM};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentThreadId};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, FindWindowW, GetMessageW, PostThreadMessageW, SetForegroundWindow,
    ShowWindow, TranslateMessage, MSG, SW_RESTORE, WM_QUIT, WM_USER,
};

pub const GUI_WINDOW_TITLE: &str = "drp — Музыка в Discord";
const DAEMON_MUTEX_NAME: &str = "Local\\drp_music_daemon_v1";
const WM_SYNC_PAUSE_LABEL: u32 = WM_USER + 10;

pub struct MutexGuardHandle(HANDLE);
impl Drop for MutexGuardHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

pub fn try_acquire_daemon_mutex() -> Option<MutexGuardHandle> {
    let name = HSTRING::from(DAEMON_MUTEX_NAME);
    unsafe {
        let handle = CreateMutexW(None, false, &name).ok()?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = windows::Win32::Foundation::CloseHandle(handle);
            None
        } else {
            Some(MutexGuardHandle(handle))
        }
    }
}

pub fn focus_existing_gui() -> bool {
    let title = HSTRING::from(GUI_WINDOW_TITLE);
    unsafe {
        if let Ok(hwnd) = FindWindowW(None, &title) {
            if !hwnd.0.is_null() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
                return true;
            }
        }
    }
    false
}

pub fn spawn_gui_process() {
    if focus_existing_gui() {
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = Command::new(exe).arg("--gui").spawn();
    }
}

pub fn spawn_daemon_process() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = Command::new(exe).arg("--daemon").spawn();
    }
}

pub fn run_daemon() {
    let Some(_mutex) = try_acquire_daemon_mutex() else {
        return;
    };

    let config_path = default_config_path();
    let mut cfg = Config::load_or_create(&config_path).unwrap_or_default();
    cfg.mode = crate::config::Mode::Auto;

    let worker = Arc::new(Mutex::new(RpcWorker::spawn(cfg)));
    let stop_flag = Arc::new(AtomicBool::new(false));
    let main_tid = unsafe { GetCurrentThreadId() };

    // 1. Локальный IPC сервер для общения с GUI-окном
    if let Ok((listener, port)) = bind_loopback() {
        write_port_file(port);
        let _ = listener.set_nonblocking(true);
        let worker_ipc = Arc::clone(&worker);
        let stop_ipc = Arc::clone(&stop_flag);
        let cfg_path_ipc = config_path.clone();

        thread::spawn(move || {
            while !stop_ipc.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        handle_ipc_client(stream, &worker_ipc, &cfg_path_ipc, main_tid);
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(35));
                    }
                    Err(_) => break,
                }
            }
        });
    }

    // 2. Системный трей
    let open_id = MenuId::new("open");
    let pause_id = MenuId::new("pause");
    let quit_id = MenuId::new("quit");

    let open_item = MenuItem::with_id(open_id.clone(), "Открыть окно", true, None);
    let pause_item = MenuItem::with_id(pause_id.clone(), "Пауза статуса", true, None);
    let quit_item = MenuItem::with_id(quit_id.clone(), "Выход", true, None);

    let menu = Menu::new();
    let _ = menu.append(&open_item);
    let _ = menu.append(&pause_item);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&quit_item);

    let (rgba, w, h) = generate_app_icon_rgba();
    let _tray = TrayIconImg::from_rgba(rgba, w, h).ok().and_then(|icon| {
        TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("drp — Музыка в Discord")
            .with_icon(icon)
            .with_menu_on_left_click(false)
            .build()
            .ok()
    });

    TrayIconEvent::set_event_handler(Some(move |event| {
        let should_open = matches!(
            event,
            TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } | TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
        );
        if should_open {
            spawn_gui_process();
        }
    }));

    let worker_menu = Arc::clone(&worker);
    MenuEvent::set_event_handler(Some(Arc::new(
        move |event: tray_icon::menu::MenuEvent| {
            if event.id == open_id {
                spawn_gui_process();
            } else if event.id == pause_id {
                if let Ok(w) = worker_menu.lock() {
                    let next = !w.is_paused();
                    w.set_paused(next);
                    unsafe {
                        let _ = PostThreadMessageW(
                            main_tid,
                            WM_SYNC_PAUSE_LABEL,
                            WPARAM(next as usize),
                            LPARAM(0),
                        );
                    }
                }
            } else if event.id == quit_id {
                unsafe {
                    let _ = PostThreadMessageW(main_tid, WM_QUIT, WPARAM(0), LPARAM(0));
                }
            }
        },
    )));

    // 3. Нативный цикл сообщений Win32 (0% CPU в простое, без OpenGL и GUI-аллокаций)
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_SYNC_PAUSE_LABEL {
                let paused = msg.wParam.0 != 0;
                pause_item.set_text(if paused {
                    "Возобновить статус"
                } else {
                    "Пауза статуса"
                });
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    stop_flag.store(true, Ordering::SeqCst);
    remove_port_file();
    if let Ok(mut w) = worker.lock() {
        w.shutdown();
    }
}

fn handle_ipc_client(
    mut stream: TcpStream,
    worker: &Arc<Mutex<RpcWorker>>,
    cfg_path: &PathBuf,
    main_tid: u32,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(800)));

    let mut line = String::new();
    let Ok(clone_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(clone_stream);
    if reader.read_line(&mut line).is_err() {
        return;
    }

    let resp = match serde_json::from_str::<IpcRequest>(line.trim()) {
        Ok(IpcRequest::GetState) => {
            if let Ok(w) = worker.lock() {
                IpcResponse::State {
                    config: w.config_snapshot(),
                    status: w.snapshot(),
                }
            } else {
                IpcResponse::Err("Worker lock error".to_string())
            }
        }
        Ok(IpcRequest::UpdateConfig { config, save }) => {
            let save_res = if save {
                config.save_pretty(cfg_path)
            } else {
                Ok(())
            };
            if let Ok(w) = worker.lock() {
                w.update_config(config);
            }
            match save_res {
                Ok(()) => IpcResponse::Ok,
                Err(e) => IpcResponse::Err(e),
            }
        }
        Ok(IpcRequest::SetPaused(paused)) => {
            if let Ok(w) = worker.lock() {
                w.set_paused(paused);
            }
            unsafe {
                let _ = PostThreadMessageW(
                    main_tid,
                    WM_SYNC_PAUSE_LABEL,
                    WPARAM(paused as usize),
                    LPARAM(0),
                );
            }
            IpcResponse::Ok
        }
        Ok(IpcRequest::Quit) => {
            unsafe {
                let _ = PostThreadMessageW(main_tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            IpcResponse::Ok
        }
        Err(e) => IpcResponse::Err(format!("Bad IPC request: {e}")),
    };

    if let Ok(encoded) = serde_json::to_string(&resp) {
        let _ = stream.write_all(format!("{encoded}\n").as_bytes());
        let _ = stream.flush();
    }
}
