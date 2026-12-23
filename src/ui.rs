//! LumaBar 主界面。
//! 使用低内存 GDI 双缓冲绘制像素风界面，关闭字体抗锯齿。

use crate::autostart;
use crate::settings;
use crate::taskbar::{TaskbarPhase, TaskbarService, TaskbarStatus};
use crate::tray;
use std::ffi::c_void;
use std::mem::size_of;
use std::path::PathBuf;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontIndirectW, DeleteDC,
    DeleteObject, DrawTextW, EndPaint, GetStockObject, InvalidateRect, PatBlt, SelectObject,
    SetBkMode, SetDCBrushColor, SetMapMode, SetTextColor, SetViewportExtEx, SetWindowExtEx,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DC_BRUSH, DC_PEN, DEFAULT_CHARSET, DIB_RGB_COLORS,
    DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HBITMAP, HBRUSH, HDC, HFONT,
    HGDIOBJ, LOGFONTW, MM_ANISOTROPIC, NONANTIALIASED_QUALITY, PAINTSTRUCT, PATCOPY, SRCCOPY,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    FindWindowW, GetClientRect, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, LoadCursorW,
    LoadIconW, LoadImageW, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassExW, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, ShowWindow, TranslateMessage, CREATESTRUCTW,
    CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HICON, IDC_ARROW, IDC_HAND, IDI_APPLICATION, IMAGE_ICON,
    LR_DEFAULTCOLOR, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, SM_CXICON, SM_CXSCREEN, SM_CXSMICON,
    SM_CYICON, SM_CYSCREEN, SM_CYSMICON, SW_HIDE, SW_RESTORE, WINDOW_EX_STYLE, WM_CLOSE,
    WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONUP, WM_SIZE, WM_TIMER,
    WNDCLASSEXW, WS_CAPTION, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
};

const WINDOW_W: f32 = 500.0;
const WINDOW_H: f32 = 420.0;
const VERSION_TEXT: &str = concat!("任务栏外观控制 · v", env!("CARGO_PKG_VERSION"));
const TIMER_ID: usize = 1;
const WM_MOUSELEAVE: u32 = 0x02A3;
// 真正退出：托盘菜单“退出”和界面“退出”按钮都发此消息，与“关闭到托盘”区分。
const WM_LUMABAR_EXIT: u32 = 0x8000 + 2;

const BG: u32 = 0xDCEBFA;
const CLOUD: u32 = 0xF8FBFF;
const CARD: u32 = 0xFFFDF5;
const INK: u32 = 0x1E293B;
const MUTED: u32 = 0x475569;
const SHADOW: u32 = 0x7FA7D9;
const ACCENT: u32 = 0x3B82F6;
const ACCENT_HOVER: u32 = 0x2563EB;
const ACCENT_PRESSED: u32 = 0x1D4ED8;
const ACCENT_SOFT: u32 = 0xDBEAFE;
const ACCENT_LIGHT: u32 = 0xBFDBFE;
const ACCENT_DARK: u32 = 0x2563EB;
const SUN: u32 = 0xFACC15;
const SUCCESS: u32 = 0x16A34A;
const SUCCESS_SOFT: u32 = 0xDCFCE7;
const WARN: u32 = 0xD97706;
const WARN_SOFT: u32 = 0xFEF3C7;
const DANGER: u32 = 0xDC2626;
const DANGER_SOFT: u32 = 0xFEE2E2;
const TRACK_OFF: u32 = 0x94A3B8;
const TRACK_OFF_HOVER: u32 = 0x64748B;
const SURFACE_SOFT: u32 = 0xF1F5F9;

#[derive(Clone, Copy, PartialEq, Eq)]
enum HitZone {
    None,
    Toggle,
    Adaptive,
    Autostart,
    Exit,
}

#[derive(Clone, Copy)]
enum TextAlignment {
    Left,
    Center,
}

#[derive(Clone, Copy)]
struct GdiTextFormat {
    font: HFONT,
    alignment: TextAlignment,
}

struct TextFormats {
    brand: GdiTextFormat,
    subtitle: GdiTextFormat,
    title: GdiTextFormat,
    body: GdiTextFormat,
    badge: GdiTextFormat,
    toggle_label: GdiTextFormat,
    button: GdiTextFormat,
    footer: GdiTextFormat,
}

