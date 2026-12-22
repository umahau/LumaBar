//! 独立的 sRGB 相对亮度、对比度与防抖算法。
//! 不依赖 Windows API，可直接用构造的颜色序列测试。

use serde::Serialize;

/// sRGB 分量线性化（IEC 61966-2-1）。
pub fn linearize(channel: u8) -> f64 {
    let c = f64::from(channel) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG 2.x 相对亮度，输入为线性化后的 R/G/B。
pub fn relative_luminance(r: u8, g: u8, b: u8) -> f64 {
    0.2126 * linearize(r) + 0.7152 * linearize(g) + 0.0722 * linearize(b)
}

/// 对给定亮度分别计算与黑、白前景的对比度，返回对比度更高的一项。
pub fn contrast_with(luminance: f64, channel: u8) -> f64 {
    let other = if channel == 0 {
        0.0
    } else {
        relative_luminance(channel, channel, channel)
    };
    let (hi, lo) = if luminance >= other {
        (luminance, other)
    } else {
        (other, luminance)
    };
    (hi + 0.05) / (lo + 0.05)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Foreground {
    Black,
    White,
}

impl Foreground {
    pub fn rgb(self) -> [u8; 3] {
        match self {
            Self::Black => [0, 0, 0],
            Self::White => [255, 255, 255],
        }
    }
}

/// 单个区域的背景统计与最终选择。
#[derive(Clone, Debug, Serialize)]
pub struct ContrastReport {
    pub sample_count: usize,
    pub mean_rgb: [f64; 3],
    pub mean_luminance: f64,
    pub black_contrast: f64,
    pub white_contrast: f64,
    pub foreground: Foreground,
    pub confidence: f64,
}

/// 对一批背景样本做稳健的亮度统计并给出黑白选择。
///
/// - 样本为空或有效样本少于 `min_samples` 时返回 `None`（无效采样）。
/// - `confidence` 为所选前景与较优一方的对比度裕量归一化值，0..=1。
pub fn evaluate(samples: &[[u8; 3]], min_samples: usize) -> Option<ContrastReport> {
    if samples.len() < min_samples || samples.is_empty() {
        return None;
    }
    let n = samples.len() as f64;
    let mean_rgb = [
        samples.iter().map(|p| f64::from(p[0])).sum::<f64>() / n,
        samples.iter().map(|p| f64::from(p[1])).sum::<f64>() / n,
        samples.iter().map(|p| f64::from(p[2])).sum::<f64>() / n,
    ];
    // 用各样本自身相对亮度的中位数抵抗离群像素。
    let mut lums: Vec<f64> = samples
        .iter()
        .map(|p| relative_luminance(p[0], p[1], p[2]))
        .collect();
    lums.sort_by(|a, b| a.total_cmp(b));
    let mean_luminance = if lums.len().is_multiple_of(2) {
        (lums[lums.len() / 2 - 1] + lums[lums.len() / 2]) / 2.0
    } else {
        lums[lums.len() / 2]
    };
    let black = contrast_with(mean_luminance, 0);
    let white = contrast_with(mean_luminance, 255);
    let foreground = if black >= white {
        Foreground::Black
    } else {
        Foreground::White
    };
    let best = black.max(white);
    let worst = black.min(white);
    // 两者相等时无裕量（confidence=0），差距越大越自信。
    let confidence = ((best - worst) / (best + worst)).clamp(0.0, 1.0);
    Some(ContrastReport {
        sample_count: samples.len(),
        mean_rgb,
        mean_luminance,
        black_contrast: black,
        white_contrast: white,
        foreground,
        confidence,
    })
}

/// 带时间窗口平滑与滞回的决策器。
///
/// 连续提交带有时间戳的观测，只有新颜色在窗口内稳定占优且越过滞回阈值时才切换，
/// 快速变化时立即接受高置信度的大幅翻转，避免明显闪烁。
#[derive(Debug)]
pub struct Debouncer {
    window: usize,
    hysteresis: f64,
    history: Vec<(std::time::Instant, ContrastReport)>,
    stable: Foreground,
}

impl Debouncer {
    pub fn new(window: usize, hysteresis: f64, initial: Foreground) -> Self {
        Self {
            window: window.max(1),
            hysteresis: hysteresis.clamp(0.0, 1.0),
            history: Vec::with_capacity(window.max(1)),
            stable: initial,
        }
    }

    pub fn stable(&self) -> Foreground {
        self.stable
    }

    /// 提交一次观测；返回是否发生了稳定态切换。
    pub fn observe(&mut self, now: std::time::Instant, report: ContrastReport) -> bool {
        self.history.push((now, report));
        if self.history.len() > self.window {
            self.history.remove(0);
        }
        if self.history.len() < self.window {
            return false;
        }
        let mut black = 0usize;
        let mut white = 0usize;
        for (_, r) in &self.history {
            match r.foreground {
                Foreground::Black => black += 1,
                Foreground::White => white += 1,
            }
        }
        let majority = if black >= white {
            Foreground::Black
        } else {
            Foreground::White
        };
        if majority == self.stable {
            return false;
        }
        // 滞回：要求窗口内多数票至少领先一票，且最新观测的置信度足够。
        let lead = black.abs_diff(white);
        if lead >= 1
            && self
                .history
                .last()
                .map(|(_, r)| r.confidence)
                .unwrap_or(0.0)
                >= self.hysteresis
        {
            self.stable = majority;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn report(foreground: Foreground, confidence: f64) -> ContrastReport {
        ContrastReport {
            sample_count: 4,
            mean_rgb: [0.0; 3],
            mean_luminance: 0.5,
            black_contrast: 1.0,
            white_contrast: 1.0,
            foreground,
            confidence,
        }
    }

    #[test]
    fn black_and_white_endpoints() {
        let black = evaluate(&[[0, 0, 0]; 4], 1).unwrap();
        assert_eq!(black.foreground, Foreground::White);
        assert!((black.white_contrast - 21.0).abs() < 1e-9);
        let white = evaluate(&[[255, 255, 255]; 4], 1).unwrap();
        assert_eq!(white.foreground, Foreground::Black);
        assert!((white.black_contrast - 21.0).abs() < 1e-9);
    }

    #[test]
    fn invalid_samples_are_rejected() {
        assert!(evaluate(&[], 1).is_none());
        assert!(evaluate(&[[0, 0, 0]; 2], 3).is_none());
    }

    #[test]
    fn mixed_samples_use_robust_luminance() {
        // 20 个白点 + 4 个黑点：中位亮度为白，选黑色前景。
        let mut samples = vec![[255, 255, 255]; 20];
        samples.extend(vec![[0, 0, 0]; 4]);
        let r = evaluate(&samples, 4).unwrap();
        assert_eq!(r.foreground, Foreground::Black);
        assert!(r.confidence > 0.5);
    }

    #[test]
    fn debounce_waits_for_window_and_hysteresis() {
        let t0 = Instant::now();
        let mut d = Debouncer::new(3, 0.2, Foreground::Black);
        assert!(!d.observe(t0, report(Foreground::White, 0.9)));
        assert!(!d.observe(
            t0 + Duration::from_millis(80),
            report(Foreground::White, 0.9)
        ));
        assert!(d.observe(
            t0 + Duration::from_millis(160),
            report(Foreground::White, 0.9)
        ));
        assert_eq!(d.stable(), Foreground::White);
        // 低置信度不切换。
        assert!(!d.observe(
            t0 + Duration::from_millis(240),
            report(Foreground::Black, 0.0)
        ));
    }
}
