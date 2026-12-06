//! Custom `ratatui` widgets for `sparktop`: `Spark` block-bar area chart,
//! `CoreGrid` half-block CPU heatmap, `MetricCard` KPI panel, and `ProgressBar`.

use galaxy_tui_core::{ParsedTheme, lerp_color};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, Widget};

const SPARK_LEVELS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Coloring mode for a `Spark` block-bar chart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SparkColorKind {
    /// Color bars by `warn` / `crit` thresholds (`healthy` -> `warning` -> `error`).
    #[default]
    Threshold,
    /// Paint all bars in the theme's `accent` color.
    FlatAccent,
    /// Paint all bars in the theme's `healthy` (success) color.
    FlatSuccess,
}

/// Block-bar area chart: one column per sample, filled from the bottom.
/// Solid block rendering carries magnitude at a glance, with an idle baseline (`▁`)
/// so quiet stretches remain visible.
#[derive(Debug, Clone, Default)]
pub struct Spark {
    pub values: Vec<f64>,
    /// `0.0` = auto-scale to the max of visible values.
    pub max_val: f64,
    pub label: String,
    pub current: String,
    pub unit: String,
    /// Thresholds in the same units as `max_val`; `0.0` = 70% / 90% of effective max.
    pub warn: f64,
    pub crit: f64,
    pub color_kind: SparkColorKind,
}

impl Spark {
    /// Constructs a `Spark` with default `%` thresholds (70/90 of max).
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets a one-line label rendered above the bars.
    pub fn set_label(&mut self, l: impl Into<String>) -> &mut Self {
        self.label = l.into();
        self
    }

    /// Sets the value mapped to a full-height bar (`0.0` means auto-scale).
    pub fn set_max_value(&mut self, m: f64) -> &mut Self {
        self.max_val = m;
        self
    }

    /// Sets the current value display (e.g. `"GENERATION"`, `"74 tok/s"`).
    pub fn set_current(&mut self, val: impl Into<String>, unit: impl Into<String>) -> &mut Self {
        self.current = val.into();
        self.unit = unit.into();
        self
    }

    /// Sets the absolute `(warn, crit)` value cutoffs for coloring.
    pub fn set_thresholds(&mut self, warn: f64, crit: f64) -> &mut Self {
        self.warn = warn;
        self.crit = crit;
        self
    }

    /// Overrides threshold coloring with a flat theme color role.
    pub fn set_color_kind(&mut self, kind: SparkColorKind) -> &mut Self {
        self.color_kind = kind;
        self
    }

    /// Replaces all values.
    pub fn set_values(&mut self, v: Vec<f64>) -> &mut Self {
        self.values = v;
        self
    }

    /// Appends a value and trims to keep at most `max` points.
    pub fn add_value(&mut self, v: f64, max: usize) -> &mut Self {
        self.values.push(v);
        if self.values.len() > max {
            let drain = self.values.len() - max;
            self.values.drain(0..drain);
        }
        self
    }

    /// Renders the `Spark` chart inside `area` using `theme`.
    pub fn draw(&self, buf: &mut Buffer, area: Rect, theme: &ParsedTheme) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        fill_bg(buf, area, theme.colors.bg);

        let mut plot_top = area.y;
        let mut plot_h = area.height;
        let mut lines_used = 0u16;

        if !self.label.is_empty() && area.height > 1 {
            draw_label(buf, area.x, area.y, area.width, &self.label, theme);
            plot_top = area.y + 1;
            plot_h = area.height - 1;
            lines_used += 1;
        }

        if !self.current.is_empty() && area.height > 2 && lines_used < area.height {
            draw_current_value(
                buf,
                area.x,
                plot_top,
                area.width,
                &self.current,
                &self.unit,
                theme,
            );
            plot_top += 1;
            plot_h -= 1;
        }

        if plot_h == 0 || self.values.is_empty() {
            return;
        }

        let mut max_val = self.max_val;
        if max_val == 0.0 {
            for &v in &self.values {
                if v > max_val {
                    max_val = v;
                }
            }
            if max_val == 0.0 {
                max_val = 1.0;
            }
        }

        let warn = if self.warn == 0.0 {
            max_val * 0.70
        } else {
            self.warn
        };
        let crit = if self.crit == 0.0 {
            max_val * 0.90
        } else {
            self.crit
        };

