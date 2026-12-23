//! 任务栏透明后台控制器。
//! 在独立线程中维护 Explorer TAP 会话，界面线程通过消息通道控制并读取状态。

use crate::settings::{self, Settings};
use crate::{capture, contrast::Foreground, sampling, uia, xaml};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;

// 单实例锁：CLI 透明模式与图形界面共用同一个命名互斥体。
pub struct InstanceGuard {
    handle: HANDLE,
}

impl InstanceGuard {
    pub fn acquire() -> Result<Option<Self>, String> {
        let name: Vec<u16> = "Local\\LumaBar.TransparentTaskbar"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }
            .map_err(|error| format!("创建单实例锁失败: {error}"))?;
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Ok(None);
        }
        Ok(Some(Self { handle }))
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskbarPhase {
    Off,
    Connecting,
    On,
    Restoring,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskbarStatus {
    pub desired: bool,
    pub adaptive: bool,
    pub phase: TaskbarPhase,
    pub explorer_pid: Option<u32>,
    pub message: String,
}

impl TaskbarStatus {
    fn initial(settings: Settings) -> Self {
        let active = settings.transparent || settings.adaptive;
        let message = if settings.transparent && settings.adaptive {
            "正在开启透明任务栏与自适应颜色..."
        } else if settings.transparent {
            "正在开启透明任务栏..."
        } else if settings.adaptive {
            "正在开启自适应任务栏颜色..."
        } else {
            "任务栏外观未启用，开启开关即可生效"
        };
        Self {
            desired: active,
            adaptive: settings.adaptive,
            phase: if active {
                TaskbarPhase::Connecting
            } else {
                TaskbarPhase::Off
            },
            explorer_pid: None,
            message: message.to_string(),
        }
    }
}

enum Command {
    Sync,
    Reconnect,
    Shutdown,
}

pub struct TaskbarService {
    commands: Sender<Command>,
    statuses: Receiver<TaskbarStatus>,
    worker: Option<JoinHandle<()>>,
    status: TaskbarStatus,
    desired: Arc<AtomicBool>,
    adaptive: Arc<AtomicBool>,
}

impl TaskbarService {
    pub fn start(tap_dll: PathBuf, initial_settings: Settings) -> Self {
        let (command_tx, command_rx) = mpsc::channel();
        let (status_tx, status_rx) = mpsc::channel();
        // 按上次保存的开关状态启动，首次运行由 Settings 默认值决定。
        let desired = Arc::new(AtomicBool::new(initial_settings.transparent));
        let adaptive = Arc::new(AtomicBool::new(initial_settings.adaptive));
        let initial = TaskbarStatus::initial(initial_settings);
        let _ = status_tx.send(initial.clone());
        let worker_desired = Arc::clone(&desired);
        let worker_adaptive = Arc::clone(&adaptive);
        let worker = thread::spawn(move || {
            worker_main(
                tap_dll,
                command_rx,
                status_tx,
                worker_desired,
                worker_adaptive,
            );
        });
        Self {
            commands: command_tx,
            statuses: status_rx,
            worker: Some(worker),
            status: initial,
            desired,
            adaptive,
        }
    }

    pub fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        self.desired.store(enabled, Ordering::SeqCst);
        let _ = self.commands.send(Command::Sync);
        self.persist()
    }

    pub fn set_adaptive_enabled(&self, enabled: bool) -> Result<(), String> {
        self.adaptive.store(enabled, Ordering::SeqCst);
        let _ = self.commands.send(Command::Sync);
        self.persist()
    }

    pub fn restore_default(&self) -> Result<(), String> {
        self.desired.store(false, Ordering::SeqCst);
        self.adaptive.store(false, Ordering::SeqCst);
        let _ = self.commands.send(Command::Sync);
        self.persist()
    }

    fn persist(&self) -> Result<(), String> {
        settings::save(Settings {
            transparent: self.desired(),
            adaptive: self.adaptive_desired(),
        })
    }

    pub fn reconnect(&self) {
        let _ = self.commands.send(Command::Reconnect);
    }

    pub fn desired(&self) -> bool {
        self.desired.load(Ordering::SeqCst)
    }

    pub fn adaptive_desired(&self) -> bool {
        self.adaptive.load(Ordering::SeqCst)
    }

    pub fn active_desired(&self) -> bool {
        self.desired() || self.adaptive_desired()
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(status) = self.statuses.try_recv() {
            if status != self.status {
                self.status = status;
                changed = true;
            }
        }
        changed
    }

    pub fn status(&self) -> &TaskbarStatus {
        &self.status
    }

    pub fn shutdown(&mut self) {
        self.desired.store(false, Ordering::SeqCst);
        self.adaptive.store(false, Ordering::SeqCst);
        let _ = self.commands.send(Command::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for TaskbarService {
    fn drop(&mut self) {
        if self.worker.is_some() {
            self.shutdown();
        }
    }
}

fn emit_status(
    sender: &Sender<TaskbarStatus>,
    last: &mut Option<TaskbarStatus>,
    status: TaskbarStatus,
) {
    if last.as_ref() != Some(&status) {
        let _ = sender.send(status.clone());
        *last = Some(status);
    }
}

fn stop_session(session: xaml::XamlSession, seq: &mut u64) {
    *seq += 1;
    let _ = session.write_command(*seq, false, None, true, std::process::id());
    let _ = session.wait_for_unadvised(Duration::from_secs(2));
    session.remove_command_file();
}

fn union_element_bounds(
    elements: &[uia::ElementInfo],
    predicate: impl Fn(&uia::ElementInfo) -> bool,
) -> Option<uia::Rect> {
    let mut matching = elements.iter().filter(|element| {
        predicate(element) && element.bounds.width > 0 && element.bounds.height > 0
    });
    let first = matching.next()?;
    let mut left = first.bounds.left;
    let mut top = first.bounds.top;
    let mut right = first.bounds.left + first.bounds.width;
    let mut bottom = first.bounds.top + first.bounds.height;
    for element in matching {
        left = left.min(element.bounds.left);
        top = top.min(element.bounds.top);
        right = right.max(element.bounds.left + element.bounds.width);
        bottom = bottom.max(element.bounds.top + element.bounds.height);
    }
    Some(uia::Rect {
        left,
        top,
        width: right - left,
        height: bottom - top,
    })
}

fn sample_foreground(
    image: &sampling::Image,
    bounds: uia::Rect,
    taskbar: uia::Rect,
) -> Option<Foreground> {
    let local = sampling::Rect::new(
        bounds.left - taskbar.left,
        bounds.top - taskbar.top,
        bounds.width,
        bounds.height,
    );
    let config = sampling::SamplingConfig {
        grid_x: 9,
        grid_y: 5,
        min_samples: 6,
    };
    sampling::sample_region(image, local, &[], config).foreground
}

/// 采样结果：隐藏的任务栏没有可采样的画面，调用方保持上一次颜色即可。
enum AdaptiveSample {
    Captured(Option<xaml::ForegroundCommand>),
    Hidden,
}

/// 自适应采样器：复用 DXGI 捕获会话并缓存时钟/托盘区域矩形。
///
/// 每秒一次的采样只做 GetWindowRect + AcquireNextFrame + 两个小区域的像素读取；
/// 完整的 UIA 枚举（约 300ms）只在任务栏矩形变化时才重新执行。
#[derive(Default)]
struct AdaptiveSampler {
    capturer: Option<capture::ScreenCapturer>,
    taskbar: Option<uia::Rect>,
    clock: Option<uia::Rect>,
    tray: Option<uia::Rect>,
}

impl AdaptiveSampler {
    /// 读取任务栏矩形，必要时刷新缓存布局；隐藏或不可见返回 None。
    fn visible_taskbar(&mut self) -> Option<uia::Rect> {
        let bounds = uia::taskbar_bounds()?;
        // 自动隐藏的任务栏会整体滑出屏幕，此时屏幕上没有任务栏画面可采样。
        if bounds.width <= 0
            || bounds.height <= 0
            || !capture::output_contains(bounds.left, bounds.top)
        {
            return None;
        }
        if self.taskbar != Some(bounds) {
            self.refresh_layout(bounds);
        }
        Some(bounds)
    }

    /// 完整 UIA 枚举，刷新时钟和托盘的区域矩形并重建捕获会话。
    fn refresh_layout(&mut self, taskbar: uia::Rect) {
        self.taskbar = Some(taskbar);
        self.clock = None;
        self.tray = None;
        self.capturer = None;
        let Ok(report) = uia::probe() else {
            return;
        };
        let Some(window) = report
            .taskbars
            .iter()
            .find(|window| window.bounds == taskbar)
        else {
            return;
        };
        self.clock = union_element_bounds(&window.elements, |element| element.is_clock_candidate);
        self.tray = union_element_bounds(&window.elements, |element| {
            element.is_network_like || element.is_volume_like || element.is_battery_like
        });
    }

    fn sample(&mut self) -> AdaptiveSample {
        let Some(taskbar) = self.visible_taskbar() else {
            return AdaptiveSample::Hidden;
        };
        let (Some(clock_bounds), Some(tray_bounds)) = (self.clock, self.tray) else {
            // 布局还没拿到：再枚举一次，仍失败就等下一轮。
            self.refresh_layout(taskbar);
            let (Some(clock_bounds), Some(tray_bounds)) = (self.clock, self.tray) else {
                return AdaptiveSample::Captured(None);
            };
            return self.capture_and_sample(taskbar, clock_bounds, tray_bounds);
        };
        self.capture_and_sample(taskbar, clock_bounds, tray_bounds)
    }

    fn capture_and_sample(
        &mut self,
        taskbar: uia::Rect,
        clock_bounds: uia::Rect,
        tray_bounds: uia::Rect,
    ) -> AdaptiveSample {
        let region = sampling::Rect::new(taskbar.left, taskbar.top, taskbar.width, taskbar.height);
        if self.capturer.is_none() {
            match capture::ScreenCapturer::new(region) {
                Ok(capturer) => self.capturer = Some(capturer),
                Err(_) => return AdaptiveSample::Captured(None),
            }
        }
        let Some(capturer) = self.capturer.as_mut() else {
            return AdaptiveSample::Captured(None);
        };
        let Ok(captured) = capturer.capture(region, 800) else {
            // 显示器拓扑变化（切换分辨率、拔插屏幕）后旧会话会失效，下次重建。
            self.capturer = None;
            return AdaptiveSample::Captured(None);
        };
        let Some(clock) = sample_foreground(&captured.image, clock_bounds, taskbar) else {
            return AdaptiveSample::Captured(None);
        };
        let Some(tray) = sample_foreground(&captured.image, tray_bounds, taskbar) else {
            return AdaptiveSample::Captured(None);
        };
        AdaptiveSample::Captured(Some(xaml::ForegroundCommand {
            tray_white: tray == Foreground::White,
            clock_white: clock == Foreground::White,
        }))
    }
}

fn send_taskbar_mode(
    session: &xaml::XamlSession,
    seq: &mut u64,
    transparent: bool,
    foregrounds: Option<xaml::ForegroundCommand>,
) -> Result<(), String> {
    *seq += 1;
    session.write_command(*seq, transparent, foregrounds, false, std::process::id())
}

fn worker_main(
    tap_dll: PathBuf,
    commands: Receiver<Command>,
    statuses: Sender<TaskbarStatus>,
    transparent_flag: Arc<AtomicBool>,
    adaptive_flag: Arc<AtomicBool>,
) {
    let mut phase = TaskbarPhase::Off;
    let mut explorer_pid: Option<u32> = None;
    let mut message = String::from("任务栏外观未启用，开启开关即可生效");
    let mut session: Option<xaml::XamlSession> = None;
    let mut seq = 0u64;
    let mut next_attempt = Instant::now();
    let mut last_explorer_check = Instant::now();
    let mut last_emitted: Option<TaskbarStatus> = None;
    let mut applied_transparent = false;
    let mut applied_adaptive = false;
    let mut last_foreground: Option<xaml::ForegroundCommand> = None;
    let mut last_sample = Instant::now();
    // 自动隐藏的任务栏没有画面可采样，记录上次是否处于隐藏状态以便弹出时立即重采样。
    let mut sample_hidden = false;
    // 采样器复用 DXGI 捕获会话并缓存 UIA 布局，避免每秒重复付出枚举开销。
    let mut sampler = AdaptiveSampler::default();

    loop {
        let mut shutdown = false;
        let mut reconnect_requested = false;
        while let Ok(command) = commands.try_recv() {
            match command {
                Command::Sync => {}
                Command::Reconnect => reconnect_requested = true,
                Command::Shutdown => shutdown = true,
            }
        }

        let transparent = transparent_flag.load(Ordering::SeqCst);
        let adaptive = adaptive_flag.load(Ordering::SeqCst);
        let desired = transparent || adaptive;

        if shutdown {
            if let Some(active) = session.take() {
                phase = TaskbarPhase::Restoring;
                explorer_pid = None;
                message = "正在恢复 Windows 默认外观...".to_string();
                emit_status(
                    &statuses,
                    &mut last_emitted,
                    TaskbarStatus {
                        desired: false,
                        adaptive: false,
                        phase,
                        explorer_pid,
                        message: message.clone(),
                    },
                );
                stop_session(active, &mut seq);
            }
            phase = TaskbarPhase::Off;
            message = "已恢复 Windows 默认外观".to_string();
            emit_status(
                &statuses,
                &mut last_emitted,
                TaskbarStatus {
                    desired: false,
                    adaptive: false,
                    phase,
                    explorer_pid: None,
                    message,
                },
            );
            break;
        }

        if !desired {
            if let Some(active) = session.take() {
                phase = TaskbarPhase::Restoring;
                explorer_pid = None;
                message = "正在恢复 Windows 默认外观...".to_string();
                emit_status(
                    &statuses,
                    &mut last_emitted,
                    TaskbarStatus {
                        desired: false,
                        adaptive: false,
                        phase,
                        explorer_pid,
                        message: message.clone(),
                    },
                );
                stop_session(active, &mut seq);
                message = "已恢复 Windows 默认外观".to_string();
            } else if phase != TaskbarPhase::Off {
                message = "任务栏外观未启用".to_string();
            }
            phase = TaskbarPhase::Off;
            explorer_pid = None;
            applied_transparent = false;
            applied_adaptive = false;
            last_foreground = None;
        } else {
            if reconnect_requested {
                if let Some(active) = session.take() {
                    phase = TaskbarPhase::Restoring;
                    explorer_pid = None;
                    message = "正在重新连接 Explorer...".to_string();
                    emit_status(
                        &statuses,
                        &mut last_emitted,
                        TaskbarStatus {
                            desired,
                            adaptive,
                            phase,
                            explorer_pid,
                            message: message.clone(),
                        },
                    );
                    stop_session(active, &mut seq);
                }
                phase = TaskbarPhase::Connecting;
                explorer_pid = None;
                message = "正在重新连接 Explorer...".to_string();
                next_attempt = Instant::now();
                applied_transparent = false;
                applied_adaptive = false;
                last_foreground = None;
            }

            if let Some(active) = &session {
                let log = active.read_log();
                let ended =
                    log.contains("\"event\":\"unadvised\"") || log.contains("\"event\":\"error\"");
                let mut explorer_gone = false;
                if last_explorer_check.elapsed() >= Duration::from_millis(1_000) {
                    last_explorer_check = Instant::now();
                    explorer_gone = explorer_pid
                        .is_some_and(|pid| !uia::process_ids("explorer.exe").contains(&pid));
                }
                if ended || explorer_gone {
                    let active = session.take().expect("会话存在时才能结束");
                    if ended {
                        active.remove_command_file();
                    } else {
                        stop_session(active, &mut seq);
                    }
                    phase = TaskbarPhase::Connecting;
                    explorer_pid = None;
                    message = "连接已断开，正在重新连接...".to_string();
                    next_attempt = Instant::now() + Duration::from_millis(300);
                    applied_transparent = false;
                    applied_adaptive = false;
                    last_foreground = None;
                }
            } else if Instant::now() >= next_attempt {
                phase = TaskbarPhase::Connecting;
                let candidate = uia::process_ids("explorer.exe").into_iter().next();
                match candidate {
                    None => {
                        explorer_pid = None;
                        phase = TaskbarPhase::Error;
                        message = "未找到 Explorer，稍后自动重试".to_string();
                        next_attempt = Instant::now() + Duration::from_millis(1_000);
                    }
                    Some(pid) => {
                        explorer_pid = Some(pid);
                        message = format!("正在连接 Explorer (PID {pid})...");
                        emit_status(
                            &statuses,
                            &mut last_emitted,
                            TaskbarStatus {
                                desired,
                                adaptive,
                                phase,
                                explorer_pid,
                                message: message.clone(),
                            },
                        );
                        match xaml::start_session(pid, &tap_dll, 0) {
                            Err(error) => {
                                phase = TaskbarPhase::Error;
                                message = format!("启动会话失败：{error}");
                                next_attempt = Instant::now() + Duration::from_millis(800);
                            }
                            Ok(new_session) => {
                                match new_session.wait_connected(Duration::from_secs(6)) {
                                    Err(error) => {
                                        let _ = new_session.write_command(
                                            1,
                                            false,
                                            None,
                                            true,
                                            std::process::id(),
                                        );
                                        let _ =
                                            new_session.wait_for_unadvised(Duration::from_secs(1));
                                        new_session.remove_command_file();
                                        phase = TaskbarPhase::Error;
                                        message = format!("连接 Explorer 失败：{error}");
                                        next_attempt = Instant::now() + Duration::from_millis(800);
                                    }
                                    Ok(()) => {
                                        let transparent_now =
                                            transparent_flag.load(Ordering::SeqCst);
                                        let adaptive_now = adaptive_flag.load(Ordering::SeqCst);
                                        if !transparent_now && !adaptive_now {
                                            stop_session(new_session, &mut seq);
                                            phase = TaskbarPhase::Off;
                                            explorer_pid = None;
                                            message = "已恢复 Windows 默认外观".to_string();
                                        } else {
                                            seq = 0;
                                            let foregrounds = if adaptive_now {
                                                match sampler.sample() {
                                                    AdaptiveSample::Captured(colors) => colors,
                                                    AdaptiveSample::Hidden => None,
                                                }
                                            } else {
                                                None
                                            };
                                            let adaptive_applied =
                                                adaptive_now && foregrounds.is_some();
                                            match send_taskbar_mode(
                                                &new_session,
                                                &mut seq,
                                                transparent_now,
                                                foregrounds,
                                            ) {
                                                Ok(()) => {
                                                    thread::sleep(Duration::from_millis(220));
                                                    if transparent_flag.load(Ordering::SeqCst)
                                                        || adaptive_flag.load(Ordering::SeqCst)
                                                    {
                                                        session = Some(new_session);
                                                        phase = TaskbarPhase::On;
                                                        applied_transparent = transparent_now;
                                                        applied_adaptive = adaptive_applied;
                                                        last_foreground = foregrounds;
                                                        last_sample = Instant::now();
                                                        message = if adaptive_applied
                                                            && transparent_now
                                                        {
                                                            "透明任务栏与系统托盘自适应已启用"
                                                                .to_string()
                                                        } else if adaptive_applied {
                                                            "系统托盘前景已自适应".to_string()
                                                        } else if adaptive_now {
                                                            "正在等待系统托盘背景采样..."
                                                                .to_string()
                                                        } else {
                                                            "任务栏已设为透明".to_string()
                                                        };
                                                        last_explorer_check = Instant::now();
                                                    } else {
                                                        stop_session(new_session, &mut seq);
                                                        phase = TaskbarPhase::Off;
                                                        explorer_pid = None;
                                                        message =
                                                            "已恢复 Windows 默认外观".to_string();
                                                    }
                                                }
                                                Err(error) => {
                                                    let _ = new_session.write_command(
                                                        1,
                                                        false,
                                                        None,
                                                        true,
                                                        std::process::id(),
                                                    );
                                                    let _ = new_session
                                                        .wait_for_unadvised(Duration::from_secs(1));
                                                    new_session.remove_command_file();
                                                    phase = TaskbarPhase::Error;
                                                    message =
                                                        format!("切换任务栏外观失败：{error}");
                                                    next_attempt =
                                                        Instant::now() + Duration::from_millis(800);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if let Some(active) = &session {
                // 任务栏从隐藏恢复可见时不等 1 秒周期，立刻采样一次。
                let should_sample = adaptive
                    && (last_sample.elapsed() >= Duration::from_millis(1_000) || sample_hidden);
                if should_sample {
                    last_sample = Instant::now();
                    match sampler.sample() {
                        AdaptiveSample::Captured(Some(colors)) => {
                            sample_hidden = false;
                            let changed = last_foreground != Some(colors);
                            if (!applied_adaptive || changed || applied_transparent != transparent)
                                && send_taskbar_mode(active, &mut seq, transparent, Some(colors))
                                    .is_ok()
                            {
                                applied_transparent = transparent;
                                applied_adaptive = true;
                                last_foreground = Some(colors);
                            }
                        }
                        AdaptiveSample::Captured(None) => {
                            sample_hidden = false;
                        }
                        AdaptiveSample::Hidden => {
                            // 隐藏期间保持上一次的前景色，不捕获屏幕也不重写命令。
                            sample_hidden = true;
                        }
                    }
                }
                if applied_transparent != transparent || (!adaptive && applied_adaptive) {
                    let foregrounds = if adaptive { last_foreground } else { None };
                    if send_taskbar_mode(active, &mut seq, transparent, foregrounds).is_ok() {
                        applied_transparent = transparent;
                        applied_adaptive = adaptive && foregrounds.is_some();
                        if !adaptive {
                            last_foreground = None;
                        }
                    }
                }
                if phase == TaskbarPhase::On {
                    message = if adaptive && applied_adaptive && transparent {
                        "透明任务栏与系统托盘自适应已启用".to_string()
                    } else if adaptive && applied_adaptive {
                        "系统托盘前景已自适应".to_string()
                    } else if transparent {
                        "任务栏已设为透明".to_string()
                    } else {
                        "正在等待系统托盘背景采样...".to_string()
                    };
                }
            }
        }

        emit_status(
            &statuses,
            &mut last_emitted,
            TaskbarStatus {
                desired: transparent_flag.load(Ordering::SeqCst)
                    || adaptive_flag.load(Ordering::SeqCst),
                adaptive: adaptive_flag.load(Ordering::SeqCst),
                phase,
                explorer_pid,
                message: message.clone(),
            },
        );
        thread::sleep(Duration::from_millis(80));
    }
}
