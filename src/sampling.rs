//! Phase 3 独立背景采样模块。
//!
//! 输入是已经捕获的 RGB 图像、目标区域和需要排除的前景矩形；
//! 模块只做采样与统计，不依赖 Windows API，也不修改任何任务栏属性。

use crate::contrast::{self, ContrastReport, Foreground};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(left: i32, top: i32, width: i32, height: i32) -> Self {
        Self {
            left,
            top,
            width,
            height,
        }
    }

    pub fn contains(self, x: i32, y: i32) -> bool {
        self.width > 0
            && self.height > 0
            && x >= self.left
            && x < self.left + self.width
            && y >= self.top
            && y < self.top + self.height
    }
}

#[derive(Clone, Debug)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pixels: Vec<[u8; 3]>,
}

impl Image {
    pub fn new(width: u32, height: u32, pixels: Vec<[u8; 3]>) -> Self {
        assert_eq!(
            pixels.len(),
            width as usize * height as usize,
            "像素数量必须与图像尺寸一致"
        );
        Self {
            width,
            height,
            pixels,
        }
    }

    pub fn solid(width: u32, height: u32, color: [u8; 3]) -> Self {
        Self::new(width, height, vec![color; width as usize * height as usize])
    }

    pub fn from_fn<F>(width: u32, height: u32, pixel: F) -> Self
    where
        F: Fn(u32, u32) -> [u8; 3],
    {
        let mut pixels = Vec::with_capacity(width as usize * height as usize);
        for y in 0..height {
            for x in 0..width {
                pixels.push(pixel(x, y));
            }
        }
        Self::new(width, height, pixels)
    }

    /// 只读访问像素，供 BMP 导出等调试用途使用。
    pub fn pixels(&self) -> &[[u8; 3]] {
        &self.pixels
    }

