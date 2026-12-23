//! 只读 UI Automation 任务栏探针。
//!
//! 只调用 Windows 公开的 UI Automation COM 接口，读取元素的可访问性属性；
//! 不注入 Explorer、不修改任何 XAML 属性，也不捕获屏幕。

use serde::Serialize;
use windows::core::Result;
use windows::Win32::Foundation::{CloseHandle, HWND, INVALID_HANDLE_VALUE, LPARAM, RECT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, TreeScope_Descendants,
    UIA_ButtonControlTypeId, UIA_CustomControlTypeId, UIA_EditControlTypeId,
    UIA_GroupControlTypeId, UIA_ImageControlTypeId, UIA_IsTextPatternAvailablePropertyId,
    UIA_PaneControlTypeId, UIA_SeparatorControlTypeId, UIA_TextControlTypeId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaskbarWindow {
    pub hwnd: String,
    pub class_name: String,
    pub visible: bool,
    pub bounds: Rect,
    pub elements: Vec<ElementInfo>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ElementInfo {
    pub control_type: String,
    pub control_type_id: i32,
    pub class_name: String,
    pub automation_id: String,
    pub name: String,
    pub bounds: Rect,
    pub is_system_tray: bool,
    pub is_clock_candidate: bool,
    pub is_input_indicator: bool,
    pub is_network_like: bool,
    pub is_volume_like: bool,
    pub is_battery_like: bool,
    pub is_app_notify_icon: bool,
    pub text_pattern_supported: bool,
    pub framework_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProbeReport {
    pub generated_at_unix_ms: u128,
    pub os_version: String,
    pub explorer_pid: Option<u32>,
    pub source: &'static str,
    pub taskbars: Vec<TaskbarWindow>,
    pub total_elements: usize,
    pub system_tray_elements: usize,
    pub clock_candidates: usize,
    pub tray_icon_candidates: usize,
    pub limitations: Vec<&'static str>,
}

pub fn process_ids(exe_name: &str) -> Vec<u32> {
    let expected = if exe_name.to_ascii_lowercase().ends_with(".exe") {
        exe_name.to_string()
    } else {
        format!("{exe_name}.exe")
    };
    let mut pids = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return pids;
        };
        if snapshot == INVALID_HANDLE_VALUE {
            return pids;
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if exe.eq_ignore_ascii_case(&expected) {
                    pids.push(entry.th32ProcessID);
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
    pids
}

fn explorer_pids() -> Vec<u32> {
    process_ids("explorer.exe")
}

fn find_taskbar_windows(explorer_pids: &[u32]) -> Vec<HWND> {
    struct Search<'a> {
        pids: &'a [u32],
        handles: Vec<HWND>,
    }

    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
        let search = &mut *(lparam.0 as *mut Search);
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if !search.pids.contains(&pid) {
            return true.into();
        }
        let mut class_name = [0u16; 64];
        let len = unsafe { GetClassNameW(hwnd, &mut class_name) };
        let class = String::from_utf16_lossy(&class_name[..len.max(0) as usize]);
        if class == "Shell_TrayWnd" || class == "Shell_SecondaryTrayWnd" {
            search.handles.push(hwnd);
        }
        true.into()
    }

    let mut search = Search {
        pids: explorer_pids,
        handles: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(callback), LPARAM(&mut search as *mut Search as isize));
    }
    search.handles
}

fn read_name(element: &IUIAutomationElement) -> String {
    unsafe {
        element
            .CurrentName()
            .map(|v| v.to_string())
            .unwrap_or_default()
    }
}

fn read_class_name(element: &IUIAutomationElement) -> String {
    unsafe {
        element
            .CurrentClassName()
            .map(|v| v.to_string())
            .unwrap_or_default()
    }
}

fn read_automation_id(element: &IUIAutomationElement) -> String {
    unsafe {
        element
            .CurrentAutomationId()
            .map(|v| v.to_string())
            .unwrap_or_default()
    }
}

fn read_control_type(element: &IUIAutomationElement) -> i32 {
    unsafe { element.CurrentControlType().map(|v| v.0).unwrap_or(0) }
}

fn control_type_name(id: i32) -> &'static str {
    let button = UIA_ButtonControlTypeId.0;
    let image = UIA_ImageControlTypeId.0;
    let text = UIA_TextControlTypeId.0;
    let pane = UIA_PaneControlTypeId.0;
    let group = UIA_GroupControlTypeId.0;
    let edit = UIA_EditControlTypeId.0;
    let separator = UIA_SeparatorControlTypeId.0;
    let custom = UIA_CustomControlTypeId.0;
    match id {
        x if x == button => "Button",
        x if x == image => "Image",
        x if x == text => "Text",
        x if x == pane => "Pane",
        x if x == group => "Group",
        x if x == edit => "Edit",
        x if x == separator => "Separator",
        x if x == custom => "Custom",
        _ => "Other",
    }
}

