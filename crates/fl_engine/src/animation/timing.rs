//! Web Animations 1 §4 的时间模型：阶段、活动时间、迭代进度、方向与缓动后的进度。
//!
//! CSS 动画（`animation-*`）、CSS 过渡与 `element.animate()` 共用这一套计算（Chromium `Timing::CalculateTimings`）。

use super::easing::Easing;

/// `fill-mode`（Web Animations 1 §4.5.4）。`auto` 对关键帧效果等同 `none`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FillMode {
    #[default]
    None,
    Forwards,
    Backwards,
    Both,
}

impl FillMode {
    pub fn parse(raw: &str) -> Option<Self> {
        Some(match raw.trim().to_ascii_lowercase().as_str() {
            "none" | "auto" => Self::None,
            "forwards" => Self::Forwards,
            "backwards" => Self::Backwards,
            "both" => Self::Both,
            _ => return None,
        })
    }

    fn backwards(self) -> bool {
        matches!(self, Self::Backwards | Self::Both)
    }

    fn forwards(self) -> bool {
        matches!(self, Self::Forwards | Self::Both)
    }
}

/// 播放方向（Web Animations 1 §4.9.1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Direction {
    #[default]
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

impl Direction {
    pub fn parse(raw: &str) -> Option<Self> {
        Some(match raw.trim().to_ascii_lowercase().as_str() {
            "normal" => Self::Normal,
            "reverse" => Self::Reverse,
            "alternate" => Self::Alternate,
            "alternate-reverse" => Self::AlternateReverse,
            _ => return None,
        })
    }
}

/// 动画效果的时间参数（毫秒）。
#[derive(Debug, Clone, PartialEq)]
pub struct Timing {
    pub delay: f64,
    pub end_delay: f64,
    pub fill: FillMode,
    pub iteration_start: f64,
    /// 迭代次数，可为 `f64::INFINITY`。
    pub iterations: f64,
    pub duration: f64,
    pub direction: Direction,
    /// 效果级缓动。CSS 动画恒为 `linear`（`animation-timing-function` 落在各关键帧上）。
    pub easing: Easing,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            delay: 0.0,
            end_delay: 0.0,
            fill: FillMode::None,
            iteration_start: 0.0,
            iterations: 1.0,
            duration: 0.0,
            direction: Direction::Normal,
            easing: Easing::Linear,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Before,
    Active,
    After,
}

/// 某一时刻的取样结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    /// 缓动后的迭代进度（可超出 [0, 1]）。
    pub progress: f64,
    /// 关键帧区间缓动用的 before flag（阶跃函数边界取值）。
    pub before_flag: bool,
}

impl Timing {
    /// 活动时长（§4.8.2）：时长或迭代次数为 0 时为 0。
    pub fn active_duration(&self) -> f64 {
        if self.duration == 0.0 || self.iterations == 0.0 {
            0.0
        } else {
            self.duration * self.iterations
        }
    }

    /// 结束时刻（§4.5.3）。
    pub fn end_time(&self) -> f64 {
        (self.delay + self.active_duration() + self.end_delay).max(0.0)
    }