    fn pixel(&self, x: i32, y: i32) -> Option<[u8; 3]> {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return None;
        }
        let index = y as usize * self.width as usize + x as usize;
        Some(self.pixels[index])
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct SamplingConfig {
    pub grid_x: u32,
    pub grid_y: u32,
    pub min_samples: usize,
}

impl Default for SamplingConfig {
    fn default() -> Self {
        Self {
            grid_x: 9,
            grid_y: 5,
            min_samples: 8,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct RegionSample {
    pub region: Rect,
    pub sample_count: usize,
    pub excluded_count: usize,
    pub out_of_bounds_count: usize,
    pub valid: bool,
    pub reason: Option<String>,
    pub mean_rgb: Option<[f64; 3]>,
    pub median_rgb: Option<[u8; 3]>,
    pub relative_luminance: Option<f64>,
    pub black_contrast: Option<f64>,
    pub white_contrast: Option<f64>,
    pub foreground: Option<Foreground>,
    pub confidence: Option<f64>,
}

fn median_channel(samples: &[[u8; 3]], channel: usize) -> u8 {
    let mut values: Vec<u8> = samples.iter().map(|pixel| pixel[channel]).collect();
    values.sort_unstable();
    let middle = values.len() / 2;
    if values.len().is_multiple_of(2) {
        (u16::from(values[middle - 1]) + u16::from(values[middle])).div_ceil(2) as u8
    } else {
        values[middle]
    }
}

fn invalid_sample(
    region: Rect,
    sample_count: usize,
    excluded_count: usize,
    out_of_bounds_count: usize,
    reason: impl Into<String>,
) -> RegionSample {
    RegionSample {
        region,
        sample_count,
        excluded_count,
        out_of_bounds_count,
        valid: false,
        reason: Some(reason.into()),
        mean_rgb: None,
        median_rgb: None,
        relative_luminance: None,
        black_contrast: None,
        white_contrast: None,
        foreground: None,
        confidence: None,
    }
}

fn valid_sample(
    region: Rect,
    sample_count: usize,
    excluded_count: usize,
    out_of_bounds_count: usize,
    samples: &[[u8; 3]],
    report: ContrastReport,
) -> RegionSample {
    let median_rgb = [
        median_channel(samples, 0),
        median_channel(samples, 1),
        median_channel(samples, 2),
    ];
    RegionSample {
        region,
        sample_count,
        excluded_count,
        out_of_bounds_count,
        valid: true,
        reason: None,
        mean_rgb: Some(report.mean_rgb),
        median_rgb: Some(median_rgb),
        relative_luminance: Some(report.mean_luminance),
        black_contrast: Some(report.black_contrast),
        white_contrast: Some(report.white_contrast),
        foreground: Some(report.foreground),
        confidence: Some(report.confidence),
    }
}

/// 对单个区域执行网格采样，排除前景矩形并计算黑白对比度。
///
/// 采样点取每个网格单元中心；被排除矩形覆盖或越界的点不会进入统计。
/// 有效样本少于 `min_samples` 时返回 `valid = false`，不猜测颜色。
pub fn sample_region(
    image: &Image,
    region: Rect,
    exclusions: &[Rect],
    config: SamplingConfig,
) -> RegionSample {
    if region.width <= 0 || region.height <= 0 {
        return invalid_sample(region, 0, 0, 0, "采样区域为空");
    }
    if config.grid_x == 0 || config.grid_y == 0 {
        return invalid_sample(region, 0, 0, 0, "采样网格不能为 0");
    }

    let mut samples = Vec::with_capacity((config.grid_x * config.grid_y) as usize);
    let mut excluded_count = 0usize;
    let mut out_of_bounds_count = 0usize;

    for grid_y in 0..config.grid_y {
        for grid_x in 0..config.grid_x {
            let x = region.left
                + (((2 * i64::from(grid_x) + 1) * i64::from(region.width))
                    / (2 * i64::from(config.grid_x))) as i32;
            let y = region.top
                + (((2 * i64::from(grid_y) + 1) * i64::from(region.height))
                    / (2 * i64::from(config.grid_y))) as i32;

            if exclusions.iter().any(|exclusion| exclusion.contains(x, y)) {
                excluded_count += 1;
                continue;
            }
            match image.pixel(x, y) {
                Some(pixel) => samples.push(pixel),
                None => out_of_bounds_count += 1,
            }
        }
    }

    let Some(report) = contrast::evaluate(&samples, config.min_samples) else {
        return invalid_sample(
            region,
            samples.len(),
            excluded_count,
            out_of_bounds_count,
            format!(
                "有效样本数 {} 小于最低要求 {}",
                samples.len(),
                config.min_samples
            ),
        );
    };

    valid_sample(
        region,
        samples.len(),
        excluded_count,
        out_of_bounds_count,
        &samples,
        report,
    )
}

#[derive(Clone, Debug, Serialize)]
pub struct DemoScenario {
    pub name: &'static str,
    pub image_size: [u32; 2],
    pub region: Rect,
    pub exclusions: Vec<Rect>,
    pub result: RegionSample,
}

/// 用合成图像生成可直接输出 JSON 的 Phase 3 验证场景。
pub fn demo_scenarios() -> Vec<DemoScenario> {
    let config = SamplingConfig::default();
    let mut scenarios = Vec::new();

    let black = Image::solid(120, 40, [0, 0, 0]);
    let white = Image::solid(120, 40, [255, 255, 255]);
    let whole = Rect::new(0, 0, 120, 40);
    scenarios.push(DemoScenario {
        name: "pure_black",
        image_size: [120, 40],
        region: whole,
        exclusions: Vec::new(),
        result: sample_region(&black, whole, &[], config),
    });
    scenarios.push(DemoScenario {
        name: "pure_white",
        image_size: [120, 40],
        region: whole,
        exclusions: Vec::new(),
        result: sample_region(&white, whole, &[], config),
    });

    let split = Image::from_fn(
        200,
        40,
        |x, _| {
            if x < 100 {
                [0, 0, 0]
            } else {
                [255, 255, 255]
            }
        },
    );
    scenarios.push(DemoScenario {
        name: "split_left",
        image_size: [200, 40],
        region: Rect::new(0, 0, 100, 40),
        exclusions: Vec::new(),
        result: sample_region(&split, Rect::new(0, 0, 100, 40), &[], config),
    });
    scenarios.push(DemoScenario {
        name: "split_right",
        image_size: [200, 40],
        region: Rect::new(100, 0, 100, 40),
        exclusions: Vec::new(),
        result: sample_region(&split, Rect::new(100, 0, 100, 40), &[], config),
    });

    let text_region = Rect::new(40, 6, 40, 28);
    let mut masked = Image::solid(120, 40, [0, 0, 0]);
    for y in text_region.top..text_region.top + text_region.height {
        for x in text_region.left..text_region.left + text_region.width {
            masked.pixels[y as usize * masked.width as usize + x as usize] = [255, 255, 255];
        }
    }
    scenarios.push(DemoScenario {
        name: "excluded_foreground_text",
        image_size: [120, 40],
        region: Rect::new(0, 0, 120, 40),
        exclusions: vec![text_region],
        result: sample_region(&masked, Rect::new(0, 0, 120, 40), &[text_region], config),
    });

    let gradient = Image::from_fn(256, 40, |x, _| {
        let value = x as u8;
        [value, value, value]
    });
    scenarios.push(DemoScenario {
        name: "gradient_dark_side",
        image_size: [256, 40],
        region: Rect::new(0, 0, 64, 40),
        exclusions: Vec::new(),
        result: sample_region(&gradient, Rect::new(0, 0, 64, 40), &[], config),
    });
    scenarios.push(DemoScenario {
        name: "gradient_bright_side",
        image_size: [256, 40],
        region: Rect::new(192, 0, 64, 40),
        exclusions: Vec::new(),
        result: sample_region(&gradient, Rect::new(192, 0, 64, 40), &[], config),
    });

    scenarios
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn contrast_report(sample: &RegionSample) -> ContrastReport {
        ContrastReport {
            sample_count: sample.sample_count,
            mean_rgb: sample.mean_rgb.expect("mean_rgb"),
            mean_luminance: sample.relative_luminance.expect("luminance"),
            black_contrast: sample.black_contrast.expect("black contrast"),
            white_contrast: sample.white_contrast.expect("white contrast"),
            foreground: sample.foreground.expect("foreground"),
            confidence: sample.confidence.expect("confidence"),
        }
    }

    #[test]
    fn solid_backgrounds_select_opposite_foreground() {
        let config = SamplingConfig::default();
        let region = Rect::new(0, 0, 40, 20);
        let black = sample_region(&Image::solid(40, 20, [0, 0, 0]), region, &[], config);
        assert!(black.valid);
        assert_eq!(black.foreground, Some(Foreground::White));
        assert!(black.white_contrast.unwrap() > 20.0);

        let white = sample_region(&Image::solid(40, 20, [255, 255, 255]), region, &[], config);
        assert!(white.valid);
        assert_eq!(white.foreground, Some(Foreground::Black));
        assert!(white.black_contrast.unwrap() > 20.0);
    }

    #[test]
    fn split_background_samples_independently() {
        let image = Image::from_fn(
            100,
            30,
            |x, _| {
                if x < 50 {
                    [0, 0, 0]
                } else {
                    [255, 255, 255]
                }
            },
        );
        let config = SamplingConfig::default();
        let left = sample_region(&image, Rect::new(0, 0, 50, 30), &[], config);
        let right = sample_region(&image, Rect::new(50, 0, 50, 30), &[], config);
        assert_eq!(left.foreground, Some(Foreground::White));
        assert_eq!(right.foreground, Some(Foreground::Black));
    }

    #[test]
    fn exclusions_remove_foreground_pixels() {
        let mut image = Image::solid(120, 40, [0, 0, 0]);
        let text = Rect::new(45, 8, 30, 24);
        for y in text.top..text.top + text.height {
            for x in text.left..text.left + text.width {
                image.pixels[y as usize * image.width as usize + x as usize] = [255, 255, 255];
            }
        }
        let config = SamplingConfig::default();
        let without_mask = sample_region(&image, Rect::new(0, 0, 120, 40), &[], config);
        let with_mask = sample_region(&image, Rect::new(0, 0, 120, 40), &[text], config);
        assert!(without_mask.valid);
        assert!(with_mask.valid);
        assert!(with_mask.excluded_count > 0);
        assert!(with_mask.sample_count < without_mask.sample_count);
        assert_eq!(with_mask.foreground, Some(Foreground::White));
    }

    #[test]
    fn mid_gray_region_has_low_confidence() {
        let image = Image::solid(100, 40, [118, 118, 118]);
        let result = sample_region(
            &image,
            Rect::new(0, 0, 100, 40),
            &[],
            SamplingConfig::default(),
        );
        assert!(result.valid);
        assert!(result.confidence.unwrap() < 0.05);
    }

    #[test]
    fn invalid_regions_are_reported_without_guessing() {
        let image = Image::solid(20, 10, [0, 0, 0]);
        let outside = sample_region(
            &image,
            Rect::new(30, 30, 10, 10),
            &[],
            SamplingConfig::default(),
        );
        assert!(!outside.valid);
        assert!(outside.out_of_bounds_count > 0);
        assert!(outside.foreground.is_none());

        let covered = sample_region(
            &image,
            Rect::new(0, 0, 20, 10),
            &[Rect::new(0, 0, 20, 10)],
            SamplingConfig::default(),
        );
        assert!(!covered.valid);
        assert!(covered.excluded_count > 0);
    }

    #[test]
    fn rapid_changes_do_not_flicker() {
        let config = SamplingConfig::default();
        let region = Rect::new(0, 0, 40, 20);
        let black = Image::solid(40, 20, [0, 0, 0]);
        let white = Image::solid(40, 20, [255, 255, 255]);
        let mut debouncer = contrast::Debouncer::new(3, 0.2, Foreground::Black);
        let start = Instant::now();

        for frame in 0..3 {
            // 黑色背景选择白色前景，连续三帧后应从初始 Black 稳定到 White。
            let sample = sample_region(&black, region, &[], config);
            debouncer.observe(
                start + Duration::from_millis(80 * frame),
                contrast_report(&sample),
            );
        }
        assert_eq!(debouncer.stable(), Foreground::White);

        // 单个反向帧不能立刻把稳定态翻回去。
        let sample = sample_region(&white, region, &[], config);
        assert!(!debouncer.observe(start + Duration::from_millis(240), contrast_report(&sample),));
        assert_eq!(debouncer.stable(), Foreground::White);
    }
}