fn read_rect(element: &IUIAutomationElement) -> Rect {
    let rect = unsafe { element.CurrentBoundingRectangle().unwrap_or_default() };
    Rect {
        left: rect.left,
        top: rect.top,
        width: rect.right - rect.left,
        height: rect.bottom - rect.top,
    }
}

fn supports_text_pattern(element: &IUIAutomationElement) -> bool {
    unsafe {
        match element.GetCurrentPropertyValue(UIA_IsTextPatternAvailablePropertyId) {
            Ok(v) if v.Anonymous.Anonymous.vt.0 == windows::Win32::System::Variant::VT_BOOL.0 => {
                v.Anonymous.Anonymous.Anonymous.boolVal.0 != 0
            }
            _ => false,
        }
    }
}

fn framework_ids(element: &IUIAutomationElement) -> Vec<String> {
    let mut ids = Vec::new();
    if let Ok(id) = unsafe { element.CurrentFrameworkId() } {
        let text = id.to_string();
        if !text.is_empty() {
            ids.push(text);
        }
    }
    ids
}

fn describe(element: &IUIAutomationElement) -> ElementInfo {
    let control_type_id = read_control_type(element);
    let class_name = read_class_name(element);
    let automation_id = read_automation_id(element);
    let name = read_name(element);
    let bounds = read_rect(element);
    let lower_name = name.to_lowercase();
    let is_system_tray = class_name.starts_with("SystemTray.");
    let is_clock_candidate = name.starts_with("时钟") || name.starts_with("Clock");
    let is_input_indicator = name.contains("输入指示")
        || class_name.contains("Language")
        || automation_id.contains("Language");
    let is_network_like = name.starts_with("网络")
        || name.contains("无线")
        || lower_name.contains("network")
        || lower_name.contains("wifi");
    let is_volume_like = name.starts_with("音量")
        || name.contains("扬声器")
        || lower_name.contains("volume")
        || lower_name.contains("speaker");
    let is_battery_like = name.starts_with("电源")
        || name.starts_with("电池")
        || lower_name.contains("battery")
        || lower_name.contains("power");
    let is_app_notify_icon = automation_id == "NotifyItemIcon";
    ElementInfo {
        control_type: control_type_name(control_type_id).to_string(),
        control_type_id,
        class_name,
        automation_id,
        name,
        bounds,
        is_system_tray,
        is_clock_candidate,
        is_input_indicator,
        is_network_like,
        is_volume_like,
        is_battery_like,
        is_app_notify_icon,
        text_pattern_supported: supports_text_pattern(element),
        framework_ids: framework_ids(element),
    }
}

