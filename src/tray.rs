//! 系统托盘图标与右键菜单。
//! 通过 Shell_NotifyIcon 在通知区域常驻图标，右键弹出控制菜单，
//! 菜单项直接驱动 TaskbarService，无需回到主界面也能控制透明任务栏。

use std::mem::size_of;
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, PostMessageW, SetForegroundWindow,
    TrackPopupMenu, HICON, MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, TPM_LEFTALIGN,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_NULL,
};

// 托盘回调消息：WM_APP + 1。
pub const WM_TRAY: u32 = 0x8000 + 1;
const TRAY_UID: u32 = 1;

// 右键菜单命令 ID。
pub const CMD_SHOW: usize = 1001;
pub const CMD_TOGGLE: usize = 1002;
pub const CMD_RESTORE: usize = 1003;
pub const CMD_EXIT: usize = 1004;
pub const CMD_AUTOSTART: usize = 1005;
pub const CMD_ADAPTIVE: usize = 1006;

// 托盘图标持有者：负责添加、更新提示文字以及在退出时移除图标。
pub struct TrayIcon {
    hwnd: HWND,
    icon: HICON,
    added: bool,
}

impl TrayIcon {
    pub fn new(hwnd: HWND, icon: HICON) -> Self {
        Self {
            hwnd,
            icon,
            added: false,
        }
    }

    // 组装基础 NOTIFYICONDATAW，调用方再按需设置 uFlags。
    fn base_data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_UID,
            uCallbackMessage: WM_TRAY,
            hIcon: self.icon,
            ..Default::default()
        }
    }

    pub fn add(&mut self, tooltip: &str) -> Result<(), String> {
        let mut data = self.base_data();
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        set_sz(&mut data.szTip, tooltip);
        if unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool() {
            self.added = true;
            Ok(())
        } else {
            Err("添加托盘图标失败".to_string())
        }
    }

    pub fn set_tooltip(&mut self, tooltip: &str) {
        if !self.added {
            return;
        }
        let mut data = self.base_data();
        data.uFlags = NIF_TIP;
        set_sz(&mut data.szTip, tooltip);
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    pub fn remove(&mut self) {
        if !self.added {
            return;
        }
        let data = self.base_data();
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
        self.added = false;
    }

    // 弹出右键菜单并返回被点击的命令 ID；点在菜单外返回 None。
    pub fn show_menu(
        &self,
        enabled: bool,
        adaptive_enabled: bool,
        restore_enabled: bool,
        autostart_enabled: bool,
    ) -> Option<usize> {
        let menu = unsafe { CreatePopupMenu() }.ok()?;
        let toggle_flags = if enabled {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        let adaptive_flags = if adaptive_enabled {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        let restore_flags = if restore_enabled {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        };
        let autostart_flags = if autostart_enabled {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        unsafe {
            let _ = AppendMenuW(menu, MF_STRING, CMD_SHOW, w!("显示主界面"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, w!(""));
            let _ = AppendMenuW(menu, toggle_flags, CMD_TOGGLE, w!("透明任务栏"));
            let _ = AppendMenuW(menu, adaptive_flags, CMD_ADAPTIVE, w!("自适应任务栏颜色"));
            let _ = AppendMenuW(menu, restore_flags, CMD_RESTORE, w!("恢复默认外观"));
            let _ = AppendMenuW(menu, autostart_flags, CMD_AUTOSTART, w!("开机自启动"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, w!(""));
            let _ = AppendMenuW(menu, MF_STRING, CMD_EXIT, w!("退出 LumaBar"));
        }

        let mut point = POINT::default();
        let _ = unsafe { GetCursorPos(&mut point) };
        // 弹出前把窗口置于前台，否则点击菜单外部时菜单不会自动关闭。
        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
        }
        let command = unsafe {
            TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
                point.x,
                point.y,
                None,
                self.hwnd,
                None,
            )
        };
        unsafe {
            let _ = DestroyMenu(menu);
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        }

        let command = command.0 as usize;
        if command == 0 {
            None
        } else {
            Some(command)
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.remove();
    }
}

// 把字符串写入固定长度的 UTF-16 缓冲区，保证以 0 结尾且不越界。
fn set_sz(slot: &mut [u16], text: &str) {
    let mut index = 0;
    for unit in text.encode_utf16() {
        if index + 1 >= slot.len() {
            break;
        }
        slot[index] = unit;
        index += 1;
    }
    slot[index] = 0;
}