    /// 本地时间 `local`、播放速率 `rate` 下的取样；不产生效果（无 fill 的前后阶段）时返回 `None`。
    pub fn sample(&self, local: f64, rate: f64) -> Option<Sample> {
        let active = self.active_duration();
        let end = self.end_time();
        let backwards_dir = rate < 0.0;
        let before_active = self.delay.min(end).max(0.0);
        let active_after = (self.delay + active).min(end).max(0.0);
        let phase = if local < before_active || (backwards_dir && local == before_active) {
            Phase::Before
        } else if local > active_after || (!backwards_dir && local == active_after) {
            Phase::After
        } else {
            Phase::Active
        };
        let active_time = match phase {
            Phase::Before => self
                .fill
                .backwards()
                .then(|| (local - self.delay).max(0.0))?,
            Phase::Active => local - self.delay,
            Phase::After => self
                .fill
                .forwards()
                .then(|| (local - self.delay).min(active).max(0.0))?,
        };
        // §4.8.3 整体进度。
        let overall = if self.duration == 0.0 {
            if phase == Phase::Before {
                0.0
            } else {
                self.iterations
            }
        } else {
            active_time / self.duration
        } + self.iteration_start;
        // §4.8.4 单次迭代进度。
        let mut simple = if overall.is_infinite() {
            self.iteration_start % 1.0
        } else {
            overall % 1.0
        };
        if simple == 0.0
            && matches!(phase, Phase::Active | Phase::After)
            && active_time == active
            && self.iterations != 0.0
        {
            simple = 1.0;
        }
        // §4.8.5 当前迭代。
        let current_iteration = if phase == Phase::After && self.iterations.is_infinite() {
            f64::INFINITY
        } else if simple == 1.0 {
            overall.floor() - 1.0
        } else {
            overall.floor()
        };
        // §4.9.1 方向。
        let forwards = match self.direction {
            Direction::Normal => true,
            Direction::Reverse => false,
            Direction::Alternate | Direction::AlternateReverse => {
                let mut d = current_iteration;
                if self.direction == Direction::AlternateReverse {
                    d += 1.0;
                }
                d % 2.0 == 0.0
            }
        };
        let directed = if forwards { simple } else { 1.0 - simple };
        // §4.10.1：before flag 用于阶跃函数在跳变点的取值。
        let before_flag =
            (phase == Phase::Before && forwards) || (phase == Phase::After && !forwards);
        let progress = self.easing.apply(directed, before_flag);
        Some(Sample {
            progress,
            before_flag,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(duration: f64, iterations: f64, fill: FillMode, direction: Direction) -> Timing {
        Timing {
            duration,
            iterations,
            fill,
            direction,
            ..Timing::default()
        }
    }

    #[test]
    fn finished_state_respects_fill() {
        let a = t(1000.0, 1.0, FillMode::Forwards, Direction::Normal);
        assert_eq!(a.sample(a.end_time(), 1.0).unwrap().progress, 1.0);
        let b = t(1000.0, 1.0, FillMode::None, Direction::Normal);
        assert!(b.sample(b.end_time(), 1.0).is_none());
        let c = t(1000.0, 2.0, FillMode::Forwards, Direction::Alternate);
        assert_eq!(c.sample(c.end_time(), 1.0).unwrap().progress, 0.0);
        let d = t(1000.0, 1.5, FillMode::Both, Direction::Normal);
        assert_eq!(d.sample(d.end_time(), 1.0).unwrap().progress, 0.5);
    }

    #[test]
    fn delay_and_backwards_fill() {
        let mut a = t(1000.0, 1.0, FillMode::Backwards, Direction::Reverse);
        a.delay = 500.0;
        assert_eq!(a.sample(0.0, 1.0).unwrap().progress, 1.0);
        a.fill = FillMode::None;
        assert!(a.sample(0.0, 1.0).is_none());
        // 负延迟：从中途开始。
        let mut b = t(1000.0, 1.0, FillMode::None, Direction::Normal);
        b.delay = -250.0;
        assert_eq!(b.sample(0.0, 1.0).unwrap().progress, 0.25);
    }

    #[test]
    fn infinite_iterations_sample_at_time() {
        let a = t(1000.0, f64::INFINITY, FillMode::None, Direction::Normal);
        assert_eq!(a.sample(2250.0, 1.0).unwrap().progress, 0.25);
        let mut b = a.clone();
        b.direction = Direction::Alternate;
        // 第 3 次迭代（下标 2）是正向。
        assert_eq!(b.sample(2250.0, 1.0).unwrap().progress, 0.25);
        b.direction = Direction::AlternateReverse;
        assert_eq!(b.sample(2250.0, 1.0).unwrap().progress, 0.75);
    }
}
