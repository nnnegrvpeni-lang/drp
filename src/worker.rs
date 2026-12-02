use crate::config::{Config, Mode};
use crate::cover::CoverResolver;
use crate::media::{MediaFilter, MediaReader, MediaTrack};
use crate::rpc::{
    resolve_presence, DiscordRpcManager, PresencePayload, RuntimeOverrides, SyncOutcome,
};
use serde::{Deserialize, Serialize};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Condvar, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Storage::FileSystem::{FindClose, FindFirstFileW, WIN32_FIND_DATAW};
use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkerStatus {
    pub discord_connected: bool,
    pub waiting_for_discord: bool,
    pub last_error: Option<String>,
    pub detected_track: Option<MediaTrack>,
    pub active_payload: Option<PresencePayload>,
    pub paused_by_user: bool,
    #[serde(default)]
    pub seen_sources: Vec<String>,
}

struct WorkerInput {
    config: Config,
    paused_by_user: bool,
    generation: u64,
}

pub struct RpcWorker {
    input: Arc<(Mutex<WorkerInput>, Condvar)>,
    status: Arc<Mutex<WorkerStatus>>,
    stop_flag: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl RpcWorker {
    pub fn spawn(initial_config: Config) -> Self {
        let input = Arc::new((
            Mutex::new(WorkerInput {
                config: initial_config,
                paused_by_user: false,
                generation: 1,
            }),
            Condvar::new(),
        ));
        let status = Arc::new(Mutex::new(WorkerStatus::default()));
        let stop_flag = Arc::new(AtomicBool::new(false));

        let input_bg = Arc::clone(&input);
        let status_bg = Arc::clone(&status);
        let stop_bg = Arc::clone(&stop_flag);

        let handle = thread::spawn(move || {
            run_worker_loop(input_bg, status_bg, stop_bg);
        });

        Self {
            input,
            status,
            stop_flag,
            handle: Some(handle),
        }
    }

    pub fn update_config(&self, config: Config) {
        let (lock, cvar) = &*self.input;
        if let Ok(mut guard) = lock.lock() {
            guard.config = config;
            guard.generation = guard.generation.wrapping_add(1);
            cvar.notify_all();
        }
    }

    pub fn set_paused(&self, paused: bool) {
        let (lock, cvar) = &*self.input;
        if let Ok(mut guard) = lock.lock() {
            guard.paused_by_user = paused;
            guard.generation = guard.generation.wrapping_add(1);
            cvar.notify_all();
        }
    }

    pub fn is_paused(&self) -> bool {
        self.input.0.lock().map(|g| g.paused_by_user).unwrap_or(false)
    }

    pub fn config_snapshot(&self) -> Config {
        self.input
            .0
            .lock()
            .map(|g| g.config.clone())
            .unwrap_or_default()
    }

    pub fn snapshot(&self) -> WorkerStatus {
        self.status
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn shutdown(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        let (_, cvar) = &*self.input;
        cvar.notify_all();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for RpcWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn discord_ipc_pipe_exists() -> bool {
    let mut data = WIN32_FIND_DATAW::default();
    unsafe {
        match FindFirstFileW(w!(r"\\.\pipe\discord-ipc-*"), &mut data) {
            Ok(handle) => {
                let _ = FindClose(handle);
                true
            }
            Err(_) => false,
        }
    }
}

fn trim_working_set() {
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

fn run_worker_loop(
    input: Arc<(Mutex<WorkerInput>, Condvar)>,
    status: Arc<Mutex<WorkerStatus>>,
    stop_flag: Arc<AtomicBool>,
) {
    let mut media_reader = MediaReader::new();
    let mut cover_resolver: Option<CoverResolver> = None;
    let initial_cid = input
        .0
        .lock()
        .map(|g| g.config.effective_client_id().to_string())
        .unwrap_or_default();
    let mut rpc = DiscordRpcManager::new(initial_cid);

    let rt = RuntimeOverrides::default();
    let mut last_track: Option<MediaTrack> = None;
    let mut idle_trimmed = false;

    while !stop_flag.load(Ordering::SeqCst) {
        let (cfg, paused, epoch) = {
            let guard = match input.0.lock() {
                Ok(g) => g,
                Err(_) => break,
            };
            (guard.config.clone(), guard.paused_by_user, guard.generation)
        };

        // Пока Discord не запущен — ничего не читаем с ПК (ни SMTC, ни сеть)
        let wait_dur = if !discord_ipc_pipe_exists() {
            if !idle_trimmed || rpc.is_connected() {
                rpc.disconnect_quiet();
                media_reader.reset();
                cover_resolver = None;
                last_track = None;
                if let Ok(mut st) = status.lock() {
                    st.discord_connected = false;
                    st.waiting_for_discord = true;
                    st.last_error = None;
                    st.detected_track = None;
                    st.active_payload = None;
                    st.paused_by_user = paused;
                    st.seen_sources.clear();
                }
                trim_working_set();
                idle_trimmed = true;
            } else if let Ok(mut st) = status.lock() {
                st.paused_by_user = paused;
            }
            Duration::from_millis(4_000)
        } else {
            idle_trimmed = false;

            let mut smtc_err: Option<String> = None;
            let mut seen_sources: Vec<String> = Vec::new();
            if paused {
                media_reader.reset();
                last_track = None;
            } else if cfg.mode == Mode::Auto {
                let filter = MediaFilter {
                    allow_apps: &cfg.app_filter,
                    blocked_apps: &cfg.blocked_apps,
                    ignore_browsers: cfg.ignore_browsers,
                    ignore_video: cfg.ignore_video,
                };
                match media_reader.current_track(&filter) {
                    Ok((t, sources)) => {
                        last_track = t;
                        seen_sources = sources;
                    }
                    Err(e) => smtc_err = Some(e),
                }
            }

            let desired = if paused {
                None
            } else {
                let resolver = cover_resolver.get_or_insert_with(CoverResolver::new);
                resolve_presence(&cfg, last_track.as_ref(), &rt, resolver)
            };

            let client_id = cfg.effective_client_id();
            let (waiting, rpc_err) = match rpc.sync(client_id, desired.as_ref()) {
                Ok(SyncOutcome::WaitingForDiscord) => (true, None),
                Ok(SyncOutcome::Updated | SyncOutcome::Cleared | SyncOutcome::Unchanged) => {
                    (false, None)
                }
                Err(e) => (false, Some(e)),
            };

            if let Ok(mut st) = status.lock() {
                st.discord_connected = rpc.is_connected();
                st.waiting_for_discord = waiting;
                st.last_error = rpc_err.or(smtc_err);
                st.detected_track = last_track.clone();
                st.active_payload = desired;
                st.paused_by_user = paused;
                for src in seen_sources {
                    if !st.seen_sources.contains(&src) {
                        st.seen_sources.push(src);
                    }
                }
            }

            Duration::from_millis(cfg.poll_interval_ms.clamp(500, 30_000))
        };

        let deadline = Instant::now() + wait_dur;
        let (lock, cvar) = &*input;
        if let Ok(mut guard) = lock.lock() {
            while !stop_flag.load(Ordering::SeqCst) && guard.generation == epoch {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let (new_guard, wait_res) = match cvar.wait_timeout(guard, remaining) {
                    Ok(res) => res,
                    Err(e) => e.into_inner(),
                };
                guard = new_guard;
                if wait_res.timed_out() {
                    break;
                }
            }
        }
    }

    rpc.disconnect();
}
