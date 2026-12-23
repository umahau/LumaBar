//! Phase 3B：基于 DXGI Desktop Duplication 的真实屏幕捕获与任务栏采样。
//!
//! 只读取当前合成后的桌面画面，不注入 Explorer，也不修改任何任务栏属性。
//! 捕获帧已经包含任务栏上绘制的文字和图标，因此采样使用稳健中位数抵抗前景离群点；
//! 逐字符/图标的精确前景排除仍依赖 Phase 2 的元素几何信息。

use crate::contrast::{ContrastReport, Debouncer, Foreground};
use crate::sampling::{self, Image, Rect, RegionSample, SamplingConfig};
use crate::uia;
use serde::Serialize;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::core::{Interface, Result};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_BOX,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
    IDXGIResource, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTPUT_DESC,
};

#[derive(Clone, Debug)]
pub struct CapturedRegion {
    pub image: Image,
    pub output_name: String,
    pub output_rect: Rect,
}

#[derive(Clone, Debug, Serialize)]
pub struct ElementSample {
    pub control_type: String,
    pub automation_id: String,
    pub class_name: String,
    pub name: String,
    pub bounds: Rect,
    pub is_system_tray: bool,
    pub is_clock_candidate: bool,
    pub is_input_indicator: bool,
    pub is_network_like: bool,
    pub is_volume_like: bool,
    pub is_battery_like: bool,
    pub is_app_notify_icon: bool,
    pub sample: RegionSample,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaskbarCaptureReport {
    pub hwnd: String,
    pub class_name: String,
    pub bounds: Rect,
    pub output_name: String,
    pub output_rect: Rect,
    pub image_size: [u32; 2],
    pub capture_ms: f64,
    pub crop_path: Option<String>,
    pub elements: Vec<ElementSample>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CaptureSampleReport {
    pub generated_at_unix_ms: u128,
    pub source: &'static str,
    pub sampling: SamplingConfig,
    pub taskbars: Vec<TaskbarCaptureReport>,
    pub limitations: Vec<&'static str>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RegionCaptureReport {
    pub output_name: String,
    pub output_rect: Rect,
    pub region: Rect,
    pub capture_ms: f64,
    pub crop_path: Option<String>,
    pub sample: RegionSample,
}

#[derive(Clone, Debug, Serialize)]
pub struct WatchTick {
    pub elapsed_ms: u128,
    pub foreground: Option<Foreground>,
    pub stable: Option<Foreground>,
    pub confidence: Option<f64>,
    pub mean_rgb: Option<[f64; 3]>,
    pub valid: bool,
    pub changed: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct WatchReport {
    pub region: Rect,
    pub duration_ms: u64,
    pub interval_ms: u64,
    pub debounce_window: usize,
    pub hysteresis: f64,
    pub ticks: Vec<WatchTick>,
    pub switches: usize,
}

fn output_name(desc: &DXGI_OUTPUT_DESC) -> String {
    let len = desc
        .DeviceName
        .iter()
        .position(|&value| value == 0)
        .unwrap_or(desc.DeviceName.len());
    String::from_utf16_lossy(&desc.DeviceName[..len])
}

fn rect_from_output(desc: &DXGI_OUTPUT_DESC) -> Rect {
    let r = desc.DesktopCoordinates;
    Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
}

fn rect_contains(outer: Rect, inner: Rect) -> bool {
    inner.left >= outer.left
        && inner.top >= outer.top
        && inner.left + inner.width <= outer.left + outer.width
        && inner.top + inner.height <= outer.top + outer.height
}

/// 判断某个屏幕坐标是否落在已连接的显示器范围内。
///
/// 自动隐藏的任务栏窗口会整体滑出屏幕，这里用它区分"任务栏隐藏"和"任务栏可见"。
pub fn output_contains(left: i32, top: i32) -> bool {
    let factory: IDXGIFactory1 = match unsafe { CreateDXGIFactory1() } {
        Ok(factory) => factory,
        Err(_) => return false,
    };
    let mut adapter_index = 0u32;
    while let Ok(adapter1) = unsafe { factory.EnumAdapters1(adapter_index) } {
        let Ok(adapter) = adapter1.cast::<IDXGIAdapter>() else {
            adapter_index += 1;
            continue;
        };
        let mut output_index = 0u32;
        while let Ok(output) = unsafe { adapter.EnumOutputs(output_index) } {
            if let Ok(desc) = unsafe { output.GetDesc() } {
                let rect = rect_from_output(&desc);
                if desc.AttachedToDesktop.as_bool()
                    && left >= rect.left
                    && left < rect.left + rect.width
                    && top >= rect.top
                    && top < rect.top + rect.height
                {
                    return true;
                }
            }
            output_index += 1;
        }
        adapter_index += 1;
    }
    false
}

fn read_region_from_resource(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    resource: &IDXGIResource,
    output_rect: Rect,
    region: Rect,
) -> Result<Image> {
    let texture: ID3D11Texture2D = resource.cast()?;
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { texture.GetDesc(&mut desc) };

    let local_left = region.left - output_rect.left;
    let local_top = region.top - output_rect.top;
    if local_left < 0
        || local_top < 0
        || local_left + region.width > desc.Width as i32
        || local_top + region.height > desc.Height as i32
    {
        return Err(windows::core::Error::new(
            windows::Win32::Foundation::E_FAIL,
            "捕获区域超出桌面帧范围",
        ));
    }
    let bgra = match desc.Format {
        DXGI_FORMAT_B8G8R8A8_UNORM => true,
        DXGI_FORMAT_R8G8B8A8_UNORM => false,
        other => {
            return Err(windows::core::Error::new(
                windows::Win32::Foundation::E_FAIL,
                format!("不支持的桌面帧格式: {other:?}"),
            ));
        }
    };

    let staging_desc = D3D11_TEXTURE2D_DESC {
        Width: region.width as u32,
        Height: region.height as u32,
        MipLevels: 1,
        ArraySize: 1,
        Format: desc.Format,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut staging: Option<ID3D11Texture2D> = None;
    unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }?;
    let staging = staging.expect("暂存纹理未创建");
    let source_box = D3D11_BOX {
        left: local_left as u32,
        top: local_top as u32,
        front: 0,
        right: (local_left + region.width) as u32,
        bottom: (local_top + region.height) as u32,
        back: 1,
    };
    unsafe {
        context.CopySubresourceRegion(&staging, 0, 0, 0, 0, &texture, 0, Some(&source_box));
    }

    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe { context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }?;
    let width = region.width as usize;
    let height = region.height as usize;
    let row_pitch = mapped.RowPitch as usize;
    let mut pixels = Vec::with_capacity(width * height);
    unsafe {
        let data = std::slice::from_raw_parts(mapped.pData as *const u8, row_pitch * height);
        for y in 0..height {
            let row = &data[y * row_pitch..(y + 1) * row_pitch];
            for x in 0..width {
                let px = &row[x * 4..x * 4 + 4];
                pixels.push(if bgra {
                    [px[2], px[1], px[0]]
                } else {
                    [px[0], px[1], px[2]]
                });
            }
        }
        context.Unmap(&staging, 0);
    }
    Ok(Image::new(
        region.width as u32,
        region.height as u32,
        pixels,
    ))
}

/// 捕获虚拟桌面坐标 `region` 对应的当前屏幕帧。
///
/// 只支持未旋转的显示器；区域必须完整落在同一个输出内。
///
/// 每次调用都会新建 D3D 设备和 Desktop Duplication，固定开销约 100ms；
/// 周期采样请使用 [`ScreenCapturer`] 复用已建立的捕获会话。
pub fn capture_region(
    region: Rect,
    timeout_ms: u32,
) -> std::result::Result<CapturedRegion, String> {
    let mut capturer = ScreenCapturer::new(region)?;
    capturer
        .capture(region, timeout_ms)
        .map_err(|error| format!("{error}"))
}

/// 可复用的 Desktop Duplication 捕获器。
///
/// 设备、输出和 duplication 只建立一次；自适应采样每秒只需 [`capture`]，
/// 不再反复承担 D3D11CreateDevice 和 DuplicateOutput 的开销。
pub struct ScreenCapturer {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    output_desc: DXGI_OUTPUT_DESC,
    output_rect: Rect,
}

impl ScreenCapturer {
    /// 为包含 `region` 的显示器建立捕获会话。
    pub fn new(region: Rect) -> std::result::Result<Self, String> {
        if region.width <= 0 || region.height <= 0 {
            return Err("捕获区域为空".to_string());
        }
        build_capturer(region).map_err(|error| format!("{error}"))
    }

    /// 捕获 `region`，该区域必须与建立会话时位于同一显示器。
    pub fn capture(&mut self, region: Rect, timeout_ms: u32) -> Result<CapturedRegion> {
        if region.width <= 0 || region.height <= 0 {
            return Err(windows::core::Error::new(
                windows::Win32::Foundation::E_FAIL,
                "捕获区域为空",
            ));
        }
        if !rect_contains(self.output_rect, region) {
            return Err(windows::core::Error::new(
                windows::Win32::Foundation::E_FAIL,
                "捕获区域超出建立会话时的显示器",
            ));
        }
        let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
        let mut last_image: Option<Image> = None;
        loop {
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource: Option<IDXGIResource> = None;
            let mut acquired = false;
            while !acquired {
                match unsafe {
                    self.duplication
                        .AcquireNextFrame(100, &mut frame_info, &mut resource)
                } {
                    Ok(()) => acquired = true,
                    Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                        if Instant::now() >= deadline {
                            break;
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
            if !acquired {
                break;
            }
            let frame_result = match resource.as_ref() {
                Some(resource) => read_region_from_resource(
                    &self.device,
                    &self.context,
                    resource,
                    self.output_rect,
                    region,
                ),
                None => Err(windows::core::Error::new(
                    windows::Win32::Foundation::E_FAIL,
                    "AcquireNextFrame 未返回桌面资源",
                )),
            };
            let _ = unsafe { self.duplication.ReleaseFrame() };
            let image = frame_result?;
            // 首次 AcquireNextFrame 可能返回 LastPresentTime 为 0 的空帧；
            // 丢弃它并等待下一次真正呈现的桌面帧，避免把未合成画面当成背景。
            let placeholder = frame_info.LastPresentTime == 0;
            last_image = Some(image);
            if !placeholder || Instant::now() >= deadline {
                break;
            }
        }
        let image = last_image.ok_or_else(|| {
            windows::core::Error::new(
                windows::Win32::Foundation::E_FAIL,
                format!("等待桌面帧超时（{timeout_ms} ms）"),
            )
        })?;
        Ok(CapturedRegion {
            image,
            output_name: output_name(&self.output_desc),
            output_rect: self.output_rect,
        })
    }
}

fn build_capturer(region: Rect) -> Result<ScreenCapturer> {
    if region.width <= 0 || region.height <= 0 {
        return Err(windows::core::Error::new(
            windows::Win32::Foundation::E_FAIL,
            "捕获区域为空",
        ));
    }
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }?;
    let mut found: Option<(u32, u32)> = None;
    let mut available = Vec::new();
    let mut adapter_index = 0u32;
    'adapters: while let Ok(adapter1) = unsafe { factory.EnumAdapters1(adapter_index) } {
        let adapter: IDXGIAdapter = adapter1.cast()?;
        let mut output_index = 0u32;
        while let Ok(output) = unsafe { adapter.EnumOutputs(output_index) } {
            let desc = unsafe { output.GetDesc() }?;
            if desc.AttachedToDesktop.as_bool() {
                let rect = rect_from_output(&desc);
                available.push(format!(
                    "{}@{}x{}+{},{}",
                    output_name(&desc),
                    rect.width,
                    rect.height,
                    rect.left,
                    rect.top
                ));
                if rect_contains(rect, region) && desc.Rotation == DXGI_MODE_ROTATION_IDENTITY {
                    found = Some((adapter_index, output_index));
                    break 'adapters;
                }
            }
            output_index += 1;
        }
        adapter_index += 1;
    }
    let Some((adapter_index, output_index)) = found else {
        return Err(windows::core::Error::new(
            windows::Win32::Foundation::E_FAIL,
            format!(
                "没有未旋转的显示器完整包含区域 {},{} {}x{}；可用输出: {}",
                region.left,
                region.top,
                region.width,
                region.height,
                available.join(", ")
            ),
        ));
    };

    let adapter1 = unsafe { factory.EnumAdapters1(adapter_index) }?;
    let adapter: IDXGIAdapter = adapter1.cast()?;
    let output = unsafe { adapter.EnumOutputs(output_index) }?;
    let desc = unsafe { output.GetDesc() }?;
    let output_rect = rect_from_output(&desc);

    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;
    unsafe {
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE(std::ptr::null_mut()),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    let device = device.expect("D3D11 设备未创建");
    let context = context.expect("D3D11 上下文未创建");

    let output1: IDXGIOutput1 = output.cast()?;
    let duplication = unsafe { output1.DuplicateOutput(&device) }?;
    Ok(ScreenCapturer {
        device,
        context,
        duplication,
        output_desc: desc,
        output_rect,
    })
}

/// 把采样图像写成 24 位 BMP，便于人工核对捕获内容。
pub fn save_bmp(path: &Path, image: &Image) -> std::result::Result<(), String> {
    let width = image.width as usize;
    let height = image.height as usize;
    let row_bytes = width * 3;
    let row_stride = (row_bytes + 3) & !3;
    let pixel_bytes = row_stride * height;
    let mut out = Vec::with_capacity(54 + pixel_bytes);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&((54 + pixel_bytes) as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());

    let pixels = image.pixels();
    for y in (0..height).rev() {
        for x in 0..width {
            let [r, g, b] = pixels[y * width + x];
            out.push(b);
            out.push(g);
            out.push(r);
        }
        out.resize(out.len() + row_stride - row_bytes, 0);
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("创建目录 {} 失败: {error}", parent.display()))?;
        }
    }
    std::fs::write(path, out).map_err(|error| format!("写入 {} 失败: {error}", path.display()))
}

fn to_rect(rect: &uia::Rect) -> Rect {
    Rect::new(rect.left, rect.top, rect.width, rect.height)
}

/// 捕获任意屏幕区域并直接采样，用于调试和亮/暗背景验证。
pub fn capture_and_sample(
    region: Rect,
    config: SamplingConfig,
    bmp_path: Option<&Path>,
) -> std::result::Result<RegionCaptureReport, String> {
    let started = Instant::now();
    let captured = capture_region(region, 1500)?;
    let capture_ms = started.elapsed().as_secs_f64() * 1000.0;
    let mut crop_path = None;
    if let Some(path) = bmp_path {
        save_bmp(path, &captured.image)?;
        crop_path = Some(path.to_string_lossy().into_owned());
    }
    let local = Rect::new(0, 0, region.width, region.height);
    let sample = sampling::sample_region(&captured.image, local, &[], config);
    Ok(RegionCaptureReport {
        output_name: captured.output_name,
        output_rect: captured.output_rect,
        region,
        capture_ms,
        crop_path,
        sample,
    })
}

/// 按固定间隔捕获同一区域并经过时间窗口平滑，记录颜色切换过程。
pub fn watch_region(
    region: Rect,
    duration_ms: u64,
    interval_ms: u64,
    config: SamplingConfig,
) -> std::result::Result<WatchReport, String> {
    const WINDOW: usize = 3;
    const HYSTERESIS: f64 = 0.2;
    let interval = interval_ms.max(1);
    let start = Instant::now();
    let deadline = start + Duration::from_millis(duration_ms);
    let mut debouncer: Option<Debouncer> = None;
    let mut ticks = Vec::new();
    let mut switches = 0usize;
    while Instant::now() < deadline {
        let tick_start = Instant::now();
        let captured = capture_region(region, 1500)?;
        let sample = sampling::sample_region(
            &captured.image,
            Rect::new(0, 0, region.width, region.height),
            &[],
            config,
        );
        let contrast_report = match (
            sample.valid,
            sample.mean_rgb,
            sample.relative_luminance,
            sample.black_contrast,
            sample.white_contrast,
            sample.foreground,
            sample.confidence,
        ) {
            (true, Some(mean_rgb), Some(lum), Some(black), Some(white), Some(fg), Some(conf)) => {
                Some(ContrastReport {
                    sample_count: sample.sample_count,
                    mean_rgb,
                    mean_luminance: lum,
                    black_contrast: black,
                    white_contrast: white,
                    foreground: fg,
                    confidence: conf,
                })
            }
            _ => None,
        };
        let now = Instant::now();
        let mut stable = None;
        let mut changed = false;
        if let Some(report) = contrast_report {
            match debouncer.as_mut() {
                Some(active) => {
                    changed = active.observe(now, report);
                    stable = Some(active.stable());
                }
                None => {
                    let mut active = Debouncer::new(WINDOW, HYSTERESIS, report.foreground);
                    active.observe(now, report);
                    stable = Some(active.stable());
                    debouncer = Some(active);
                }
            }
        } else if let Some(active) = debouncer.as_ref() {
            stable = Some(active.stable());
        }
        if changed {
            switches += 1;
        }
        ticks.push(WatchTick {
            elapsed_ms: tick_start.duration_since(start).as_millis(),
            foreground: sample.foreground,
            stable,
            confidence: sample.confidence,
            mean_rgb: sample.mean_rgb,
            valid: sample.valid,
            changed,
        });
        let spent = tick_start.elapsed();
        if spent < Duration::from_millis(interval) {
            std::thread::sleep(Duration::from_millis(interval) - spent);
        }
    }
    Ok(WatchReport {
        region,
        duration_ms,
        interval_ms: interval,
        debounce_window: WINDOW,
        hysteresis: HYSTERESIS,
        ticks,
        switches,
    })
}

/// 读取 UIA 任务栏元素，捕获每个任务栏的屏幕帧并逐元素采样。
///
/// `sample.region` 使用捕获图内的局部坐标，原点为对应任务栏左上角；
/// `bounds` 保持屏幕坐标，便于和 UIA 报告对照。
pub fn sample_taskbars(
    config: SamplingConfig,
    crop_dir: Option<&Path>,
) -> std::result::Result<CaptureSampleReport, String> {
    let probe = uia::probe().map_err(|error| format!("UIA 探针失败: {error}"))?;
    let mut taskbars = Vec::new();
    for (index, taskbar) in probe.taskbars.iter().enumerate() {
        if !taskbar.visible || taskbar.bounds.width <= 0 || taskbar.bounds.height <= 0 {
            continue;
        }
        let region = to_rect(&taskbar.bounds);
        let started = Instant::now();
        let captured = capture_region(region, 1500)?;
        let capture_ms = started.elapsed().as_secs_f64() * 1000.0;

        let mut crop_path = None;
        if let Some(dir) = crop_dir {
            let path = dir.join(format!("taskbar-{index}.bmp"));
            save_bmp(&path, &captured.image)?;
            crop_path = Some(path.to_string_lossy().into_owned());
        }

        let mut elements = Vec::new();
        for element in &taskbar.elements {
            let bounds = to_rect(&element.bounds);
            let local = Rect::new(
                bounds.left - region.left,
                bounds.top - region.top,
                bounds.width,
                bounds.height,
            );
            let sample = sampling::sample_region(&captured.image, local, &[], config);
            elements.push(ElementSample {
                control_type: element.control_type.clone(),
                automation_id: element.automation_id.clone(),
                class_name: element.class_name.clone(),
                name: element.name.clone(),
                bounds,
                is_system_tray: element.is_system_tray,
                is_clock_candidate: element.is_clock_candidate,
                is_input_indicator: element.is_input_indicator,
                is_network_like: element.is_network_like,
                is_volume_like: element.is_volume_like,
                is_battery_like: element.is_battery_like,
                is_app_notify_icon: element.is_app_notify_icon,
                sample,
            });
        }
        taskbars.push(TaskbarCaptureReport {
            hwnd: taskbar.hwnd.clone(),
            class_name: taskbar.class_name.clone(),
            bounds: region,
            output_name: captured.output_name,
            output_rect: captured.output_rect,
            image_size: [captured.image.width, captured.image.height],
            capture_ms,
            crop_path,
            elements,
        });
    }
    Ok(CaptureSampleReport {
        generated_at_unix_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
        source: "DXGI Desktop Duplication + UI Automation",
        sampling: config,
        taskbars,
        limitations: vec![
            "捕获帧包含任务栏已绘制的文字和图标；当前依赖稳健中位数抵抗前景离群点，尚无逐字符/图标排除矩形",
            "仅支持未旋转的显示器，区域必须完整落在同一输出内",
            "尚未验证 TranslucentTB、Acrylic、Blur 和窗口遮挡下的采样效果",
        ],
    })
}
