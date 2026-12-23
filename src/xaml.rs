//! 通过公开 XAML Diagnostics API 读取目标进程的 XAML Visual Tree。
//!
//! 辅助 DLL 只订阅 `AdviseVisualTreeChange` 并调用只读的
//! `GetPropertyValuesChain`，不会调用 `SetProperty` 或 `ClearProperty`。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::core::{GUID, HRESULT, PCSTR, PCWSTR};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

// TAP 模块必须在 Explorer 内以镜像文件加载，因此把原生模块嵌入发布 EXE，
// 运行时释放到用户缓存目录；最终分发仍然只需要一个可执行文件。
const EMBEDDED_TAP_DLL: &[u8] = include_bytes!("../native/bin/lumabar-xaml-tap.dll");

// 与 native/xaml-tap/tapsite.hpp 中的 CLSID_LumaBarTapSite 保持一致。
const CLSID_LUMABAR_TAP: GUID = GUID::from_u128(0xafb4_49d4_f20a_4d04_b43e_0bee_7cbc_e61e);

type InitializeXamlDiagnosticsExFn = unsafe extern "system" fn(
    endpoint: PCWSTR,
    pid: u32,
    xaml_diagnostics_dll: PCWSTR,
    tap_dll: PCWSTR,
    tap_clsid: GUID,
    initialization_data: PCWSTR,
) -> HRESULT;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct SourceInfo {
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub line: u32,
    #[serde(default)]
    pub column: u32,
    #[serde(default)]
    pub char_position: u32,
    #[serde(default)]
    pub hash: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ResolvedValue {
    #[serde(rename = "type", default)]
    pub value_type: String,
    #[serde(default)]
    pub properties: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct PropertyValue {
    #[serde(default)]
    pub index: u32,
    #[serde(default)]
    pub property: String,
    #[serde(default)]
    pub value: String,
    #[serde(rename = "type", default)]
    pub property_type: String,
    #[serde(default)]
    pub declaring_type: String,
    #[serde(default)]
    pub value_type: String,
    #[serde(default)]
    pub item_type: String,
    #[serde(default)]
    pub overridden: bool,
    #[serde(default)]
    pub metadata_bits: String,
    #[serde(default)]
    pub chain_index: u32,
    #[serde(default)]
    pub resolved: Option<ResolvedValue>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ScreenRect {
    #[serde(default)]
    pub valid: bool,
    #[serde(default)]
    pub left: i32,
    #[serde(default)]
    pub top: i32,
    #[serde(default)]
    pub width: i32,
    #[serde(default)]
    pub height: i32,
    #[serde(default)]
    pub scale: f64,
    #[serde(default)]
    pub island_hwnd: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct VisualNode {
    #[serde(default)]
    pub handle: String,
    #[serde(default)]
    pub parent: String,
    #[serde(default)]
    pub child_index: u32,
    #[serde(rename = "type", default)]
    pub element_type: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub num_children: u32,
    #[serde(default)]
    pub source: SourceInfo,
    #[serde(default)]
    pub property_query_hr: String,
    #[serde(default)]
    pub rect: ScreenRect,
    #[serde(default)]
    pub properties: Vec<PropertyValue>,
}

#[derive(Clone, Debug, Serialize)]
pub struct NamedElement {
    pub role: Option<String>,
    pub name: String,
    pub element_type: String,
    pub handle: String,
    pub parent: String,
    pub key_properties: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct XamlProbeReport {
    pub generated_at_unix_ms: u128,
    pub target_pid: u32,
    pub target_process: String,
    pub endpoint: String,
    pub tap_dll: String,
    pub initialization_hr: String,
    pub advised_hr: Option<String>,
    pub snapshot_nodes: Option<usize>,
    pub unadvised_hr: Option<String>,
    pub completed: bool,
    pub connected: bool,
    pub total_nodes: usize,
    pub named_nodes: usize,
    pub nodes: Vec<VisualNode>,
    pub named_elements: Vec<NamedElement>,
    pub found_targets: BTreeMap<String, Vec<String>>,
    pub tap_log_path: String,
    pub limitations: Vec<&'static str>,
}

#[derive(Clone, Debug)]
pub struct XamlSession {
    pub target_pid: u32,
    pub endpoint: String,
    pub tap_dll: String,
    pub initialization_hr: String,
    pub log_path: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForegroundCommand {
    pub tray_white: bool,
    pub clock_white: bool,
}

impl XamlSession {
    pub fn read_log(&self) -> String {
        read_shared(&self.log_path)
    }

    pub fn wait_connected(&self, timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        loop {
            let content = self.read_log();
            if let Some(line) = content
                .lines()
                .find(|line| line.contains("\"event\":\"error\""))
            {
                return Err(format!("TAP DLL 报告错误: {line}"));
            }
            if let Some(line) = content
                .lines()
                .find(|line| line.contains("\"event\":\"advised\""))
            {
                if !line.contains("\"hr\":\"0x0\"") && !line.contains("\"hr\":\"0x00000000\"") {
                    return Err(format!("XAML TAP 订阅失败: {line}"));
                }
                // 订阅成功后即可下发命令；晚到的背景节点会在回调中自动补应用透明状态。
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "等待 Explorer XAML 会话超时: {}",
                    self.log_path.display()
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn write_command(
        &self,
        seq: u64,
        transparent: bool,
        adaptive: Option<ForegroundCommand>,
        quit: bool,
        owner_pid: u32,
    ) -> Result<(), String> {
        let path = command_path(self.target_pid);
        // 全部字段每次都写，避免 TAP 读到缺字段的文件时把自适应误判为关闭。
        let (adaptive_flag, tray, clock) = match adaptive {
            Some(adaptive) => (
                1,
                u8::from(adaptive.tray_white),
                u8::from(adaptive.clock_white),
            ),
            None => (0, 0, 0),
        };
        let content = format!(
            "seq={seq}\ntransparent={}\nquit={}\nowner={owner_pid}\nadaptive={adaptive_flag}\ntray={tray}\nclock={clock}\n",
            u8::from(transparent),
            u8::from(quit)
        );
        // TAP 每 120ms 轮询该文件，必须原子替换：先写临时文件再改名，
        // 否则读到截断的中间态会让自适应状态每秒来回翻转，任务栏持续闪烁。
        let temp = path.with_extension("tmp");
        std::fs::write(&temp, content)
            .map_err(|error| format!("写入命令文件 {} 失败: {error}", temp.display()))?;
        std::fs::rename(&temp, &path).map_err(|error| {
            let _ = std::fs::remove_file(&temp);
            format!("替换命令文件 {} 失败: {error}", path.display())
        })
    }

    pub fn wait_for_unadvised(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.read_log().contains("\"event\":\"unadvised\"") {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn remove_command_file(&self) {
        let _ = std::fs::remove_file(command_path(self.target_pid));
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn embedded_dll_hash(bytes: &[u8]) -> u64 {
    // FNV-1a 只用于生成构建版本缓存名，不承担安全校验职责。
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

pub fn embedded_tap_dll() -> Result<PathBuf, String> {
    let cache_root = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("LumaBar")
        .join("cache");
    std::fs::create_dir_all(&cache_root)
        .map_err(|error| format!("创建 TAP 缓存目录失败: {error}"))?;

    let hash = embedded_dll_hash(EMBEDDED_TAP_DLL);
    let path = cache_root.join(format!("lumabar-xaml-tap-{hash:016x}.dll"));
    if std::fs::metadata(&path)
        .is_ok_and(|metadata| metadata.len() == EMBEDDED_TAP_DLL.len() as u64)
    {
        return Ok(path);
    }

    // 先写同目录临时文件再改名，避免中途退出留下一个可被加载的半截 DLL。
    let temporary = cache_root.join(format!(
        ".lumabar-xaml-tap-{}-{hash:016x}.tmp",
        std::process::id()
    ));
    std::fs::write(&temporary, EMBEDDED_TAP_DLL)
        .map_err(|error| format!("释放内嵌 TAP 模块失败: {error}"))?;
    if path.exists() {
        std::fs::remove_file(&path).map_err(|error| format!("替换旧 TAP 缓存失败: {error}"))?;
    }
    if let Err(error) = std::fs::rename(&temporary, &path) {
        let _ = std::fs::remove_file(&temporary);
        if std::fs::metadata(&path)
            .is_ok_and(|metadata| metadata.len() == EMBEDDED_TAP_DLL.len() as u64)
        {
            return Ok(path);
        }
        return Err(format!("写入 TAP 缓存失败: {error}"));
    }
    Ok(path)
}

fn hr_hex(hr: HRESULT) -> String {
    format!("0x{:08X}", hr.0 as u32)
}

fn absolute_path(path: &Path) -> Result<PathBuf, String> {
    if !path.is_file() {
        return Err(format!("TAP DLL 不存在: {}", path.display()));
    }
    std::path::absolute(path).map_err(|error| format!("无法解析 TAP DLL 路径: {error}"))
}

fn command_path(target_pid: u32) -> PathBuf {
    std::env::temp_dir().join(format!("lumabar_xaml_cmd_{target_pid}.txt"))
}

fn read_shared(path: &Path) -> String {
    // TAP 会话运行期间会持续持有日志写句柄，必须显式允许读写共享。
    let Ok(mut file) = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0x1 | 0x2 | 0x4)
        .open(path)
    else {
        return String::new();
    };
    let mut content = String::new();
    if file.read_to_string(&mut content).is_err() {
        return String::new();
    }
    content
}

fn load_initialize_xaml_diagnostics() -> Result<InitializeXamlDiagnosticsExFn, String> {
    let xaml_name = wide("Windows.UI.Xaml.dll");
    let module = unsafe {
        LoadLibraryExW(
            PCWSTR(xaml_name.as_ptr()),
            None,
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    }
    .map_err(|error| format!("加载 Windows.UI.Xaml.dll 失败: {error}"))?;

    let symbol = b"InitializeXamlDiagnosticsEx\0";
    let Some(proc) = (unsafe { GetProcAddress(module, PCSTR(symbol.as_ptr())) }) else {
        return Err("Windows.UI.Xaml.dll 没有导出 InitializeXamlDiagnosticsEx".to_string());
    };
    Ok(unsafe {
        std::mem::transmute::<unsafe extern "system" fn() -> isize, InitializeXamlDiagnosticsExFn>(
            proc,
        )
    })
}

pub fn start_session(
    target_pid: u32,
    tap_dll: &Path,
    duration_ms: u32,
) -> Result<XamlSession, String> {
    let tap_dll = absolute_path(tap_dll)?;
    let tap_dll_text = tap_dll.to_string_lossy().to_string();
    let tap_dll_wide = wide(&tap_dll_text);
    let initialization_data = wide(&format!("ms={duration_ms}"));

    let log_path = std::env::temp_dir().join(format!("lumabar_xaml_tap_{target_pid}.jsonl"));
    let _ = std::fs::remove_file(&log_path);

    let initialize = load_initialize_xaml_diagnostics()?;
    // 与 Windhawk/TranslucentTB 一致：每个候选连接名都在新线程初始化，
    // XAML DLL 路径传空，让目标进程使用自己的 XAML 运行时。
    let mut initialization_hr = HRESULT(-1);
    let mut endpoint = String::new();
    for attempt in 1..=60u32 {
        let candidate = format!("VisualDiagConnection{attempt}");
        let candidate_wide = wide(&candidate);
        let dll_wide = tap_dll_wide.clone();
        let data_wide = initialization_data.clone();
        let hr = std::thread::spawn(move || unsafe {
            initialize(
                PCWSTR(candidate_wide.as_ptr()),
                target_pid,
                PCWSTR::null(),
                PCWSTR(dll_wide.as_ptr()),
                CLSID_LUMABAR_TAP,
                PCWSTR(data_wide.as_ptr()),
            )
        })
        .join()
        .map_err(|_| "XAML Diagnostics 初始化线程异常退出".to_string())?;
        initialization_hr = hr;
        if hr.0 >= 0 {
            endpoint = candidate;
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    if initialization_hr.0 < 0 {
        return Err(format!(
            "InitializeXamlDiagnosticsEx 失败: {}",
            hr_hex(initialization_hr)
        ));
    }

    Ok(XamlSession {
        target_pid,
        endpoint,
        tap_dll: tap_dll_text,
        initialization_hr: hr_hex(initialization_hr),
        log_path,
    })
}

fn wait_for_log(path: &Path, timeout: Duration) -> (String, bool) {
    let deadline = Instant::now() + timeout;
    let mut last_content = String::new();
    loop {
        let content = read_shared(path);
        if !content.is_empty() {
            last_content = content;
            if last_content.contains("\"event\":\"unadvised\"")
                || last_content.contains("\"event\":\"error\"")
            {
                return (last_content, true);
            }
        }
        if Instant::now() >= deadline {
            return (last_content, false);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn role_for_name(name: &str) -> Option<&'static str> {
    if name == "TimeInnerTextBlock" {
        Some("time")
    } else if name == "DateInnerTextBlock" {
        Some("date")
    } else if name.contains("LanguageInnerTextBlock") {
        Some("language")
    } else if name.contains("BatteryTextBlock") {
        Some("battery")
    } else if name.contains("AdaptiveTextBlock") {
        Some("adaptive_text")
    } else if name.contains("NotifyItemIcon") {
        Some("notify_icon")
    } else {
        None
    }
}

fn key_properties(node: &VisualNode) -> BTreeMap<String, String> {
    const NAMES: &[&str] = &[
        "Text",
        "Foreground",
        "Background",
        "ActualWidth",
        "ActualHeight",
        "Width",
        "Height",
        "Visibility",
        "Opacity",
        "FontSize",
        "FontFamily",
        "AutomationProperties.AutomationId",
        "AutomationId",
    ];
    let mut result = BTreeMap::new();
    for property in &node.properties {
        if NAMES.contains(&property.property.as_str()) {
            let mut value = property.value.clone();
            if let Some(resolved) = &property.resolved {
                if let Some(color) = resolved.properties.get("Color") {
                    value = color.clone();
                    result
                        .entry(format!("{}.handle", property.property))
                        .or_insert_with(|| property.value.clone());
                }
                for (name, resolved_value) in &resolved.properties {
                    result
                        .entry(format!("{}.{}", property.property, name))
                        .or_insert_with(|| resolved_value.clone());
                }
            }
            result.entry(property.property.clone()).or_insert(value);
        }
    }
    result
}

struct ProbeMetadata {
    target_pid: u32,
    target_process: String,
    endpoint: String,
    tap_dll: String,
    initialization_hr: String,
    tap_log_path: String,
    completed: bool,
}

fn parse_log(content: &str, metadata: ProbeMetadata) -> Result<XamlProbeReport, String> {
    let mut nodes = Vec::new();
    let mut node_index: HashMap<String, usize> = HashMap::new();
    let mut advised_hr = None;
    let mut snapshot_nodes = None;
    let mut unadvised_hr = None;
    let mut tap_error = None;

    for (line_index, line) in content.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(line)
            .map_err(|error| format!("解析 TAP 日志第 {} 行失败: {error}", line_index + 1))?;
        match value.get("event").and_then(Value::as_str) {
            Some("advised") => {
                advised_hr = value.get("hr").and_then(Value::as_str).map(str::to_string);
            }
            Some("node") => {
                let node: VisualNode = serde_json::from_value(value)
                    .map_err(|error| format!("解析 TAP 节点失败: {error}"))?;
                if let Some(&index) = node_index.get(&node.handle) {
                    nodes[index] = node;
                } else {
                    node_index.insert(node.handle.clone(), nodes.len());
                    nodes.push(node);
                }
            }
            Some("snapshot") => {
                snapshot_nodes = value
                    .get("nodes")
                    .and_then(Value::as_u64)
                    .map(|count| count as usize);
            }
            Some("unadvised") => {
                unadvised_hr = value.get("hr").and_then(Value::as_str).map(str::to_string);
            }
            Some("error") => {
                tap_error = value
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
            _ => {}
        }
    }

    if let Some(message) = tap_error {
        return Err(format!("TAP DLL 报告错误: {message}"));
    }

    let mut named_elements = Vec::new();
    let mut found_targets: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for node in &nodes {
        if node.name.is_empty() {
            continue;
        }
        let role = role_for_name(&node.name);
        if let Some(role) = role {
            found_targets
                .entry(role.to_string())
                .or_default()
                .push(node.handle.clone());
        }
        named_elements.push(NamedElement {
            role: role.map(str::to_string),
            name: node.name.clone(),
            element_type: node.element_type.clone(),
            handle: node.handle.clone(),
            parent: node.parent.clone(),
            key_properties: key_properties(node),
        });
    }

    let connected = matches!(advised_hr.as_deref(), Some("0x0") | Some("0x00000000"));
    Ok(XamlProbeReport {
        generated_at_unix_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or(0),
        target_pid: metadata.target_pid,
        target_process: metadata.target_process,
        endpoint: metadata.endpoint,
        tap_dll: metadata.tap_dll,
        initialization_hr: metadata.initialization_hr,
        advised_hr,
        snapshot_nodes,
        unadvised_hr,
        completed: metadata.completed,
        connected,
        total_nodes: nodes.len(),
        named_nodes: named_elements.len(),
        nodes,
        named_elements,
        found_targets,
        tap_log_path: metadata.tap_log_path,
        limitations: vec![
            "只读 XAML Diagnostics 快照；不调用 SetProperty/ClearProperty",
            "屏幕坐标、逐字符布局和图标原始资源仍需后续基于节点句柄继续验证",
        ],
    })
}

pub fn probe(
    target_pid: u32,
    target_process: String,
    tap_dll: &Path,
    duration_ms: u32,
    allow_explorer: bool,
) -> Result<XamlProbeReport, String> {
    if !allow_explorer && crate::uia::process_ids("explorer.exe").contains(&target_pid) {
        return Err(
            "拒绝对 Explorer 执行 XAML Diagnostics；确认风险并准备恢复后请显式加 --allow-explorer。"
                .to_string(),
        );
    }
    let tap_dll = absolute_path(tap_dll)?;
    let duration_ms = duration_ms.clamp(100, 30_000);
    let session = start_session(target_pid, &tap_dll, duration_ms)?;

    let (content, completed) = wait_for_log(
        &session.log_path,
        Duration::from_millis(u64::from(duration_ms) + 4_000),
    );
    if content.is_empty() {
        return Err(format!(
            "未收到 TAP 日志: {}（目标可能不是系统 XAML 进程）",
            session.log_path.display()
        ));
    }

    parse_log(
        &content,
        ProbeMetadata {
            target_pid,
            target_process,
            endpoint: session.endpoint,
            tap_dll: session.tap_dll,
            initialization_hr: session.initialization_hr,
            tap_log_path: session.log_path.to_string_lossy().to_string(),
            completed,
        },
    )
}