        let bg = theme.colors.bg;
        let base_style = Style::default()
            .fg(theme.colors.fg_dim)
            .bg(bg)
            .add_modifier(Modifier::DIM);

        let w = area.width as usize;
        let start = self.values.len().saturating_sub(w);
        let visible = self.values.len() - start;
        let xoff = area.x + (w - visible) as u16;

        for (offset, &raw_v) in self.values[start..].iter().enumerate() {
            let col = xoff + offset as u16;
            let v = raw_v.clamp(0.0, max_val);
            let mut units = (v / max_val * f64::from(plot_h) * 8.0) as u16;
            if v > 0.0 && units == 0 {
                units = 1;
            }
            let full_cells = units / 8;
            let partial = (units % 8) as usize;

            if units == 0 {
                if let Some(cell) = buf.cell_mut((col, plot_top + plot_h - 1)) {
                    cell.set_char('▁').set_style(base_style);
                }
                continue;
            }

            let color = match self.color_kind {
                SparkColorKind::FlatAccent => theme.colors.accent,
                SparkColorKind::FlatSuccess => theme.colors.healthy,
                SparkColorKind::Threshold => threshold_color(v, warn, crit, theme),
            };
            let style = Style::default().fg(color).bg(bg);

            for r in 0..full_cells.min(plot_h) {
                if let Some(cell) = buf.cell_mut((col, plot_top + plot_h - 1 - r)) {
                    cell.set_char('█').set_style(style);
                }
            }
            if full_cells < plot_h
                && partial > 0
                && let Some(cell) = buf.cell_mut((col, plot_top + plot_h - 1 - full_cells))
            {
                cell.set_char(SPARK_LEVELS[partial]).set_style(style);
            }
        }
    }
}

/// Renders per-core CPU history as a core × time heatmap.
/// Each text row packs two cores using the upper-half block `'▀'`:
/// foreground colors the top core (`2*row`), background colors the bottom core (`2*row + 1`).
#[derive(Debug, Clone, Default)]
pub struct CoreGrid {
    pub cores: Vec<Vec<f64>>,
}

impl CoreGrid {
    /// Constructs an empty `CoreGrid`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a fresh per-core sample. New cores start zero-filled so the map renders full-width immediately.
    pub fn update(&mut self, values: &[f64], hist: usize) {
        let hist = hist.max(1);
        while self.cores.len() < values.len() {
            self.cores.push(vec![0.0; hist]);
        }
        for (i, &v) in values.iter().enumerate() {
            let r = &mut self.cores[i];
            if !r.is_empty() {
                r.rotate_left(1);
                if let Some(last) = r.last_mut() {
                    *last = v;
                }
            }
        }
    }

    /// Zeroes all per-core histories in place, keeping the map visible while a node is down.
    pub fn reset(&mut self) {
        for r in &mut self.cores {
            r.fill(0.0);
        }
    }

    /// Renders the heatmap inside `area`: columns are time (newest at right edge), rows are core pairs.
    pub fn draw(&self, buf: &mut Buffer, area: Rect, theme: &ParsedTheme) {
        fill_bg(buf, area, theme.colors.bg);
        let n = self.cores.len();
        if n == 0 || area.width == 0 || area.height == 0 {
            return;
        }
        let rows = n.div_ceil(2).min(area.height as usize);
        let w = area.width as usize;

        for row in 0..rows {
            for col in 0..w {
                let fg = self.cell_color(2 * row, col, w, theme);
                let bgc = self.cell_color(2 * row + 1, col, w, theme);
                if let Some(cell) = buf.cell_mut((area.x + col as u16, area.y + row as u16)) {
                    cell.set_char('▀')
                        .set_style(Style::default().fg(fg).bg(bgc));
                }
            }
        }
    }

    fn cell_color(&self, core_idx: usize, col: usize, w: usize, theme: &ParsedTheme) -> Color {
        let bg = theme.colors.bg;
        let Some(r) = self.cores.get(core_idx) else {
            return bg;
        };
        let len = r.len();
        let idx = (len as isize) - (w as isize) + (col as isize);
        if idx < 0 || (idx as usize) >= len {
            return bg;
        }
        heat_color(r[idx as usize] / 100.0, theme)
    }
}

