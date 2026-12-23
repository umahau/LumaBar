use lumabar_probe::{capture, sampling, taskbar, ui, uia, xaml};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Console::{FreeConsole, GetConsoleProcessList, SetConsoleCtrlHandler};
use windows::Win32::System::Threading::CreateMutexW;

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn console_ctrl_handler(_ctrl_type: u32) -> windows::core::BOOL {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
    true.into()
}

fn resolve_tap_dll(custom: Option<String>) -> Result<PathBuf, String> {
    match custom {
        Some(path) => Ok(PathBuf::from(path)),
        None => xaml::embedded_tap_dll(),
    }
}

fn write_json(path: Option<&str>, serialized: &str) -> Result<(), String> {
    let Some(path) = path else {
        return Ok(());
    };
    if let Some(parent) = std::path::Path::new(path).parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("创建目录 {} 失败: {error}", parent.display()))?;
        }
    }
    std::fs::write(path, serialized).map_err(|error| format!("写入 {path} 失败: {error}"))
}

fn print_help() {
    println!("lumabar-probe [--gui] [--tap-dll PATH]");
    println!("  启动 LumaBar 图形界面；不带参数时默认启动界面。");
    println!("  --tap-dll      覆盖内嵌 TAP 模块路径（仅开发和诊断时使用）");
    println!();
    println!("lumabar-probe --uia [--json] [--out PATH]");
    println!("  只读枚举任务栏的 UI Automation 元素。");
    println!();
    println!(
        "lumabar-probe --xaml (--pid PID | --process NAME) [--tap-dll PATH] [--duration-ms MS] [--json] [--out PATH]"
    );
    println!("  通过 XAML Diagnostics 只读枚举目标进程的 XAML Visual Tree。");
    println!("  --pid          目标进程 PID");
    println!("  --process      目标进程名，例如 explorer 或 lumabar_xaml_test");
    println!("  --tap-dll      覆盖内嵌 TAP 模块路径（仅开发和诊断时使用）");
    println!("  --duration-ms  TAP 订阅持续时间，默认 1200");
    println!("  --allow-explorer  允许对 Explorer 执行只读 XAML Diagnostics（需自行承担风险）");
    println!("  --json         输出 JSON 报告");
    println!("  --out          写入 JSON 文件");
    println!();
    println!("lumabar-probe --transparent-taskbar [--tap-dll PATH] [--duration-ms MS]");
    println!("  将 Explorer 任务栏背景切换为透明；默认持续运行，按 Ctrl+C 恢复并退出。");
    println!("  --tap-dll      覆盖内嵌 TAP 模块路径（仅开发和诊断时使用）");
    println!("  --duration-ms  可选自动退出时间（毫秒），0 表示持续运行");
    println!();
    println!("lumabar-probe --sampling-demo [--json] [--out PATH]");
    println!("  使用合成图像验证 Phase 3 背景采样、前景排除和对比度输出。");
    println!();
    println!("lumabar-probe --capture-sample [--crop-dir DIR] [--json] [--out PATH]");
    println!("  通过 DXGI Desktop Duplication 捕获真实任务栏画面，并对 UIA 元素区域采样。");
    println!("  --crop-dir     把每个任务栏捕获帧保存为 BMP，便于人工核对");
    println!("  --out          写入 JSON 报告");
    println!();
    println!(
        "lumabar-probe --capture-rect LEFT,TOP,WIDTH,HEIGHT [--bmp PATH] [--json] [--out PATH]"
    );
    println!("  捕获指定屏幕区域并采样，用于验证亮/暗背景下的前景选择。");
    println!();
    println!("lumabar-probe --watch-rect LEFT,TOP,WIDTH,HEIGHT [--duration-ms MS] [--interval-ms MS] [--json] [--out PATH]");
    println!("  连续采样同一区域并应用时间窗口平滑/滞回，记录稳定态切换。");
}

