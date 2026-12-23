//! 用户界面开关状态持久化。
//! 使用 HKCU\Software\LumaBar 保存透明任务栏和自适应颜色的开关状态，
//! 下次启动时按上次保存的状态恢复。

use std::mem::size_of;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegGetValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, RRF_RT_REG_DWORD,
};

const SETTINGS_KEY: PCWSTR = w!(r"Software\LumaBar");
const VALUE_TRANSPARENT: PCWSTR = w!("TransparentTaskbar");
const VALUE_ADAPTIVE: PCWSTR = w!("AdaptiveTaskbarColor");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub transparent: bool,
    pub adaptive: bool,
}

impl Default for Settings {
    fn default() -> Self {
        // 首次运行保持原有默认：透明任务栏开启，自适应颜色关闭。
        Self {
            transparent: true,
            adaptive: false,
        }
    }
}

fn read_bool(name: PCWSTR, default: bool) -> bool {
    let mut value: u32 = 0;
    let mut size = size_of::<u32>() as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            SETTINGS_KEY,
            name,
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
    };
    if result == ERROR_SUCCESS {
        value != 0
    } else {
        default
    }
}

fn write_bool(key: HKEY, name: PCWSTR, value: bool) -> WIN32_ERROR {
    let data = u32::from(value).to_le_bytes();
    unsafe { RegSetValueExW(key, name, None, REG_DWORD, Some(&data)) }
}

pub fn load() -> Settings {
    let defaults = Settings::default();
    Settings {
        transparent: read_bool(VALUE_TRANSPARENT, defaults.transparent),
        adaptive: read_bool(VALUE_ADAPTIVE, defaults.adaptive),
    }
}

pub fn save(settings: Settings) -> Result<(), String> {
    let mut key = HKEY::default();
    let result = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            SETTINGS_KEY,
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
    };
    if result != ERROR_SUCCESS {
        return Err(format!("打开设置注册表项失败: Windows 错误 {}", result.0));
    }

    let transparent = write_bool(key, VALUE_TRANSPARENT, settings.transparent);
    let adaptive = write_bool(key, VALUE_ADAPTIVE, settings.adaptive);
    unsafe {
        let _ = RegCloseKey(key);
    }
    if transparent != ERROR_SUCCESS {
        return Err(format!(
            "写入透明任务栏设置失败: Windows 错误 {}",
            transparent.0
        ));
    }
    if adaptive != ERROR_SUCCESS {
        return Err(format!(
            "写入自适应颜色设置失败: Windows 错误 {}",
            adaptive.0
        ));
    }
    Ok(())
}
