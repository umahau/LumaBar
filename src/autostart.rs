//! 当前用户开机自启动设置。
//! 使用 HKCU 的 Run 项保存 LumaBar 可执行文件路径，不需要管理员权限。

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
};

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const VALUE_NAME: PCWSTR = w!("LumaBar");

fn expected_command() -> Result<String, String> {
    let executable =
        std::env::current_exe().map_err(|error| format!("读取当前程序路径失败: {error}"))?;
    Ok(format!("\"{}\"", executable.to_string_lossy()))
}

fn read_command() -> Result<Option<String>, String> {
    let mut buffer = vec![0u8; 4096];
    let mut size = buffer.len() as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            VALUE_NAME,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if result != ERROR_SUCCESS {
        return Err(format!("读取开机自启动设置失败: Windows 错误 {}", result.0));
    }

    let byte_len = (size as usize).min(buffer.len());
    let units: Vec<u16> = buffer[..byte_len & !1]
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let end = units
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(units.len());
    String::from_utf16(&units[..end])
        .map(Some)
        .map_err(|error| format!("解析开机自启动路径失败: {error}"))
}

pub fn is_enabled() -> Result<bool, String> {
    let expected = expected_command()?;
    Ok(read_command()?.is_some_and(|command| command.eq_ignore_ascii_case(&expected)))
}

pub fn set_enabled(enabled: bool) -> Result<(), String> {
    if enabled {
        write_enabled()
    } else {
        remove_enabled()
    }
}

fn write_enabled() -> Result<(), String> {
    let command = expected_command()?;
    let mut key = HKEY::default();
    let result = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            RUN_KEY,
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
        return Err(format!("打开自启动注册表项失败: Windows 错误 {}", result.0));
    }

    let mut data = Vec::with_capacity((command.len() + 1) * 2);
    for unit in command.encode_utf16().chain(std::iter::once(0)) {
        data.extend_from_slice(&unit.to_le_bytes());
    }
    let result = unsafe { RegSetValueExW(key, VALUE_NAME, None, REG_SZ, Some(data.as_slice())) };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if result != ERROR_SUCCESS {
        return Err(format!("写入开机自启动设置失败: Windows 错误 {}", result.0));
    }
    Ok(())
}

fn remove_enabled() -> Result<(), String> {
    let mut key = HKEY::default();
    let result =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, KEY_SET_VALUE, &mut key) };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if result != ERROR_SUCCESS {
        return Err(format!("打开自启动注册表项失败: Windows 错误 {}", result.0));
    }

    let result = unsafe { RegDeleteValueW(key, VALUE_NAME) };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if result != ERROR_SUCCESS && result != ERROR_FILE_NOT_FOUND {
        return Err(format!("删除开机自启动设置失败: Windows 错误 {}", result.0));
    }
    Ok(())
}