fn run_gui(tap_dll: PathBuf) {
    let mut console_processes = [0u32; 2];
    if unsafe { GetConsoleProcessList(&mut console_processes) } == 1 {
        let _ = unsafe { FreeConsole() };
    }

    let _instance_guard = match taskbar::InstanceGuard::acquire() {
        Ok(Some(guard)) => guard,
        Ok(None) => {
            if !ui::activate_existing() {
                ui::show_message("LumaBar", "LumaBar 透明任务栏已在运行。", false);
            }
            return;
        }
        Err(error) => {
            ui::show_message("LumaBar", &format!("启动失败：{error}"), true);
            std::process::exit(1);
        }
    };

    if let Err(error) = ui::run(tap_dll) {
        ui::show_message("LumaBar", &format!("启动界面失败：{error}"), true);
        std::process::exit(1);
    }
}

fn parse_rect_arg(value: &str) -> sampling::Rect {
    let parts: Vec<&str> = value.split(',').collect();
    if parts.len() != 4 {
        eprintln!("区域参数需要 LEFT,TOP,WIDTH,HEIGHT");
        std::process::exit(2);
    }
    let mut numbers = [0i32; 4];
    for (index, part) in parts.iter().enumerate() {
        match part.trim().parse::<i32>() {
            Ok(number) => numbers[index] = number,
            Err(_) => {
                eprintln!("无效的区域数值: {part}");
                std::process::exit(2);
            }
        }
    }
    sampling::Rect::new(numbers[0], numbers[1], numbers[2], numbers[3])
}

fn should_stop(deadline: Option<Instant>) -> bool {
    STOP_REQUESTED.load(Ordering::SeqCst)
        || deadline.is_some_and(|deadline| Instant::now() >= deadline)
}

fn sleep_with_stop(milliseconds: u64, deadline: Option<Instant>) {
    let end = Instant::now() + Duration::from_millis(milliseconds);
    while !should_stop(deadline) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn run_transparent_taskbar(tap_dll: PathBuf, duration_ms: u32) {
    let mutex_name = wide("Local\\LumaBar.TransparentTaskbar");
    let _instance_mutex = match unsafe { CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())) } {
        Ok(handle) => {
            if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                unsafe {
                    let _ = CloseHandle(handle);
                }
                eprintln!("LumaBar 透明任务栏已在运行。");
                return;
            }
            handle
        }
        Err(error) => {
            eprintln!("创建单实例锁失败: {error}");
            return;
        }
    };

    STOP_REQUESTED.store(false, Ordering::SeqCst);
    unsafe {
        if let Err(error) = SetConsoleCtrlHandler(Some(console_ctrl_handler), true) {
            eprintln!("注册 Ctrl+C 处理失败: {error}");
        }
    }

    let deadline =
        (duration_ms > 0).then(|| Instant::now() + Duration::from_millis(u64::from(duration_ms)));
    println!("LumaBar 透明任务栏已启动；按 Ctrl+C 恢复并退出。");

    while !should_stop(deadline) {
        let Some(target_pid) = uia::process_ids("explorer.exe").into_iter().next() else {
            eprintln!("未找到 explorer.exe，稍后重试...");
            sleep_with_stop(1_000, deadline);
            continue;
        };

        let session = match xaml::start_session(target_pid, &tap_dll, 0) {
            Ok(session) => session,
            Err(error) => {
                eprintln!("启动 Explorer XAML 会话失败: {error}");
                sleep_with_stop(500, deadline);
                continue;
            }
        };

        if let Err(error) = session.wait_connected(Duration::from_secs(6)) {
            eprintln!("连接 Explorer 失败: {error}");
            session.remove_command_file();
            sleep_with_stop(500, deadline);
            continue;
        }

        if should_stop(deadline) {
            let _ = session.write_command(1, false, None, true, std::process::id());
            let _ = session.wait_for_unadvised(Duration::from_secs(2));
            session.remove_command_file();
            break;
        }

        if let Err(error) = session.write_command(1, true, None, false, std::process::id()) {
            eprintln!("切换透明任务栏失败: {error}");
            session.remove_command_file();
            sleep_with_stop(500, deadline);
            continue;
        }

        std::thread::sleep(Duration::from_millis(250));
        println!("已连接 Explorer PID {target_pid}，任务栏已设为透明。");

        let mut seq = 1u64;
        let mut last_explorer_check = Instant::now();
        loop {
            if should_stop(deadline) {
                break;
            }

            let log = session.read_log();
            if log.contains("\"event\":\"unadvised\"") || log.contains("\"event\":\"error\"") {
                println!("Explorer 会话已结束，准备重新连接...");
                break;
            }

            if last_explorer_check.elapsed() >= Duration::from_millis(1_000) {
                last_explorer_check = Instant::now();
                if !uia::process_ids("explorer.exe").contains(&target_pid) {
                    println!("Explorer 已重启，准备重新连接...");
                    break;
                }
            }

            std::thread::sleep(Duration::from_millis(100));
        }

        seq += 1;
        let _ = session.write_command(seq, false, None, true, std::process::id());
        let restored = session.wait_for_unadvised(Duration::from_secs(3));
        if restored && uia::process_ids("explorer.exe").contains(&target_pid) {
            println!("任务栏已恢复原始外观。");
        } else if should_stop(deadline) && uia::process_ids("explorer.exe").contains(&target_pid) {
            eprintln!("等待任务栏恢复超时；TAP 会继续检测控制进程并在退出后恢复。");
        }
        session.remove_command_file();

        if should_stop(deadline) {
            break;
        }
        sleep_with_stop(300, deadline);
    }

    println!("LumaBar 已退出。");
    unsafe {
        let _ = CloseHandle(_instance_mutex);
    }
}

