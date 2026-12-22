//! 任务栏透明后台控制器。
//! 在独立线程中维护 Explorer TAP 会话，界面线程通过消息通道控制并读取状态。

use crate::{uia, xaml};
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
    pub phase: TaskbarPhase,
    pub explorer_pid: Option<u32>,
    pub message: String,
}

impl TaskbarStatus {
    fn initial() -> Self {
        Self {
            desired: true,
            phase: TaskbarPhase::Connecting,
            explorer_pid: None,
            message: "正在开启透明任务栏...".to_string(),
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
}

impl TaskbarService {
    pub fn start(tap_dll: PathBuf) -> Self {
        let (command_tx, command_rx) = mpsc::channel();
        let (status_tx, status_rx) = mpsc::channel();
        // 图形界面启动后默认开启透明任务栏，用户可从托盘或主界面关闭。
        let desired = Arc::new(AtomicBool::new(true));
        let initial = TaskbarStatus::initial();
        let _ = status_tx.send(initial.clone());
        let worker_desired = Arc::clone(&desired);
        let worker = thread::spawn(move || {
            worker_main(tap_dll, command_rx, status_tx, worker_desired);
        });
        Self {
            commands: command_tx,
            statuses: status_rx,
            worker: Some(worker),
            status: initial,
            desired,
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.desired.store(enabled, Ordering::SeqCst);
        let _ = self.commands.send(Command::Sync);
    }

    pub fn reconnect(&self) {
        let _ = self.commands.send(Command::Reconnect);
    }

    pub fn desired(&self) -> bool {
        self.desired.load(Ordering::SeqCst)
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
    let _ = session.write_command(*seq, false, true, std::process::id());
    let _ = session.wait_for_unadvised(Duration::from_secs(2));
    session.remove_command_file();
}

fn worker_main(
    tap_dll: PathBuf,
    commands: Receiver<Command>,
    statuses: Sender<TaskbarStatus>,
    desired_flag: Arc<AtomicBool>,
) {
    let mut phase = TaskbarPhase::Off;
    let mut explorer_pid: Option<u32> = None;
    let mut message = String::from("透明任务栏未启用，开启开关即可生效");
    let mut session: Option<xaml::XamlSession> = None;
    let mut seq = 0u64;
    let mut next_attempt = Instant::now();
    let mut last_explorer_check = Instant::now();
    let mut last_emitted: Option<TaskbarStatus> = None;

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

        let desired = desired_flag.load(Ordering::SeqCst);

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
                        phase,
                        explorer_pid,
                        message: message.clone(),
                    },
                );
                stop_session(active, &mut seq);
                message = "已恢复 Windows 默认外观".to_string();
            } else if phase != TaskbarPhase::Off {
                message = "透明任务栏未启用".to_string();
            }
            phase = TaskbarPhase::Off;
            explorer_pid = None;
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
                            desired: true,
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
                                desired: true,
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
                                        if !desired_flag.load(Ordering::SeqCst) {
                                            stop_session(new_session, &mut seq);
                                            phase = TaskbarPhase::Off;
                                            explorer_pid = None;
                                            message = "已恢复 Windows 默认外观".to_string();
                                        } else {
                                            seq = 1;
                                            match new_session.write_command(
                                                seq,
                                                true,
                                                false,
                                                std::process::id(),
                                            ) {
                                                Ok(()) => {
                                                    thread::sleep(Duration::from_millis(220));
                                                    if desired_flag.load(Ordering::SeqCst) {
                                                        session = Some(new_session);
                                                        phase = TaskbarPhase::On;
                                                        message = "任务栏已设为透明".to_string();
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
                                                        true,
                                                        std::process::id(),
                                                    );
                                                    let _ = new_session
                                                        .wait_for_unadvised(Duration::from_secs(1));
                                                    new_session.remove_command_file();
                                                    phase = TaskbarPhase::Error;
                                                    message = format!("切换透明失败：{error}");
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
        }

        emit_status(
            &statuses,
            &mut last_emitted,
            TaskbarStatus {
                desired: desired_flag.load(Ordering::SeqCst),
                phase,
                explorer_pid,
                message: message.clone(),
            },
        );
        thread::sleep(Duration::from_millis(80));
    }
}