pub fn probe() -> Result<ProbeReport> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let result = (|| -> Result<ProbeReport> {
        let automation: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }?;
        let pids = explorer_pids();
        let windows = find_taskbar_windows(&pids);
        let mut taskbars = Vec::new();
        for hwnd in windows {
            let mut class_name = [0u16; 64];
            let len = unsafe { GetClassNameW(hwnd, &mut class_name) };
            let class = String::from_utf16_lossy(&class_name[..len.max(0) as usize]);
            let mut rect = RECT::default();
            let _ = unsafe { GetWindowRect(hwnd, &mut rect) };
            let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
            let taskbar_hwnd = Rect {
                left: rect.left,
                top: rect.top,
                width: rect.right - rect.left,
                height: rect.bottom - rect.top,
            };
            let mut elements = Vec::new();
            if let Ok(taskbar) = unsafe { automation.ElementFromHandle(hwnd) } {
                if let Ok(condition) = unsafe { automation.CreateTrueCondition() } {
                    if let Ok(found) = unsafe { taskbar.FindAll(TreeScope_Descendants, &condition) }
                    {
                        let count = unsafe { found.Length() }.unwrap_or(0);
                        for index in 0..count {
                            if let Ok(element) = unsafe { found.GetElement(index) } {
                                let info = describe(&element);
                                if !info.name.is_empty()
                                    || info.is_system_tray
                                    || !info.automation_id.is_empty()
                                {
                                    elements.push(info);
                                }
                            }
                        }
                    }
                }
            }
            taskbars.push(TaskbarWindow {
                hwnd: format!("0x{:X}", hwnd.0 as usize),
                class_name: class,
                visible,
                bounds: taskbar_hwnd,
                elements,
            });
        }
        let total_elements = taskbars.iter().map(|t| t.elements.len()).sum();
        let system_tray_elements = taskbars
            .iter()
            .flat_map(|t| t.elements.iter())
            .filter(|e| e.is_system_tray)
            .count();
        let clock_candidates = taskbars
            .iter()
            .flat_map(|t| t.elements.iter())
            .filter(|e| e.is_clock_candidate)
            .count();
        let tray_icon_candidates = taskbars
            .iter()
            .flat_map(|t| t.elements.iter())
            .filter(|e| e.is_app_notify_icon)
            .count();
        Ok(ProbeReport {
            generated_at_unix_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0),
            os_version: os_version(),
            explorer_pid: pids.first().copied(),
            source: "Windows UI Automation (read-only)",
            taskbars,
            total_elements,
            system_tray_elements,
            clock_candidates,
            tray_icon_candidates,
            limitations: vec![
                "UIA 只提供可访问性视图，不是 XAML Visual Tree；不提供 XAML 类型、Foreground、真实图标资源",
                "UIA 的时钟节点只提供合并后的名称字符串，不提供逐字符布局/矩形",
                "本探针不读取像素、不修改任何任务栏属性",
            ],
        })
    })();
    unsafe {
        CoUninitialize();
    }
    result
}

/// 只读取主任务栏窗口的当前矩形，不枚举 UIA 子树。
///
/// 自适应采样每秒调用一次，用来判断任务栏是否移动或隐藏；
/// 完整的 UIA 枚举开销约 300ms，只在布局变化时才需要。
pub fn taskbar_bounds() -> Option<Rect> {
    let pids = explorer_pids();
    let handles = find_taskbar_windows(&pids);
    let hwnd = handles.iter().copied().find(|hwnd| {
        let mut class_name = [0u16; 64];
        let len = unsafe { GetClassNameW(*hwnd, &mut class_name) };
        String::from_utf16_lossy(&class_name[..len.max(0) as usize]) == "Shell_TrayWnd"
    })?;
    let mut rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rect) }.ok()?;
    Some(Rect {
        left: rect.left,
        top: rect.top,
        width: rect.right - rect.left,
        height: rect.bottom - rect.top,
    })
}

fn os_version() -> String {
    // GetVersionExW 会受兼容性垫片影响；RtlGetVersion 返回内核真实版本。
    #[repr(C)]
    struct OsVersionInfo {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        service_pack: [u16; 128],
    }
    #[link(name = "ntdll")]
    extern "system" {
        fn RtlGetVersion(info: *mut OsVersionInfo) -> i32;
    }
    let mut info = OsVersionInfo {
        size: std::mem::size_of::<OsVersionInfo>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        platform: 0,
        service_pack: [0; 128],
    };
    let status = unsafe { RtlGetVersion(&mut info) };
    if status == 0 {
        format!("{}.{}.{}", info.major, info.minor, info.build)
    } else {
        "unknown".to_string()
    }
}