fn main() {
    let mut json = false;
    let mut output: Option<String> = None;
    let mut gui_mode = false;
    let mut uia_mode = false;
    let mut xaml_mode = false;
    let mut transparent_taskbar = false;
    let mut allow_explorer = false;
    let mut pid: Option<u32> = None;
    let mut process: Option<String> = None;
    let mut tap_dll: Option<String> = None;
    let mut duration_ms: Option<u32> = None;
    let mut interval_ms: u32 = 200;
    let mut sampling_demo = false;
    let mut capture_sample = false;
    let mut crop_dir: Option<String> = None;
    let mut capture_rect: Option<sampling::Rect> = None;
    let mut watch_rect: Option<sampling::Rect> = None;
    let mut bmp_path: Option<String> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--out" => output = args.next(),
            "--gui" => gui_mode = true,
            "--uia" => uia_mode = true,
            "--xaml" => xaml_mode = true,
            "--transparent-taskbar" => transparent_taskbar = true,
            "--allow-explorer" => allow_explorer = true,
            "--sampling-demo" => sampling_demo = true,
            "--capture-sample" => capture_sample = true,
            "--crop-dir" => crop_dir = args.next(),
            "--bmp" => bmp_path = args.next(),
            "--watch-rect" => {
                let Some(value) = args.next() else {
                    eprintln!("--watch-rect 缺少参数");
                    std::process::exit(2);
                };
                watch_rect = Some(parse_rect_arg(&value));
            }
            "--interval-ms" => {
                let Some(value) = args.next() else {
                    eprintln!("--interval-ms 缺少参数");
                    std::process::exit(2);
                };
                match value.parse::<u32>() {
                    Ok(value) => interval_ms = value,
                    Err(_) => {
                        eprintln!("无效 interval-ms: {value}");
                        std::process::exit(2);
                    }
                }
            }
            "--capture-rect" => {
                let Some(value) = args.next() else {
                    eprintln!("--capture-rect 缺少参数");
                    std::process::exit(2);
                };
                capture_rect = Some(parse_rect_arg(&value));
            }
            "--pid" => {
                let Some(value) = args.next() else {
                    eprintln!("--pid 缺少参数");
                    std::process::exit(2);
                };
                match value.parse::<u32>() {
                    Ok(value) => pid = Some(value),
                    Err(_) => {
                        eprintln!("无效 PID: {value}");
                        std::process::exit(2);
                    }
                }
            }
            "--process" => process = args.next(),
            "--tap-dll" => tap_dll = args.next(),
            "--duration-ms" => {
                let Some(value) = args.next() else {
                    eprintln!("--duration-ms 缺少参数");
                    std::process::exit(2);
                };
                match value.parse::<u32>() {
                    Ok(value) => duration_ms = Some(value),
                    Err(_) => {
                        eprintln!("无效 duration-ms: {value}");
                        std::process::exit(2);
                    }
                }
            }
            "-h" | "--help" => {
                print_help();
                return;
            }
            other => {
                eprintln!("未知参数: {other}");
                std::process::exit(2);
            }
        }
    }

    if transparent_taskbar && xaml_mode {
        eprintln!("--transparent-taskbar 与 --xaml 不能同时使用");
        std::process::exit(2);
    }

    let has_cli_mode = transparent_taskbar
        || xaml_mode
        || uia_mode
        || sampling_demo
        || capture_sample
        || capture_rect.is_some()
        || watch_rect.is_some();
    if gui_mode && has_cli_mode {
        eprintln!("--gui 不能与其他运行模式同时使用");
        std::process::exit(2);
    }
    if !gui_mode && !has_cli_mode && !json && output.is_none() {
        gui_mode = true;
    }

    if gui_mode {
        let tap_path = match resolve_tap_dll(tap_dll) {
            Ok(path) => path,
            Err(error) => {
                ui::show_message("LumaBar", &format!("初始化任务栏模块失败：{error}"), true);
                return;
            }
        };
        run_gui(tap_path);
        return;
    }

    if transparent_taskbar {
        let tap_path = match resolve_tap_dll(tap_dll) {
            Ok(path) => path,
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        };
        run_transparent_taskbar(tap_path, duration_ms.unwrap_or(0));
        return;
    }

    if sampling_demo {
        let scenarios = sampling::demo_scenarios();
        let serialized = serde_json::to_string_pretty(&scenarios).expect("serialize sampling demo");
        if let Err(error) = write_json(output.as_deref(), &serialized) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        if json {
            println!("{serialized}");
        } else {
            for scenario in &scenarios {
                let foreground = scenario
                    .result
                    .foreground
                    .map(|value| format!("{value:?}"))
                    .unwrap_or_else(|| "-".to_string());
                println!(
                    "{} valid={} samples={} excluded={} foreground={} confidence={}",
                    scenario.name,
                    scenario.result.valid,
                    scenario.result.sample_count,
                    scenario.result.excluded_count,
                    foreground,
                    scenario
                        .result
                        .confidence
                        .map(|value| format!("{value:.3}"))
                        .unwrap_or_else(|| "-".to_string())
                );
            }
        }
        return;
    }

    if capture_sample {
        match capture::sample_taskbars(
            sampling::SamplingConfig::default(),
            crop_dir.as_deref().map(std::path::Path::new),
        ) {
            Ok(report) => {
                let serialized =
                    serde_json::to_string_pretty(&report).expect("serialize capture report");
                if let Err(error) = write_json(output.as_deref(), &serialized) {
                    eprintln!("{error}");
                    std::process::exit(1);
                }
                if json {
                    println!("{serialized}");
                } else {
                    for taskbar in &report.taskbars {
                        println!(
                            "taskbar {} {} {}x{} output={} capture={:.1}ms crop={}",
                            taskbar.hwnd,
                            taskbar.class_name,
                            taskbar.bounds.width,
                            taskbar.bounds.height,
                            taskbar.output_name,
                            taskbar.capture_ms,
                            taskbar.crop_path.as_deref().unwrap_or("-")
                        );
                        for element in &taskbar.elements {
                            let foreground = element
                                .sample
                                .foreground
                                .map(|value| format!("{value:?}"))
                                .unwrap_or_else(|| "-".to_string());
                            let name: String = element.name.chars().take(40).collect();
                            println!(
                                "  {} id='{}' rect={},{} {}x{} valid={} samples={} fg={} conf={} name='{}'",
                                element.control_type,
                                element.automation_id,
                                element.bounds.left,
                                element.bounds.top,
                                element.bounds.width,
                                element.bounds.height,
                                element.sample.valid,
                                element.sample.sample_count,
                                foreground,
                                element
                                    .sample
                                    .confidence
                                    .map(|value| format!("{value:.3}"))
                                    .unwrap_or_else(|| "-".to_string()),
                                name.replace(['\r', '\n'], " / ")
                            );
                        }
                    }
                }
            }
            Err(error) => {
                eprintln!("capture sample failed: {error}");
                std::process::exit(1);
            }
        }
        return;
    }

    if let Some(region) = capture_rect {
        match capture::capture_and_sample(
            region,
            sampling::SamplingConfig::default(),
            bmp_path.as_deref().map(std::path::Path::new),
        ) {
            Ok(report) => {
                let serialized =
                    serde_json::to_string_pretty(&report).expect("serialize region capture report");
                if let Err(error) = write_json(output.as_deref(), &serialized) {
                    eprintln!("{error}");
                    std::process::exit(1);
                }
                if json {
                    println!("{serialized}");
                } else {
                    let sample = &report.sample;
                    println!(
                        "region={},{} {}x{} output={} capture={:.1}ms valid={} samples={} fg={} conf={} rgb={:?}",
                        report.region.left,
                        report.region.top,
                        report.region.width,
                        report.region.height,
                        report.output_name,
                        report.capture_ms,
                        sample.valid,
                        sample.sample_count,
                        sample
                            .foreground
                            .map(|value| format!("{value:?}"))
                            .unwrap_or_else(|| "-".to_string()),
                        sample
                            .confidence
                            .map(|value| format!("{value:.3}"))
                            .unwrap_or_else(|| "-".to_string()),
                        sample.mean_rgb
                    );
                }
            }
            Err(error) => {
                eprintln!("capture rect failed: {error}");
                std::process::exit(1);
            }
        }
        return;
    }

    if let Some(region) = watch_rect {
        let duration = u64::from(duration_ms.unwrap_or(5000));
        match capture::watch_region(
            region,
            duration,
            u64::from(interval_ms),
            sampling::SamplingConfig::default(),
        ) {
            Ok(report) => {
                let serialized =
                    serde_json::to_string_pretty(&report).expect("serialize watch report");
                if let Err(error) = write_json(output.as_deref(), &serialized) {
                    eprintln!("{error}");
                    std::process::exit(1);
                }
                if json {
                    println!("{serialized}");
                } else {
                    for tick in &report.ticks {
                        println!(
                            "t={}ms fg={} stable={} conf={} changed={} rgb={:?}",
                            tick.elapsed_ms,
                            tick.foreground
                                .map(|value| format!("{value:?}"))
                                .unwrap_or_else(|| "-".to_string()),
                            tick.stable
                                .map(|value| format!("{value:?}"))
                                .unwrap_or_else(|| "-".to_string()),
                            tick.confidence
                                .map(|value| format!("{value:.3}"))
                                .unwrap_or_else(|| "-".to_string()),
                            tick.changed,
                            tick.mean_rgb
                        );
                    }
                    println!(
                        "ticks={} switches={} window={} hysteresis={:.2}",
                        report.ticks.len(),
                        report.switches,
                        report.debounce_window,
                        report.hysteresis
                    );
                }
            }
            Err(error) => {
                eprintln!("watch rect failed: {error}");
                std::process::exit(1);
            }
        }
        return;
    }

    if xaml_mode {
        let (target_pid, target_process) = if let Some(pid) = pid {
            (pid, process.unwrap_or_else(|| format!("pid:{pid}")))
        } else if let Some(name) = process {
            let pids = uia::process_ids(&name);
            let Some(pid) = pids.first().copied() else {
                eprintln!("未找到进程: {name}");
                std::process::exit(1);
            };
            let normalized = if name.to_ascii_lowercase().ends_with(".exe") {
                name
            } else {
                format!("{name}.exe")
            };
            (pid, normalized)
        } else {
            eprintln!("--xaml 需要 --pid 或 --process");
            std::process::exit(2);
        };

        let tap_path = match resolve_tap_dll(tap_dll) {
            Ok(path) => path,
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        };
        match xaml::probe(
            target_pid,
            target_process,
            &tap_path,
            duration_ms.unwrap_or(1200),
            allow_explorer,
        ) {
            Ok(report) => {
                let serialized =
                    serde_json::to_string_pretty(&report).expect("serialize xaml report");
                if let Err(error) = write_json(output.as_deref(), &serialized) {
                    eprintln!("{error}");
                    std::process::exit(1);
                }
                if json {
                    println!("{serialized}");
                } else {
                    println!(
                        "xaml target={} pid={} nodes={} named={} completed={} advised={} unadvised={}",
                        report.target_process,
                        report.target_pid,
                        report.total_nodes,
                        report.named_nodes,
                        report.completed,
                        report.advised_hr.as_deref().unwrap_or("-"),
                        report.unadvised_hr.as_deref().unwrap_or("-")
                    );
                    for (role, handles) in &report.found_targets {
                        println!("  target role={role} handles={}", handles.join(","));
                    }
                    for element in report.named_elements.iter().take(30) {
                        let text = element
                            .key_properties
                            .get("Text")
                            .map(String::as_str)
                            .unwrap_or("");
                        let foreground = element
                            .key_properties
                            .get("Foreground")
                            .map(String::as_str)
                            .unwrap_or("");
                        println!(
                            "  name='{}' type={} handle={} text='{}' foreground='{}'",
                            element.name,
                            element.element_type,
                            element.handle,
                            text.replace(['\r', '\n'], " / "),
                            foreground
                        );
                    }
                    println!("  tap_log={}", report.tap_log_path);
                }
                if !report.connected {
                    eprintln!(
                        "xaml probe failed: XAML Visual Tree 未连接 (advised={})",
                        report.advised_hr.as_deref().unwrap_or("-")
                    );
                    std::process::exit(1);
                }
            }
            Err(error) => {
                eprintln!("xaml probe failed: {error}");
                std::process::exit(1);
            }
        }
        return;
    }

    match uia::probe() {
        Ok(report) => {
            let serialized = serde_json::to_string_pretty(&report).expect("serialize probe report");
            if let Err(error) = write_json(output.as_deref(), &serialized) {
                eprintln!("{error}");
                std::process::exit(1);
            }
            if json {
                println!("{serialized}");
            } else {
                println!(
                    "taskbars={} elements={} system_tray={} clock_candidates={} tray_icon_candidates={}",
                    report.taskbars.len(),
                    report.total_elements,
                    report.system_tray_elements,
                    report.clock_candidates,
                    report.tray_icon_candidates
                );
                for taskbar in &report.taskbars {
                    println!(
                        "{} {} visible={} bounds={},{} {}x{}",
                        taskbar.hwnd,
                        taskbar.class_name,
                        taskbar.visible,
                        taskbar.bounds.left,
                        taskbar.bounds.top,
                        taskbar.bounds.width,
                        taskbar.bounds.height
                    );
                    for element in &taskbar.elements {
                        let name: String = element.name.chars().take(48).collect();
                        println!(
                            "  {} id='{}' class='{}' rect={},{} {}x{} name='{}' tray={} clock={}",
                            element.control_type,
                            element.automation_id,
                            element.class_name,
                            element.bounds.left,
                            element.bounds.top,
                            element.bounds.width,
                            element.bounds.height,
                            name.replace(['\r', '\n'], " / "),
                            element.is_system_tray,
                            element.is_clock_candidate
                        );
                    }
                }
            }
        }
        Err(error) => {
            eprintln!("probe failed: {error}");
            std::process::exit(1);
        }
    }
}