struct UiApp {
    hwnd: HWND,
    formats: TextFormats,
    buffer_dc: HDC,
    buffer_bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    old_brush: HGDIOBJ,
    old_pen: HGDIOBJ,
    buffer_width: i32,
    buffer_height: i32,
    service: TaskbarService,
    hover: HitZone,
    pressed: HitZone,
    autostart: bool,
    dpi: f32,
    width: f32,
    height: f32,
    arrow_cursor: windows::Win32::UI::WindowsAndMessaging::HCURSOR,
    hand_cursor: windows::Win32::UI::WindowsAndMessaging::HCURSOR,
    tray: Option<tray::TrayIcon>,
}

impl UiApp {
    fn new(tap_dll: PathBuf) -> Result<Self, String> {
        let formats = create_formats()?;
        let arrow_cursor = unsafe { LoadCursorW(None, IDC_ARROW) }
            .map_err(|error| format!("加载箭头光标失败: {error}"))?;
        let hand_cursor = unsafe { LoadCursorW(None, IDC_HAND) }
            .map_err(|error| format!("加载手形光标失败: {error}"))?;
        Ok(Self {
            hwnd: HWND::default(),
            formats,
            buffer_dc: HDC::default(),
            buffer_bitmap: HBITMAP::default(),
            old_bitmap: HGDIOBJ::default(),
            old_brush: HGDIOBJ::default(),
            old_pen: HGDIOBJ::default(),
            buffer_width: 0,
            buffer_height: 0,
            service: TaskbarService::start(tap_dll, settings::load()),
            hover: HitZone::None,
            pressed: HitZone::None,
            autostart: autostart::is_enabled().unwrap_or(false),
            dpi: 96.0,
            width: WINDOW_W,
            height: WINDOW_H,
            arrow_cursor,
            hand_cursor,
            tray: None,
        })
    }