/// Maps a `0.0..=1.0` utilization to a blended theme heat color:
/// idle (`<= 0.02`) stays at `bg`, light activity (`< 0.5`) blends toward `healthy`,
/// moderate (`< 0.8`) blends `healthy -> warning`, heavy (`>= 0.8`) blends `warning -> error`.
pub fn heat_color(f: f64, theme: &ParsedTheme) -> Color {
    let bg = theme.colors.bg;
    if f <= 0.02 {
        bg
    } else if f < 0.5 {
        lerp_color(bg, theme.colors.healthy, 0.30 + 0.70 * (f / 0.5))
    } else if f < 0.8 {
        lerp_color(theme.colors.healthy, theme.colors.warning, (f - 0.5) / 0.3)
    } else {
        let t = ((f - 0.8) / 0.2).min(1.0);
        lerp_color(theme.colors.warning, theme.colors.error, t)
    }
}

/// Direction of a metric trend arrow on a `MetricCard`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Trend {
    #[default]
    Neutral,
    Up,
    Down,
}

/// A bordered KPI metric card with label, current value + unit, trend indicator, and fixed-scale sparkline.
#[derive(Debug, Clone)]
pub struct MetricCard {
    pub label: String,
    pub unit: String,
    pub value: String,
    pub spark_max: f64,
    pub sparkline: Vec<f64>,
    pub warn: f64,
    pub crit: f64,
    pub has_thresholds: bool,
    pub trend: Trend,
    pub trend_delta: String,
    pub good_when_up: bool,
}

impl MetricCard {
    pub fn new(label: impl Into<String>, unit: impl Into<String>, spark_max: f64) -> Self {
        Self {
            label: label.into(),
            unit: unit.into(),
            value: "—".to_string(),
            spark_max,
            sparkline: Vec::new(),
            warn: 0.0,
            crit: 0.0,
            has_thresholds: false,
            trend: Trend::Neutral,
            trend_delta: String::new(),
            good_when_up: true,
        }
    }

    pub fn set_thresholds(&mut self, warn: f64, crit: f64) -> &mut Self {
        self.warn = warn;
        self.crit = crit;
        self.has_thresholds = true;
        self
    }

    pub fn set_value(&mut self, v: impl Into<String>) -> &mut Self {
        self.value = v.into();
        self
    }

    pub fn set_sparkline(&mut self, values: Vec<f64>) -> &mut Self {
        self.sparkline = values;
        self
    }

    pub fn set_sparkline_max(&mut self, max: f64) -> &mut Self {
        self.spark_max = max;
        self
    }

    pub fn set_trend(
        &mut self,
        trend: Trend,
        delta: impl Into<String>,
        good_when_up: bool,
    ) -> &mut Self {
        self.trend = trend;
        self.trend_delta = delta.into();
        self.good_when_up = good_when_up;
        self
    }

    pub fn draw(&self, buf: &mut Buffer, area: Rect, theme: &ParsedTheme) {
        if area.width < 3 || area.height < 3 {
            return;
        }
        fill_bg(buf, area, theme.colors.bg);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme.colors.border).bg(theme.colors.bg));
        let inner = block.inner(area);
        block.render(area, buf);

        if inner.width == 0 || inner.height == 0 {
            return;
        }

        // Row 0: label on left
        draw_text(
            buf,
            inner.x,
            inner.y,
            inner.width,
            &self.label,
            Style::default().fg(theme.colors.fg_dim).bg(theme.colors.bg),
        );

        // Row 1: value + unit
        if inner.height >= 2 {
            let val_color = if self.has_thresholds
                && let Ok(num) = self.value.parse::<f64>()
            {
                threshold_color(num, self.warn, self.crit, theme)
            } else {
                theme.colors.fg
            };
            let val_text = if self.value == "—" {
                "—".to_string()
            } else {
                format!("{}{}", self.value, self.unit)
            };
            draw_text(
                buf,
                inner.x,
                inner.y + 1,
                inner.width,
                &val_text,
                Style::default()
                    .fg(val_color)
                    .bg(theme.colors.bg)
                    .add_modifier(Modifier::BOLD),
            );
        }

        // Row 2: trend line
        if inner.height >= 3 {
            let (arrow, trend_color) = match self.trend {
                Trend::Neutral => ("→", theme.colors.fg_dim),
                Trend::Up => {
                    let c = if self.good_when_up {
                        theme.colors.healthy
                    } else {
                        theme.colors.error
                    };
                    ("↑", c)
                }
                Trend::Down => {
                    let c = if self.good_when_up {
                        theme.colors.fg_dim
                    } else {
                        theme.colors.healthy
                    };
                    ("↓", c)
                }
            };
            let trend_str = if self.trend_delta.is_empty() {
                arrow.to_string()
            } else {
                format!("{arrow} {}", self.trend_delta)
            };
            draw_text(
                buf,
                inner.x,
                inner.y + 2,
                inner.width,
                &trend_str,
                Style::default().fg(trend_color).bg(theme.colors.bg),
            );
        }

        // Remaining row(s): sparkline
        if inner.height >= 4 && !self.sparkline.is_empty() {
            let spark_area = Rect {
                x: inner.x,
                y: inner.y + 3,
                width: inner.width,
                height: inner.height - 3,
            };
            let mut spark = Spark::new();
            spark
                .set_max_value(self.spark_max)
                .set_values(self.sparkline.clone());
            if self.has_thresholds {
                spark.set_thresholds(self.warn, self.crit);
            }
            spark.draw(buf, spark_area, theme);
        }
    }
}