    fn configure_window(&self) {
        let corner = DWMWCP_DONOTROUND;
        let caption = colorref(BG);
        let text = colorref(INK);
        let border = colorref(INK);
        unsafe {
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const _ as *const c_void,
                size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_CAPTION_COLOR,
                &caption as *const _ as *const c_void,
                size_of::<COLORREF>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_TEXT_COLOR,
                &text as *const _ as *const c_void,
                size_of::<COLORREF>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_BORDER_COLOR,
                &border as *const _ as *const c_void,
                size_of::<COLORREF>() as u32,
            );
        }
    }

    fn ensure_target(&mut self) -> Result<(), String> {
        if !self.buffer_bitmap.0.is_null() {
            return Ok(());
        }
        self.resize_target();
        if self.buffer_bitmap.0.is_null() {
            Err("创建 GDI 双缓冲失败".to_string())
        } else {
            Ok(())
        }
    }

    fn resize_target(&mut self) {
        let mut rect = RECT::default();
        if unsafe { GetClientRect(self.hwnd, &mut rect) }.is_err() {
            return;
        }
        let width = (rect.right - rect.left).max(1);
        let height = (rect.bottom - rect.top).max(1);
        let dpi = unsafe { GetDpiForWindow(self.hwnd) } as f32;
        self.dpi = if dpi > 0.0 { dpi } else { 96.0 };
        self.width = width as f32 * 96.0 / self.dpi;
        self.height = height as f32 * 96.0 / self.dpi;
        if width == self.buffer_width && height == self.buffer_height {
            unsafe {
                let _ = SetViewportExtEx(
                    self.buffer_dc,
                    self.dpi.round() as i32,
                    self.dpi.round() as i32,
                    None,
                );
            }
            return;
        }

        if self.buffer_dc.0.is_null() {
            self.buffer_dc = unsafe { CreateCompatibleDC(None) };
            if self.buffer_dc.0.is_null() {
                return;
            }
            // 使用系统库存画刷/画笔，靠 DC 颜色切换绘制，避免频繁创建 GDI 对象。
            self.old_brush = unsafe { SelectObject(self.buffer_dc, GetStockObject(DC_BRUSH)) };
            self.old_pen = unsafe { SelectObject(self.buffer_dc, GetStockObject(DC_PEN)) };
        }
        if !self.buffer_bitmap.0.is_null() {
            unsafe {
                let _ = SelectObject(self.buffer_dc, self.old_bitmap);
                let _ = DeleteObject(HGDIOBJ(self.buffer_bitmap.0));
            }
        }

        let bitmap_info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // 负高度表示自上而下的位图，与 Windows 屏幕坐标一致。
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bitmap = match unsafe {
            CreateDIBSection(
                Some(self.buffer_dc),
                &bitmap_info,
                DIB_RGB_COLORS,
                &mut bits,
                None,
                0,
            )
        } {
            Ok(bitmap) => bitmap,
            Err(_) => return,
        };
        self.buffer_bitmap = bitmap;
        self.buffer_width = width;
        self.buffer_height = height;
        unsafe {
            self.old_bitmap = SelectObject(self.buffer_dc, HGDIOBJ(self.buffer_bitmap.0));
            let _ = SetBkMode(self.buffer_dc, TRANSPARENT);
            let _ = SetMapMode(self.buffer_dc, MM_ANISOTROPIC);
            let _ = SetWindowExtEx(self.buffer_dc, 96, 96, None);
            let _ = SetViewportExtEx(
                self.buffer_dc,
                self.dpi.round() as i32,
                self.dpi.round() as i32,
                None,
            );
        }
    }

    fn restore_enabled(&self) -> bool {
        self.service.active_desired() || self.service.status().phase != TaskbarPhase::Off
    }

    fn hit_test(&self, x: f32, y: f32) -> HitZone {
        if point_in_rect(x, y, 350.0, 96.0, 128.0, 90.0) {
            HitZone::Toggle
        } else if point_in_rect(x, y, 350.0, 200.0, 128.0, 90.0) {
            HitZone::Adaptive
        } else if point_in_rect(x, y, 44.0, 320.0, 158.0, 38.0) {
            HitZone::Autostart
        } else if point_in_rect(x, y, 382.0, 322.0, 78.0, 34.0) {
            HitZone::Exit
        } else {
            HitZone::None
        }
    }

    fn lparam_to_dip(&self, lparam: LPARAM) -> (f32, f32) {
        let x = (lparam.0 & 0xFFFF) as u16 as i16 as f32 * 96.0 / self.dpi;
        let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as f32 * 96.0 / self.dpi;
        (x, y)
    }

    fn update_hover(&mut self, lparam: LPARAM) {
        let (x, y) = self.lparam_to_dip(lparam);
        let zone = self.hit_test(x, y);
        if zone != self.hover {
            self.hover = zone;
            let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
        }
        unsafe {
            SetCursor(Some(if zone == HitZone::None {
                self.arrow_cursor
            } else {
                self.hand_cursor
            }));
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut track);
        }
    }

    fn execute(&mut self, zone: HitZone) {
        match zone {
            HitZone::Toggle => {
                let enabled = !self.service.desired();
                report_save(self.service.set_enabled(enabled));
            }
            HitZone::Adaptive => {
                let enabled = !self.service.adaptive_desired();
                report_save(self.service.set_adaptive_enabled(enabled));
            }
            HitZone::Autostart => self.toggle_autostart(),
            HitZone::Exit => unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_LUMABAR_EXIT, WPARAM(0), LPARAM(0));
            },
            HitZone::None => {}
        }
    }

    fn toggle_autostart(&mut self) {
        let target = !self.autostart;
        match autostart::set_enabled(target) {
            Ok(()) => self.autostart = target,
            Err(error) => show_message("LumaBar", &format!("设置开机自启动失败：{error}"), true),
        }
    }

    fn tooltip_text(&self) -> String {
        let status = self.service.status();
        let active = self.service.active_desired();
        let phase = effective_phase(status, active);
        let state = match phase {
            TaskbarPhase::On if self.service.adaptive_desired() && self.service.desired() => {
                "透明与自适应已启用"
            }
            TaskbarPhase::On if self.service.adaptive_desired() => "系统托盘自适应已启用",
            TaskbarPhase::On => "透明已启用",
            TaskbarPhase::Connecting | TaskbarPhase::Off if active => "正在连接",
            TaskbarPhase::Restoring => "正在恢复",
            TaskbarPhase::Error => "连接异常",
            _ => "未启用",
        };
        format!("LumaBar - {state}")
    }

    fn init_tray(&mut self, icon: HICON) {
        let mut tray_icon = tray::TrayIcon::new(self.hwnd, icon);
        let tooltip = self.tooltip_text();
        let _ = tray_icon.add(&tooltip);
        self.tray = Some(tray_icon);
    }

    fn refresh_tray_tooltip(&mut self) {
        let tooltip = self.tooltip_text();
        if let Some(tray_icon) = self.tray.as_mut() {
            tray_icon.set_tooltip(&tooltip);
        }
    }

    fn show_tray_menu(&mut self) {
        let transparent = self.service.desired();
        let adaptive = self.service.adaptive_desired();
        let restore_enabled = self.restore_enabled();
        let Some(tray_icon) = self.tray.as_ref() else {
            return;
        };
        if let Some(command) =
            tray_icon.show_menu(transparent, adaptive, restore_enabled, self.autostart)
        {
            self.handle_tray_command(command);
        }
    }

    fn handle_tray_command(&mut self, command: usize) {
        match command {
            tray::CMD_SHOW => self.show_main_window(),
            tray::CMD_TOGGLE => {
                let enabled = !self.service.desired();
                report_save(self.service.set_enabled(enabled));
            }
            tray::CMD_ADAPTIVE => {
                let enabled = !self.service.adaptive_desired();
                report_save(self.service.set_adaptive_enabled(enabled));
            }
            tray::CMD_RESTORE => report_save(self.service.restore_default()),
            tray::CMD_AUTOSTART => self.toggle_autostart(),
            tray::CMD_EXIT => unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_LUMABAR_EXIT, WPARAM(0), LPARAM(0));
            },
            _ => {}
        }
    }

    fn show_main_window(&mut self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    // 关闭窗口时隐藏到托盘，后台继续维持透明任务栏。
    fn hide_to_tray(&mut self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn exit_app(&mut self) {
        if let Some(mut tray_icon) = self.tray.take() {
            tray_icon.remove();
        }
        self.service.shutdown();
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    fn render(&mut self, window_dc: HDC) {
        if self.ensure_target().is_err() {
            return;
        }
        unsafe {
            let _ = SetDCBrushColor(self.buffer_dc, colorref(BG));
            let _ = PatBlt(
                self.buffer_dc,
                0,
                0,
                self.width.ceil() as i32,
                self.height.ceil() as i32,
                PATCOPY,
            );
        }

        draw_ui(
            self.buffer_dc,
            &self.formats,
            self.width,
            self.height,
            &self.service,
            self.autostart,
            self.hover,
            self.pressed,
        );

        unsafe {
            // BitBlt 使用物理像素，切回 MM_TEXT 后再把整帧复制到窗口。
            let _ = SetMapMode(self.buffer_dc, windows::Win32::Graphics::Gdi::MM_TEXT);
            let _ = BitBlt(
                window_dc,
                0,
                0,
                self.buffer_width,
                self.buffer_height,
                Some(self.buffer_dc),
                0,
                0,
                SRCCOPY,
            );
            let _ = SetMapMode(self.buffer_dc, MM_ANISOTROPIC);
        }
    }
}

impl Drop for UiApp {
    fn drop(&mut self) {
        self.service.shutdown();
        unsafe {
            if !self.buffer_dc.0.is_null() {
                if !self.buffer_bitmap.0.is_null() {
                    let _ = SelectObject(self.buffer_dc, self.old_bitmap);
                    let _ = DeleteObject(HGDIOBJ(self.buffer_bitmap.0));
                }
                if !self.old_brush.0.is_null() {
                    let _ = SelectObject(self.buffer_dc, self.old_brush);
                }
                if !self.old_pen.0.is_null() {
                    let _ = SelectObject(self.buffer_dc, self.old_pen);
                }
                let _ = DeleteDC(self.buffer_dc);
            }
        }
        delete_formats(&self.formats);
    }
}

fn create_formats() -> Result<TextFormats, String> {
    let ui = "Microsoft YaHei UI";
    let mono = "Consolas";
    Ok(TextFormats {
        brand: make_format(mono, 24, 700, TextAlignment::Left)?,
        subtitle: make_format(ui, 12, 600, TextAlignment::Left)?,
        title: make_format(ui, 22, 700, TextAlignment::Left)?,
        body: make_format(ui, 14, 600, TextAlignment::Left)?,
        badge: make_format(ui, 13, 700, TextAlignment::Center)?,
        toggle_label: make_format(ui, 13, 700, TextAlignment::Center)?,
        button: make_format(ui, 14, 700, TextAlignment::Center)?,
        footer: make_format(ui, 13, 600, TextAlignment::Left)?,
    })
}

fn make_format(
    family: &str,
    size: i32,
    weight: i32,
    alignment: TextAlignment,
) -> Result<GdiTextFormat, String> {
    let mut log_font = LOGFONTW {
        lfHeight: -size,
        lfWeight: weight,
        lfCharSet: DEFAULT_CHARSET,
        // 关闭抗锯齿和 ClearType，保证像素风字形边缘锐利。
        lfQuality: NONANTIALIASED_QUALITY,
        ..Default::default()
    };
    for (slot, unit) in log_font.lfFaceName.iter_mut().zip(family.encode_utf16()) {
        *slot = unit;
    }
    let font = unsafe { CreateFontIndirectW(&log_font) };
    if font.0.is_null() {
        return Err("创建界面字体失败".to_string());
    }
    Ok(GdiTextFormat { font, alignment })
}

fn delete_formats(formats: &TextFormats) {
    for format in [
        formats.brand,
        formats.subtitle,
        formats.title,
        formats.body,
        formats.badge,
        formats.toggle_label,
        formats.button,
        formats.footer,
    ] {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(format.font.0));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_ui(
    target: HDC,
    formats: &TextFormats,
    width: f32,
    _height: f32,
    service: &TaskbarService,
    autostart_enabled: bool,
    hover: HitZone,
    pressed: HitZone,
) {
    let status = service.status();
    let transparent = service.desired();
    let adaptive = service.adaptive_desired();
    let active = transparent || adaptive;
    let phase = effective_phase(status, active);
    let transparent_badge = mode_badge(transparent, phase);
    let adaptive_badge = mode_badge(adaptive, phase);

    draw_pixel_cloud(target, 382, 22, CLOUD);
    draw_pixel_sparkle(target, 236, 25, SUN);
    draw_pixel_sparkle(target, 462, 58, ACCENT_LIGHT);

    // 顶部只保留品牌图标和名称。
    draw_brand_icon(target, 28, 22);
    draw_text(target, &formats.brand, "LumaBar", 76, 17, 210, 34, INK);
    draw_text(
        target,
        &formats.subtitle,
        VERSION_TEXT,
        77,
        50,
        210,
        22,
        MUTED,
    );

    // 透明是主功能，系统托盘前景自适应可独立叠加；卡片底部预留徽章边距。
    draw_pixel_panel(target, 28, 84, 444, 220, CARD);
    draw_text(target, &formats.title, "透明任务栏", 48, 102, 280, 32, INK);
    draw_text(
        target,
        &formats.body,
        "透出桌面壁纸，保留图标和点击区域",
        48,
        138,
        286,
        24,
        MUTED,
    );
    draw_pixel_badge(
        target,
        formats,
        transparent_badge.0,
        transparent_badge.1,
        transparent_badge.2,
        48,
        166,
        88,
        28,
    );

    let switch_x = 372;
    draw_pixel_switch(
        target,
        switch_x,
        104,
        transparent,
        hover == HitZone::Toggle,
        pressed == HitZone::Toggle,
    );
    draw_text(
        target,
        &formats.toggle_label,
        if transparent {
            "已开启"
        } else {
            "点击开启"
        },
        switch_x - 18,
        152,
        112,
        24,
        if transparent { ACCENT } else { MUTED },
    );

    draw_text(
        target,
        &formats.title,
        "自适应任务栏颜色",
        48,
        206,
        300,
        32,
        INK,
    );
    draw_text(
        target,
        &formats.body,
        "时间日期与托盘图标自动适配黑白",
        48,
        242,
        286,
        24,
        MUTED,
    );
    draw_pixel_badge(
        target,
        formats,
        adaptive_badge.0,
        adaptive_badge.1,
        adaptive_badge.2,
        48,
        270,
        88,
        28,
    );
    draw_pixel_switch(
        target,
        switch_x,
        208,
        adaptive,
        hover == HitZone::Adaptive,
        pressed == HitZone::Adaptive,
    );
    draw_text(
        target,
        &formats.toggle_label,
        if adaptive {
            "已开启"
        } else {
            "点击开启"
        },
        switch_x - 18,
        256,
        112,
        24,
        if adaptive { ACCENT } else { MUTED },
    );

    // 底部保留开机自启动、退出按钮和当前运行状态。
    draw_pixel_panel(target, 28, 314, 444, 50, CARD);
    draw_pixel_checkbox(
        target,
        48,
        326,
        autostart_enabled,
        hover == HitZone::Autostart,
    );
    draw_text(
        target,
        &formats.footer,
        "开机自启动",
        78,
        322,
        126,
        30,
        if autostart_enabled { INK } else { MUTED },
    );
    draw_pixel_button(
        target,
        &formats.button,
        "退出",
        382,
        322,
        78,
        34,
        hover == HitZone::Exit,
        pressed == HitZone::Exit,
    );

    let footer_text = if matches!(
        phase,
        TaskbarPhase::On | TaskbarPhase::Connecting | TaskbarPhase::Restoring | TaskbarPhase::Error
    ) {
        status.message.as_str()
    } else {
        "关闭窗口后仍在托盘运行"
    };
    draw_pixel_indicator(target, 44, 380, if active { SUCCESS } else { MUTED });
    draw_text(
        target,
        &formats.footer,
        footer_text,
        60,
        372,
        360,
        26,
        MUTED,
    );

    // 窗口固定宽度，这里只保留宽度以提醒布局基于当前客户区尺寸。
    let _ = width;
}

fn mode_badge(desired: bool, phase: TaskbarPhase) -> (u32, u32, &'static str) {
    if !desired {
        return (SURFACE_SOFT, MUTED, "未启用");
    }
    match phase {
        TaskbarPhase::On => (SUCCESS_SOFT, SUCCESS, "已启用"),
        TaskbarPhase::Error => (DANGER_SOFT, DANGER, "连接异常"),
        TaskbarPhase::Restoring => (WARN_SOFT, WARN, "恢复中"),
        TaskbarPhase::Connecting | TaskbarPhase::Off => (ACCENT_SOFT, ACCENT, "连接中"),
    }
}

fn effective_phase(status: &TaskbarStatus, desired: bool) -> TaskbarPhase {
    if !desired && matches!(status.phase, TaskbarPhase::On | TaskbarPhase::Connecting) {
        TaskbarPhase::Restoring
    } else {
        status.phase
    }
}

fn draw_brand_icon(target: HDC, x: i32, y: i32) {
    fill_pixel_shape(target, x + 4, y + 4, 36, 36, SHADOW, 4);
    fill_pixel_shape(target, x, y, 36, 36, INK, 4);
    fill_pixel_shape(target, x + 2, y + 2, 32, 32, ACCENT, 2);
    fill_rect(target, x + 4, y + 4, 24, 3, ACCENT_LIGHT);
    fill_rect(target, x + 4, y + 7, 3, 20, ACCENT_LIGHT);
    fill_rect(target, x + 29, y + 7, 3, 20, ACCENT_DARK);
    fill_rect(target, x + 7, y + 29, 25, 3, ACCENT_DARK);
    fill_rect(target, x + 9, y + 8, 7, 17, CARD);
    fill_rect(target, x + 9, y + 19, 15, 6, CARD);
    fill_rect(target, x + 24, y + 7, 6, 6, ACCENT_LIGHT);
}

fn draw_pixel_panel(target: HDC, x: i32, y: i32, width: i32, height: i32, color: u32) {
    fill_pixel_shape(target, x + 5, y + 5, width, height, SHADOW, 4);
    fill_pixel_shape(target, x, y, width, height, INK, 4);
    fill_pixel_shape(target, x + 2, y + 2, width - 4, height - 4, color, 2);
}

#[allow(clippy::too_many_arguments)]
fn draw_pixel_badge(
    target: HDC,
    formats: &TextFormats,
    background: u32,
    foreground: u32,
    label: &str,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) {
    fill_pixel_shape(target, x, y, width, height, INK, 2);
    fill_rect(target, x + 2, y + 2, width - 4, height - 4, background);
    fill_rect(target, x + 11, y + 10, 6, 6, foreground);
    draw_text(
        target,
        &formats.badge,
        label,
        x + 18,
        y + 1,
        width - 22,
        height - 2,
        foreground,
    );
}

fn draw_pixel_switch(target: HDC, x: i32, y: i32, enabled: bool, hover: bool, pressed: bool) {
    let track = if enabled {
        if pressed {
            ACCENT_PRESSED
        } else if hover {
            ACCENT_HOVER
        } else {
            ACCENT
        }
    } else if pressed || hover {
        TRACK_OFF_HOVER
    } else {
        TRACK_OFF
    };
    fill_pixel_shape(target, x + 3, y + 3, 80, 42, SHADOW, 4);
    fill_pixel_shape(target, x, y, 80, 42, INK, 4);
    fill_pixel_shape(target, x + 3, y + 3, 74, 36, track, 2);
    let knob_x = if enabled { x + 45 } else { x + 5 };
    fill_pixel_shape(target, knob_x, y + 6, 30, 30, INK, 4);
    fill_pixel_shape(target, knob_x + 2, y + 8, 26, 26, CARD, 2);
    fill_rect(target, knob_x + 7, y + 12, 6, 4, ACCENT_SOFT);
}

fn draw_pixel_indicator(target: HDC, x: i32, y: i32, color: u32) {
    fill_pixel_shape(target, x, y, 10, 10, INK, 2);
    fill_rect(target, x + 2, y + 2, 6, 6, color);
}

fn draw_pixel_checkbox(target: HDC, x: i32, y: i32, checked: bool, hover: bool) {
    fill_pixel_shape(target, x, y, 22, 22, INK, 2);
    fill_rect(
        target,
        x + 2,
        y + 2,
        18,
        18,
        if hover { ACCENT_SOFT } else { CARD },
    );
    if checked {
        fill_rect(target, x + 4, y + 10, 4, 4, ACCENT);
        fill_rect(target, x + 8, y + 14, 4, 4, ACCENT);
        fill_rect(target, x + 12, y + 10, 4, 4, ACCENT);
        fill_rect(target, x + 16, y + 6, 4, 4, ACCENT);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_pixel_button(
    target: HDC,
    format: &GdiTextFormat,
    label: &str,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    hover: bool,
    pressed: bool,
) {
    let offset = if pressed { 2 } else { 0 };
    if !pressed {
        fill_pixel_shape(target, x + 3, y + 3, width, height, SHADOW, 4);
    }
    fill_pixel_shape(target, x + offset, y + offset, width, height, INK, 4);
    fill_pixel_shape(
        target,
        x + offset + 2,
        y + offset + 2,
        width - 4,
        height - 4,
        if hover { DANGER_SOFT } else { CARD },
        2,
    );
    draw_text(
        target,
        format,
        label,
        x + offset + 2,
        y + offset,
        width - 4,
        height - 2,
        DANGER,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    target: HDC,
    format: &GdiTextFormat,
    value: &str,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    rgb: u32,
) {
    if value.is_empty() {
        return;
    }
    let mut text: Vec<u16> = value.encode_utf16().collect();
    let mut rect = RECT {
        left: x,
        top: y,
        right: x + width,
        bottom: y + height,
    };
    let flags = DT_NOPREFIX
        | DT_SINGLELINE
        | DT_VCENTER
        | match format.alignment {
            TextAlignment::Left => DT_LEFT,
            TextAlignment::Center => DT_CENTER,
        };
    unsafe {
        let old_font = SelectObject(target, HGDIOBJ(format.font.0));
        let _ = SetTextColor(target, colorref(rgb));
        let _ = SetBkMode(target, TRANSPARENT);
        let _ = DrawTextW(target, &mut text, &mut rect, flags);
        SelectObject(target, old_font);
    }
}

fn fill_rect(target: HDC, x: i32, y: i32, width: i32, height: i32, rgb: u32) {
    unsafe {
        let _ = SetDCBrushColor(target, colorref(rgb));
        let _ = PatBlt(target, x, y, width, height, PATCOPY);
    }
}

fn fill_pixel_shape(target: HDC, x: i32, y: i32, width: i32, height: i32, rgb: u32, cut: i32) {
    match cut {
        0 => fill_rect(target, x, y, width, height, rgb),
        2 => {
            fill_rect(target, x + 2, y, width - 4, height, rgb);
            fill_rect(target, x, y + 2, width, height - 4, rgb);
        }
        _ => {
            fill_rect(target, x + 4, y, width - 8, height, rgb);
            fill_rect(target, x + 2, y + 2, width - 4, height - 4, rgb);
            fill_rect(target, x, y + 4, width, height - 8, rgb);
        }
    }
}

fn draw_pixel_cloud(target: HDC, x: i32, y: i32, color: u32) {
    fill_pixel_shape(target, x, y + 6, 52, 10, color, 2);
    fill_pixel_shape(target, x + 10, y, 20, 12, color, 2);
    fill_pixel_shape(target, x + 29, y + 3, 12, 10, color, 2);
}

fn draw_pixel_sparkle(target: HDC, cx: i32, cy: i32, color: u32) {
    fill_rect(target, cx - 2, cy - 6, 4, 12, color);
    fill_rect(target, cx - 6, cy - 2, 12, 4, color);
}

fn point_in_rect(x: f32, y: f32, left: f32, top: f32, width: f32, height: f32) -> bool {
    x >= left && x <= left + width && y >= top && y <= top + height
}

// 颜色常量使用 0xRRGGBB，GDI 的 COLORREF 需要转换成 0x00BBGGRR。
fn colorref(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF))
}

fn report_save(result: Result<(), String>) {
    if let Err(error) = result {
        show_message("LumaBar", &format!("保存开关状态失败：{error}"), true);
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn activate_existing() -> bool {
    let class_name = wide("LumaBarMainWindow");
    let Ok(hwnd) = (unsafe { FindWindowW(PCWSTR(class_name.as_ptr()), PCWSTR::null()) }) else {
        return false;
    };
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = SetForegroundWindow(hwnd);
    }
    true
}

pub fn show_message(title: &str, message: &str, error: bool) {
    let title = wide(title);
    let message = wide(message);
    let icon = if error {
        MB_ICONERROR
    } else {
        MB_ICONINFORMATION
    };
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(message.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | icon,
        );
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        let create = &*(lparam.0 as *const CREATESTRUCTW);
        let app_ptr = create.lpCreateParams as *mut UiApp;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
        if !app_ptr.is_null() {
            (*app_ptr).hwnd = hwnd;
        }
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }

    if message == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }

    let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut UiApp;
    if app_ptr.is_null() {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let app = &mut *app_ptr;

    match message {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut paint);
            app.render(paint.hdc);
            let _ = EndPaint(hwnd, &paint);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            app.resize_target();
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_ID => {
            if app.service.poll() {
                app.refresh_tray_tooltip();
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        tray::WM_TRAY => {
            match lparam.0 as u32 {
                WM_RBUTTONUP => app.show_tray_menu(),
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => app.show_main_window(),
                _ => {}
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            app.update_hover(lparam);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if app.hover != HitZone::None {
                app.hover = HitZone::None;
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = app.lparam_to_dip(lparam);
            let zone = app.hit_test(x, y);
            if zone != HitZone::None {
                app.pressed = zone;
                SetCapture(hwnd);
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = app.lparam_to_dip(lparam);
            let zone = app.hit_test(x, y);
            let pressed = app.pressed;
            app.pressed = HitZone::None;
            let _ = ReleaseCapture();
            if pressed != HitZone::None && pressed == zone {
                app.execute(zone);
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 == windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE.0 as usize {
                let _ = PostMessageW(Some(hwnd), WM_LUMABAR_EXIT, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // 关闭窗口默认隐藏到托盘，真正退出走底部按钮或托盘菜单。
            app.hide_to_tray();
            LRESULT(0)
        }
        WM_LUMABAR_EXIT => {
            app.exit_app();
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(Some(hwnd), TIMER_ID);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

pub fn run(tap_dll: PathBuf) -> Result<(), String> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let class_name = wide("LumaBarMainWindow");
    let module =
        unsafe { GetModuleHandleW(None) }.map_err(|error| format!("获取模块句柄失败: {error}"))?;
    let hinstance = HINSTANCE(module.0);
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }
        .map_err(|error| format!("加载窗口光标失败: {error}"))?;
    // 图标资源名称与 assets/lumabar.rc 保持一致，大/小图标分别按系统尺寸加载。
    let large_icon = unsafe {
        LoadImageW(
            Some(hinstance),
            w!("LumaBar"),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXICON),
            GetSystemMetrics(SM_CYICON),
            LR_DEFAULTCOLOR,
        )
    }
    .map(|handle| HICON(handle.0))
    .unwrap_or_else(|_| unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or(HICON::default()));
    let small_icon = unsafe {
        LoadImageW(
            Some(hinstance),
            w!("LumaBar"),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_DEFAULTCOLOR,
        )
    }
    .map(|handle| HICON(handle.0))
    .unwrap_or(large_icon);
    let window_class = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(window_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: large_icon,
        hCursor: cursor,
        hbrBackground: HBRUSH(std::ptr::null_mut()),
        lpszMenuName: PCWSTR::null(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        hIconSm: small_icon,
    };
    if unsafe { RegisterClassExW(&window_class) } == 0 {
        return Err("注册窗口类失败".to_string());
    }

    let app = UiApp::new(tap_dll)?;
    let app_ptr = Box::into_raw(Box::new(app));
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
    let ex_style = WINDOW_EX_STYLE(0);
    let system_dpi = unsafe { GetDpiForSystem() } as f32;
    let scale = if system_dpi > 0.0 {
        system_dpi / 96.0
    } else {
        1.0
    };
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: (WINDOW_W * scale) as i32,
        bottom: (WINDOW_H * scale) as i32,
    };
    unsafe {
        AdjustWindowRectEx(&mut rect, style, false, ex_style)
            .map_err(|error| format!("计算窗口尺寸失败: {error}"))?;
    }
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    let screen_width = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let screen_height = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    let x = (screen_width - width) / 2;
    let y = (screen_height - height) / 2;

    let hwnd = match unsafe {
        CreateWindowExW(
            ex_style,
            PCWSTR(class_name.as_ptr()),
            w!("LumaBar"),
            style,
            x,
            y,
            width,
            height,
            None,
            None,
            Some(hinstance),
            Some(app_ptr as *const c_void),
        )
    } {
        Ok(hwnd) => hwnd,
        Err(error) => {
            unsafe {
                drop(Box::from_raw(app_ptr));
            }
            return Err(format!("创建主窗口失败: {error}"));
        }
    };

    unsafe {
        (*app_ptr).configure_window();
    }
    unsafe {
        (*app_ptr).init_tray(small_icon);
        SetTimer(Some(hwnd), TIMER_ID, 150, None);
    }

    let mut message = windows::Win32::UI::WindowsAndMessaging::MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }

    unsafe {
        drop(Box::from_raw(app_ptr));
    }
    Ok(())
}