/// 1-row health progress bar with percentage display.
#[derive(Debug, Clone, Default)]
pub struct ProgressBar {
    /// `0.0..=1.0`
    pub progress: f64,
    pub show_percentage: bool,
}

impl ProgressBar {
    pub fn new() -> Self {
        Self {
            progress: 0.0,
            show_percentage: true,
        }
    }

    pub fn set_progress(&mut self, p: f64) -> &mut Self {
        self.progress = p.clamp(0.0, 1.0);
        self
    }

    pub fn draw(&self, buf: &mut Buffer, area: Rect, theme: &ParsedTheme) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        fill_bg(buf, area, theme.colors.bg);
        let pct_text = if self.show_percentage {
            format!(" {:3.0}%", self.progress * 100.0)
        } else {
            String::new()
        };
        let pct_len = pct_text.chars().count() as u16;
        let bar_w = area.width.saturating_sub(pct_len);
        let filled = ((self.progress * f64::from(bar_w)).round() as u16).min(bar_w);

        let bar_color = if self.progress < 0.50 {
            theme.colors.error
        } else if self.progress < 0.80 {
            theme.colors.warning
        } else {
            theme.colors.healthy
        };

        for i in 0..bar_w {
            let (ch, fg) = if i < filled {
                ('█', bar_color)
            } else {
                ('░', theme.colors.fg_dim)
            };
            if let Some(cell) = buf.cell_mut((area.x + i, area.y)) {
                cell.set_char(ch)
                    .set_style(Style::default().fg(fg).bg(theme.colors.bg));
            }
        }
        if !pct_text.is_empty() && area.width >= pct_len {
            draw_text(
                buf,
                area.x + bar_w,
                area.y,
                pct_len,
                &pct_text,
                Style::default().fg(theme.colors.fg).bg(theme.colors.bg),
            );
        }
    }
}

pub fn fill_bg(buf: &mut Buffer, area: Rect, bg: Color) {
    let style = Style::default().bg(bg);
    for y in area.y..area.y.saturating_add(area.height) {
        for x in area.x..area.x.saturating_add(area.width) {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.set_char(' ').set_style(style);
            }
        }
    }
}

pub fn draw_text(buf: &mut Buffer, x: u16, y: u16, w: u16, text: &str, style: Style) {
    for (idx, ch) in text.chars().enumerate() {
        if (idx as u16) >= w {
            break;
        }
        if let Some(cell) = buf.cell_mut((x + idx as u16, y)) {
            cell.set_char(ch).set_style(style);
        }
    }
}

fn draw_label(buf: &mut Buffer, x: u16, y: u16, w: u16, label: &str, theme: &ParsedTheme) {
    let style = Style::default().fg(theme.colors.fg_dim).bg(theme.colors.bg);
    draw_text(buf, x, y, w, label, style);
}

fn draw_current_value(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    w: u16,
    value: &str,
    unit: &str,
    theme: &ParsedTheme,
) {
    let style = Style::default()
        .fg(theme.colors.fg)
        .bg(theme.colors.bg)
        .add_modifier(Modifier::BOLD);
    let text = format!("{value} {unit}");
    draw_text(buf, x, y, w, &text, style);
}

pub fn threshold_color(v: f64, warn: f64, crit: f64, theme: &ParsedTheme) -> Color {
    if v >= crit {
        theme.colors.error
    } else if v >= warn {
        theme.colors.warning
    } else {
        theme.colors.healthy
    }
}
