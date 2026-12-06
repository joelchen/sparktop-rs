//! `sparktop` live cluster dashboard (`ratatui` + `crossterm` + `galaxy-tui-core`).

pub mod widgets;

use std::collections::HashMap;
use std::io;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use chrono::Local;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use galaxy_tui_core::{
    DEFAULT_THEME, KeyHint, ParsedTheme, next_theme, render_key_hints, resolve_theme,
};
use ratatui::Frame;
use ratatui::Terminal;
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, Widget};

use crate::config::{Config, Node, format_duration};
use crate::metrics::Snapshot;
use crate::ui::widgets::{
    CoreGrid, MetricCard, ProgressBar, Spark, SparkColorKind, Trend, draw_text, fill_bg,
};

// DGX Spark (GB10) operating envelope. The GB10 superchip shares a single
// ~128 GB LPDDR5X pool between the Grace CPU and Blackwell GPU over NVLink-C2C,
// so "system memory" and "VRAM" are the same physical pool — we show one
// unified figure rather than two competing graphs.
pub const TEMP_WARN_C: f64 = 80.0;
pub const TEMP_CRIT_C: f64 = 87.0;
pub const POWER_WARN_W: f64 = 110.0;
pub const POWER_CRIT_W: f64 = 135.0;
pub const POWER_MAX_W: f64 = 150.0;
pub const MEM_WARN_PCT: f64 = 80.0;
pub const MEM_CRIT_PCT: f64 = 92.0;
/// A GPU pinned busy (`>= 80%`) whose SM clock has fallen below `85%` of its observed peak
/// is almost certainly thermal/power throttling.
pub const THROTTLE_CLOCK_FRAC: f64 = 0.85;
pub const THROTTLE_UTIL_PCT: f64 = 80.0;

/// Fixed-width rolling window; the newest sample is always last.
/// Zero-padded initially so charts render edge-to-edge immediately.
#[derive(Debug, Clone)]
pub struct Ring {
    pub v: Vec<f64>,
}

impl Ring {
    pub fn new(n: usize) -> Self {
        let n = n.max(1);
        Self { v: vec![0.0; n] }
    }

    pub fn push(&mut self, x: f64) -> Vec<f64> {
        if !self.v.is_empty() {
            self.v.rotate_left(1);
            if let Some(last) = self.v.last_mut() {
                *last = x;
            }
        }
        self.v.clone()
    }
}

/// Live widgets and state for one DGX Spark node column.
#[derive(Debug, Clone)]
pub struct NodeWidgets {
    pub title: String,
    pub title_color: Color,
    pub status_text: String,
    pub health: ProgressBar,
    pub card_util: MetricCard,
    pub card_temp: MetricCard,
    pub card_power: MetricCard,
    pub card_mem: MetricCard,
    pub gpu_line_text: String,
    pub infer_title: String,
    pub infer_title_color: Color,
    pub infer_line_text: String,
    pub infer_stats_text: String,
    pub cores: CoreGrid,
    pub cores_cap_text: String,
    pub net_cap_text: String,
    pub net_rx: Spark,
    pub net_tx: Spark,
    pub disk_cap_text: String,
    pub disk_rd: Spark,
    pub disk_wr: Spark,

    // Dynamic body heights
    pub gpu_rows: u16,
    pub infer_rows: u16,

    // Last rendered layout geometries (for inspection/tests)
    pub panel_rect: Rect,
    pub cores_box_rect: Rect,
    pub net_box_rect: Rect,
    pub disk_box_rect: Rect,

    // Full-width rolling histories behind the sparklines and graphs
    pub hist_util: Ring,
    pub hist_temp: Ring,
    pub hist_power: Ring,
    pub hist_mem: Ring,
    pub hist_rx: Ring,
    pub hist_tx: Ring,
    pub hist_rd: Ring,
    pub hist_wr: Ring,

    // Rolling state for trend arrows and throttle detection
    pub max_clock: HashMap<String, f64>,
    pub prev_util: f64,
    pub prev_temp: f64,
    pub prev_power: f64,
    pub prev_mem: f64,
    pub have_prev: bool,
}

impl NodeWidgets {
    pub fn new(title: impl Into<String>, hist: usize) -> Self {
        let hist = hist.max(256);
        let mut card_temp = MetricCard::new("Temp", "°C", 100.0);
        card_temp.set_thresholds(TEMP_WARN_C, TEMP_CRIT_C);
        let mut card_power = MetricCard::new("Power", "W", POWER_MAX_W);
        card_power.set_thresholds(POWER_WARN_W, POWER_CRIT_W);
        let mut card_mem = MetricCard::new("Mem", "%", 100.0);
        card_mem.set_thresholds(MEM_WARN_PCT, MEM_CRIT_PCT);

        let mut net_rx = Spark::new();
        net_rx.set_color_kind(SparkColorKind::FlatAccent);
        let mut net_tx = Spark::new();
        net_tx.set_color_kind(SparkColorKind::FlatSuccess);
        let mut disk_rd = Spark::new();
        disk_rd.set_color_kind(SparkColorKind::FlatAccent);
        let mut disk_wr = Spark::new();
        disk_wr.set_color_kind(SparkColorKind::FlatSuccess);

        Self {
            title: title.into(),
            title_color: Color::Green,
            status_text: String::new(),
            health: ProgressBar::new(),
            card_util: MetricCard::new("GPU", "%", 100.0),
            card_temp,
            card_power,
            card_mem,
            gpu_line_text: String::new(),
            infer_title: " vLLM ".to_string(),
            infer_title_color: Color::Cyan,
            infer_line_text: String::new(),
            infer_stats_text: String::new(),
            cores: CoreGrid::new(),
            cores_cap_text: "cores".to_string(),
            net_cap_text: String::new(),
            net_rx,
            net_tx,
            disk_cap_text: String::new(),
            disk_rd,
            disk_wr,
            gpu_rows: 1,
            infer_rows: 4,
            panel_rect: Rect::default(),
            cores_box_rect: Rect::default(),
            net_box_rect: Rect::default(),
            disk_box_rect: Rect::default(),
            hist_util: Ring::new(hist),
            hist_temp: Ring::new(hist),
            hist_power: Ring::new(hist),
            hist_mem: Ring::new(hist),
            hist_rx: Ring::new(hist),
            hist_tx: Ring::new(hist),
            hist_rd: Ring::new(hist),
            hist_wr: Ring::new(hist),
            max_clock: HashMap::new(),
            prev_util: 0.0,
            prev_temp: 0.0,
            prev_power: 0.0,
            prev_mem: 0.0,
            have_prev: false,
        }
    }

    pub fn set_rows(&mut self, gpu_rows: u16, infer_rows: u16) {
        self.gpu_rows = gpu_rows;
        self.infer_rows = infer_rows;
    }

    pub fn feed_net(&mut self, rx: f64, tx: f64) {
        let rx_vals = self.hist_rx.push(rx);
        let tx_vals = self.hist_tx.push(tx);
        self.net_rx.set_values(rx_vals);
        self.net_tx.set_values(tx_vals);
        self.net_cap_text = format!("net · rx {}/s · tx {}/s", human_bytes(rx), human_bytes(tx));
    }

    pub fn feed_disk(&mut self, rd: f64, wr: f64) {
        let rd_vals = self.hist_rd.push(rd);
        let wr_vals = self.hist_wr.push(wr);
        self.disk_rd.set_values(rd_vals);
        self.disk_wr.set_values(wr_vals);
        self.disk_cap_text = format!("disk · rd {}/s · wr {}/s", human_bytes(rd), human_bytes(wr));
    }

    pub fn render_gpu_line(&mut self, s: &Snapshot) {
        if s.gpus.is_empty() {
            self.gpu_line_text = "no GPUs reported".to_string();
            self.set_rows(1, self.infer_rows);
            return;
        }
        let mut lines = Vec::with_capacity(s.gpus.len());
        for g in &s.gpus {
            lines.push(format!(
                "gpu{} {:4.0}% util · {:.0}°C · {:.0} MHz · {:.0} W",
                g.index, g.util_pct, g.temp_c, g.sm_clock_mhz, g.power_w
            ));
        }
        self.gpu_line_text = lines.join("\n");
        self.set_rows(s.gpus.len() as u16, self.infer_rows);
    }

    pub fn render_infer(&mut self, s: &Snapshot, theme: &ParsedTheme) {
        if !s.infer_on {
            self.set_rows(self.gpu_rows, 0);
            return;
        }

        if s.infer_worker {
            self.set_rows(self.gpu_rows, 4);
            self.infer_title = " vLLM · WORKER ".to_string();
            self.infer_title_color = theme.colors.accent;
            let model = if s.infer_model.is_empty() {
                "vLLM"
            } else {
                &s.infer_model
            };
            self.infer_line_text = short_model(model);
            if s.infer_peer.is_empty() {
                self.infer_stats_text = "WAITING  for metrics server".to_string();
            } else {
                self.infer_stats_text = format!("READY  (via {})", s.infer_peer);
            }
            return;
        }

        if !s.infer_up {
            self.set_rows(self.gpu_rows, 4);
            self.infer_title = " vLLM · UNAVAILABLE ".to_string();
            self.infer_title_color = theme.colors.warning;
            self.infer_line_text = first_line(&s.infer_err);
            self.infer_stats_text = "shared throughput metrics are waiting".to_string();
            return;
        }

        self.set_rows(self.gpu_rows, 4);
        self.infer_title = " vLLM · CLUSTER HEAD ".to_string();
        self.infer_title_color = theme.colors.healthy;
        let model = if s.infer_model.is_empty() {
            "vLLM"
        } else {
            &s.infer_model
        };
        self.infer_line_text = short_model(model);
        self.infer_stats_text = format!(
            "RUN {:3.0}   WAIT {:3.0}   KV {:3.0}%   TTFT {}   ITL {}   PREEMPT {:.0}",
            s.req_running,
            s.req_waiting,
            s.kv_cache_pct,
            latency_val(s.ttft_ms),
            latency_val(s.itl_ms),
            s.preemptions
        );
    }

    pub fn mark_down(&mut self, s: &Snapshot) {
        self.status_text = format!("DOWN  {}", first_line(&s.err));
        self.health.set_progress(0.0);
        self.title_color = Color::Red;
        for c in [
            &mut self.card_util,
            &mut self.card_temp,
            &mut self.card_power,
            &mut self.card_mem,
        ] {
            c.set_value("—")
                .set_sparkline(Vec::new())
                .set_trend(Trend::Neutral, "", true);
        }
        self.gpu_line_text.clear();
        self.infer_line_text.clear();
        self.infer_stats_text.clear();
        self.feed_net(0.0, 0.0);
        self.feed_disk(0.0, 0.0);
        self.cores_cap_text = "cores".to_string();
        self.cores.reset();
        self.have_prev = false;
    }

    pub fn draw(&mut self, buf: &mut Buffer, area: Rect, theme: &ParsedTheme) {
        self.panel_rect = area;
        if area.width < 4 || area.height < 4 {
            return;
        }
        fill_bg(buf, area, theme.colors.bg);

        let block = Block::default()
            .title(format!(" {} ", self.title))
            .title_style(
                Style::default()
                    .fg(self.title_color)
                    .bg(theme.colors.bg)
                    .add_modifier(Modifier::BOLD),
            )
            .borders(Borders::ALL)
            .border_style(
                Style::default()
                    .fg(theme.colors.panel_border)
                    .bg(theme.colors.bg),
            );
        let body_area = block.inner(area);
        block.render(area, buf);

        if body_area.width == 0 || body_area.height == 0 {
            return;
        }

        // Fixed rows: status (1), health (1), cards (12), gpu_line (gpu_rows), infer_panel (infer_rows)
        let fixed_h = 1 + 1 + 12 + self.gpu_rows + self.infer_rows;
        let rem_h = body_area.height.saturating_sub(fixed_h);
        let box_h = rem_h / 3;
        let last_box_h = rem_h.saturating_sub(box_h * 2);

        let mut y = body_area.y;
        let w = body_area.width;
        let x = body_area.x;

        // 1. status (1 row)
        if y < body_area.bottom() {
            let status_color = if self.status_text.starts_with("DOWN") {
                theme.colors.error
            } else if self.status_text.contains("THROTTLING") {
                theme.colors.warning
            } else {
                theme.colors.fg
            };
            draw_text(
                buf,
                x,
                y,
                w,
                &self.status_text,
                Style::default().fg(status_color).bg(theme.colors.bg),
            );
            y += 1;
        }

        // 2. health (1 row)
        if y < body_area.bottom() {
            self.health.draw(buf, Rect::new(x, y, w, 1), theme);
            y += 1;
        }

        // 3. 2x2 KPI cards (12 rows)
        if y < body_area.bottom() {
            let cards_h = 12.min(body_area.bottom() - y);
            let top_h = cards_h / 2;
            let bot_h = cards_h - top_h;
            let left_w = w / 2;
            let right_w = w - left_w;

            self.card_util
                .draw(buf, Rect::new(x, y, left_w, top_h), theme);
            self.card_temp
                .draw(buf, Rect::new(x + left_w, y, right_w, top_h), theme);
            self.card_power
                .draw(buf, Rect::new(x, y + top_h, left_w, bot_h), theme);
            self.card_mem
                .draw(buf, Rect::new(x + left_w, y + top_h, right_w, bot_h), theme);
            y += cards_h;
        }

        // 4. gpu_line (gpu_rows)
        if self.gpu_rows > 0 && y < body_area.bottom() {
            let gh = self.gpu_rows.min(body_area.bottom() - y);
            for (i, line) in self.gpu_line_text.lines().take(gh as usize).enumerate() {
                draw_text(
                    buf,
                    x,
                    y + i as u16,
                    w,
                    line,
                    Style::default().fg(theme.colors.fg_dim).bg(theme.colors.bg),
                );
            }
            y += gh;
        }

        // 5. infer_panel (infer_rows = 4 or 0)
        if self.infer_rows > 0 && y < body_area.bottom() {
            let ih = self.infer_rows.min(body_area.bottom() - y);
            let infer_rect = Rect::new(x, y, w, ih);
            let infer_block = Block::default()
                .title(self.infer_title.as_str())
                .title_style(
                    Style::default()
                        .fg(self.infer_title_color)
                        .bg(theme.colors.bg)
                        .add_modifier(Modifier::BOLD),
                )
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.colors.border).bg(theme.colors.bg));
            let infer_inner = infer_block.inner(infer_rect);
            infer_block.render(infer_rect, buf);

            if infer_inner.height >= 1 {
                draw_text(
                    buf,
                    infer_inner.x,
                    infer_inner.y,
                    infer_inner.width,
                    &self.infer_line_text,
                    Style::default()
                        .fg(theme.colors.fg)
                        .bg(theme.colors.bg)
                        .add_modifier(Modifier::BOLD),
                );
            }
            if infer_inner.height >= 2 {
                draw_text(
                    buf,
                    infer_inner.x,
                    infer_inner.y + 1,
                    infer_inner.width,
                    &self.infer_stats_text,
                    Style::default().fg(theme.colors.fg_dim).bg(theme.colors.bg),
                );
            }
            y += ih;
        }

        // 6. cores_box
        let ch = box_h.min(body_area.bottom().saturating_sub(y));
        self.cores_box_rect = Rect::new(x, y, w, ch);
        if ch > 0 {
            draw_text(
                buf,
                x,
                y,
                w,
                &self.cores_cap_text,
                Style::default().fg(theme.colors.fg_dim).bg(theme.colors.bg),
            );
            if ch > 1 {
                self.cores.draw(buf, Rect::new(x, y + 1, w, ch - 1), theme);
            }
            y += ch;
        }

        // 7. net_box
        let nh = box_h.min(body_area.bottom().saturating_sub(y));
        self.net_box_rect = Rect::new(x, y, w, nh);
        if nh > 0 {
            draw_text(
                buf,
                x,
                y,
                w,
                &self.net_cap_text,
                Style::default().fg(theme.colors.fg_dim).bg(theme.colors.bg),
            );
            if nh > 1 {
                let spark_h = nh - 1;
                let rx_h = spark_h / 2;
                let tx_h = spark_h - rx_h;
                if rx_h > 0 {
                    self.net_rx.draw(buf, Rect::new(x, y + 1, w, rx_h), theme);
                }
                if tx_h > 0 {
                    self.net_tx
                        .draw(buf, Rect::new(x, y + 1 + rx_h, w, tx_h), theme);
                }
            }
            y += nh;
        }

        // 8. disk_box
        let dh = last_box_h.min(body_area.bottom().saturating_sub(y));
        self.disk_box_rect = Rect::new(x, y, w, dh);
        if dh > 0 {
            draw_text(
                buf,
                x,
                y,
                w,
                &self.disk_cap_text,
                Style::default().fg(theme.colors.fg_dim).bg(theme.colors.bg),
            );
            if dh > 1 {
                let spark_h = dh - 1;
                let rd_h = spark_h / 2;
                let wr_h = spark_h - rd_h;
                if rd_h > 0 {
                    self.disk_rd.draw(buf, Rect::new(x, y + 1, w, rd_h), theme);
                }
                if wr_h > 0 {
                    self.disk_wr
                        .draw(buf, Rect::new(x, y + 1 + rd_h, w, wr_h), theme);
                }
            }
        }
    }
}

/// Top-level `sparktop` dashboard state and layout controller.
pub struct UI {
    pub cfg: Config,
    pub top_text: String,
    pub nodes: Vec<NodeWidgets>,
    pub cluster_tok: Spark,
    pub cluster_tok_title: String,
    pub cluster_tok_hist: Ring,
    pub cluster_tok_visible: bool,
    pub cluster_rect: Rect,
    pub cluster_tok_panel_rect: Rect,
    pub hist: usize,
    pub theme_name: String,
    pub theme: ParsedTheme,
    on_force: Option<Box<dyn Fn() + Send + Sync>>,
}

impl UI {
    /// Builds the dashboard for the given configuration and nodes.
    pub fn new(cfg: Config, nodes: &[Node]) -> Self {
        let hist = cfg.history_len();
        let theme_name = if cfg.theme.trim().is_empty() {
            DEFAULT_THEME.to_string()
        } else {
            cfg.theme.clone()
        };
        let theme = resolve_theme(&theme_name);

        let node_widgets = nodes
            .iter()
            .map(|n| NodeWidgets::new(n.display(), hist))
            .collect();

        let mut cluster_tok = Spark::new();
        cluster_tok.set_color_kind(SparkColorKind::FlatSuccess);

        Self {
            cfg,
            top_text: String::new(),
            nodes: node_widgets,
            cluster_tok,
            cluster_tok_title: " vLLM THROUGHPUT ".to_string(),
            cluster_tok_hist: Ring::new(hist.max(256)),
            cluster_tok_visible: false,
            cluster_rect: Rect::default(),
            cluster_tok_panel_rect: Rect::default(),
            hist,
            theme_name,
            theme,
            on_force: None,
        }
    }

    /// Registers a callback invoked when the user presses `'r'`.
    pub fn set_on_force_refresh<F>(&mut self, func: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        self.on_force = Some(Box::new(func));
    }

    /// Cycles to the next built-in theme in `galaxy-tui-core`.
    pub fn cycle_theme(&mut self) {
        let next = next_theme(&self.theme_name);
        self.theme_name = next.to_string();
        self.theme = resolve_theme(next);
    }

    /// Applies a fresh batch of node snapshots to the dashboard widgets.
    pub fn render(&mut self, snaps: &[Snapshot]) {
        let mut up_nodes = 0usize;
        let mut up_gpus = 0usize;
        let mut infer_servers = 0usize;
        let mut infer_workers = 0usize;
        let mut gen_tok = 0.0;
        let mut prompt_tok = 0.0;
        let mut running = 0.0;
        let mut waiting = 0.0;
        let mut infer_on = false;
        let mut cluster_power = 0.0;
        let mut max_temp = 0.0;

        for s in snaps {
            if s.up {
                up_nodes += 1;
            }
            up_gpus += s.up_gpus();
            if s.infer_up {
                infer_servers += 1;
                gen_tok += s.gen_tok_per_sec;
                prompt_tok += s.prompt_tok_per_sec;
                running += s.req_running;
                waiting += s.req_waiting;
            }
            infer_on = infer_on || s.infer_on;
            if s.infer_worker {
                infer_workers += 1;
            }
            for g in &s.gpus {
                cluster_power += g.power_w;
                if g.temp_c > max_temp {
                    max_temp = g.temp_c;
                }
            }
        }

        let infer_summary = if infer_workers > 0 {
            format!("  •  vLLM {infer_servers} server + {infer_workers} worker")
        } else {
            String::new()
        };

        let now_str = Local::now().format("%H:%M:%S");
        self.top_text = format!(
            " sparktop  •  {}/{} nodes  •  {} GPU(s){}  •  {:.0} W  •  {} peak  •  {}  •  every {}",
            up_nodes,
            snaps.len(),
            up_gpus,
            infer_summary,
            cluster_power,
            temp_tag(max_temp),
            now_str,
            format_duration(self.cfg.poll_every())
        );

        let theme_clone = self.theme.clone();
        let hist = self.hist;
        for (i, node_w) in self.nodes.iter_mut().enumerate() {
            if let Some(snap) = snaps.get(i) {
                render_node(node_w, snap, hist, &theme_clone);
            }
        }

        self.render_cluster_throughput(
            infer_on,
            infer_workers > 0,
            infer_servers,
            gen_tok,
            prompt_tok,
            running,
            waiting,
        );
    }

    fn render_cluster_throughput(
        &mut self,
        on: bool,
        clustered: bool,
        servers: usize,
        gen_tok: f64,
        prompt_tok: f64,
        running: f64,
        waiting: f64,
    ) {
        self.cluster_tok_visible = on;
        if !on {
            return;
        }

        self.cluster_tok_title = if clustered {
            " vLLM CLUSTER THROUGHPUT ".to_string()
        } else {
            " vLLM THROUGHPUT ".to_string()
        };

        if servers == 0 {
            self.cluster_tok
                .set_label("METRICS UNAVAILABLE")
                .set_current("GENERATION", "— tok/s");
            let vals = self.cluster_tok_hist.push(0.0);
            self.cluster_tok.set_values(vals);
            return;
        }

        self.cluster_tok.set_label(format!(
            "RUNNING  {:.0}     WAITING  {:.0}     PREFILL  {} tok/s",
            running,
            waiting,
            human_count(prompt_tok)
        ));
        self.cluster_tok
            .set_current("GENERATION", format!("{} tok/s", human_count(gen_tok)));
        let vals = self.cluster_tok_hist.push(gen_tok);
        self.cluster_tok.set_values(vals);
    }

    /// Draws the main content pane (node columns + optional 9-row shared vLLM throughput pane)
    /// into `area`. Matches `u.content.Draw(screen)` in the Go implementation.
    pub fn draw_content(&mut self, buf: &mut Buffer, area: Rect) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        fill_bg(buf, area, self.theme.colors.bg);

        let (cluster_area, tok_area) = if self.cluster_tok_visible && area.height > 9 {
            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(0), Constraint::Length(9)])
                .split(area);
            (parts[0], Some(parts[1]))
        } else {
            (area, None)
        };

        self.cluster_rect = cluster_area;
        let n = self.nodes.len();
        if n > 0 {
            let constraints: Vec<Constraint> =
                (0..n).map(|_| Constraint::Ratio(1, n as u32)).collect();
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints(constraints)
                .split(cluster_area);
            for (node_w, col_rect) in self.nodes.iter_mut().zip(cols.iter()) {
                node_w.draw(buf, *col_rect, &self.theme);
            }
        }

        if let Some(t_area) = tok_area {
            self.cluster_tok_panel_rect = t_area;
            let block = Block::default()
                .title(self.cluster_tok_title.as_str())
                .title_style(
                    Style::default()
                        .fg(self.theme.colors.panel_title)
                        .bg(self.theme.colors.bg)
                        .add_modifier(Modifier::BOLD),
                )
                .borders(Borders::ALL)
                .border_style(
                    Style::default()
                        .fg(self.theme.colors.panel_border)
                        .bg(self.theme.colors.bg),
                );
            let inner = block.inner(t_area);
            block.render(t_area, buf);
            self.cluster_tok.draw(buf, inner, &self.theme);
        } else {
            self.cluster_tok_panel_rect = Rect::default();
        }
    }

    /// Draws the complete frame (1-row top bar, content area, 1-row bottom key hint bar).
    pub fn draw_frame(&mut self, frame: &mut Frame) {
        let area = frame.area();
        if area.height < 3 {
            return;
        }
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Min(0),
                Constraint::Length(1),
            ])
            .split(area);

        // Top bar
        {
            let buf = frame.buffer_mut();
            fill_bg(buf, rows[0], self.theme.colors.header);
            draw_text(
                buf,
                rows[0].x,
                rows[0].y,
                rows[0].width,
                &self.top_text,
                Style::default()
                    .fg(self.theme.colors.fg)
                    .bg(self.theme.colors.header)
                    .add_modifier(Modifier::BOLD),
            );

            // Content
            self.draw_content(buf, rows[1]);
        }

        // Bottom key hints bar
        let hints = [
            KeyHint::new("r", "refresh now"),
            KeyHint::new("t", "theme"),
            KeyHint::new("q", "quit"),
        ];
        render_key_hints(frame, rows[2], &hints, &self.theme);
    }

    /// Runs the interactive terminal event loop until the user quits (`q` or `Ctrl-C`).
    pub fn run(&mut self, rx: Receiver<Vec<Snapshot>>) -> io::Result<()> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen)?;
        let backend = CrosstermBackend::new(stdout);
        let mut terminal = Terminal::new(backend)?;

        let res = self.event_loop(&mut terminal, &rx);

        disable_raw_mode()?;
        execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
        terminal.show_cursor()?;
        res
    }

    fn event_loop<B: Backend>(
        &mut self,
        terminal: &mut Terminal<B>,
        rx: &Receiver<Vec<Snapshot>>,
    ) -> io::Result<()> {
        loop {
            while let Ok(snaps) = rx.try_recv() {
                self.render(&snaps);
            }
            terminal.draw(|f| self.draw_frame(f))?;

            if event::poll(Duration::from_millis(50))?
                && let Event::Key(key) = event::read()?
                && key.kind == KeyEventKind::Press
            {
                if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    return Ok(());
                }
                match key.code {
                    KeyCode::Char('q' | 'Q') => return Ok(()),
                    KeyCode::Char('r' | 'R') => {
                        if let Some(cb) = &self.on_force {
                            cb();
                        }
                    }
                    KeyCode::Char('t' | 'T') => {
                        self.cycle_theme();
                    }
                    _ => {}
                }
            }
        }
    }
}

fn render_node(w: &mut NodeWidgets, s: &Snapshot, hist: usize, theme: &ParsedTheme) {
    if !s.up {
        w.mark_down(s);
        return;
    }

    let mut max_util = 0.0;
    let mut max_temp = 0.0;
    let mut sum_power = 0.0;
    let mut throttling = false;

    for g in &s.gpus {
        if g.util_pct > max_util {
            max_util = g.util_pct;
        }
        if g.temp_c > max_temp {
            max_temp = g.temp_c;
        }
        sum_power += g.power_w;
        let peak = w.max_clock.entry(g.index.clone()).or_insert(0.0);
        if g.sm_clock_mhz > *peak {
            *peak = g.sm_clock_mhz;
        }
        if g.util_pct >= THROTTLE_UTIL_PCT
            && g.sm_clock_mhz > 0.0
            && g.sm_clock_mhz < THROTTLE_CLOCK_FRAC * (*peak)
        {
            throttling = true;
        }
    }

    let health = health_score(s, max_temp, throttling);

    let model = s
        .gpus
        .first()
        .map_or_else(|| "node".to_string(), |g| short_model(&g.model));
    let elapsed = s.when.elapsed().unwrap_or(Duration::ZERO);
    let mut status = format!(
        "{}  up {} · {} ago",
        model,
        human_uptime(s.uptime),
        human_dur(elapsed)
    );
    if throttling {
        status.push_str("   THROTTLING ");
    }
    if !s.gpu_up {
        status.push_str("  gpu: ");
        status.push_str(&first_line(&s.gpu_err));
    }
    w.status_text = status;

    w.health.set_progress(clamp01(health / 100.0));
    w.title_color = health_color(health);

    let mem_pct = s.mem_used_pct;
    set_card(
        &mut w.card_util,
        &mut w.hist_util,
        100.0,
        max_util,
        w.prev_util,
        w.have_prev,
        true,
    );
    set_card(
        &mut w.card_temp,
        &mut w.hist_temp,
        100.0,
        max_temp,
        w.prev_temp,
        w.have_prev,
        false,
    );
    set_card(
        &mut w.card_power,
        &mut w.hist_power,
        POWER_MAX_W,
        sum_power,
        w.prev_power,
        w.have_prev,
        false,
    );
    set_card(
        &mut w.card_mem,
        &mut w.hist_mem,
        100.0,
        mem_pct,
        w.prev_mem,
        w.have_prev,
        false,
    );
    w.prev_util = max_util;
    w.prev_temp = max_temp;
    w.prev_power = sum_power;
    w.prev_mem = mem_pct;
    w.have_prev = true;

    w.render_gpu_line(s);
    w.render_infer(s, theme);

    w.cores_cap_text = format!(
        "cores · cpu {:.0}% · load {:.1}/{} · rootfs {:.0}%",
        s.cpu_pct, s.load1, s.ncpu, s.root_fs_pct
    );
    if !s.per_core_util.is_empty() {
        w.cores.update(&s.per_core_util, hist);
    }
    w.feed_net(s.net_rx_bps, s.net_tx_bps);
    w.feed_disk(s.disk_r_bps, s.disk_w_bps);
}

/// Derives a `0.0..=100.0` health figure, folding in Spark-specific thermal and throttle signals
/// on top of host pressure.
pub fn health_score(s: &Snapshot, max_temp: f64, throttling: bool) -> f64 {
    let mut health: f64 = 100.0;
    if s.cpu_pct > 90.0 {
        health -= 20.0;
    } else if s.cpu_pct > 75.0 {
        health -= 10.0;
    }

    if s.mem_used_pct > MEM_CRIT_PCT {
        health -= 30.0;
    } else if s.mem_used_pct > MEM_WARN_PCT {
        health -= 15.0;
    }

    if s.root_fs_pct > 90.0 {
        health -= 20.0;
    } else if s.root_fs_pct > 80.0 {
        health -= 10.0;
    }

    let ncpu = s.ncpu as f64;
    if s.load1 > ncpu * 2.0 {
        health -= 20.0;
    } else if s.load1 > ncpu {
        health -= 10.0;
    }

    if max_temp >= TEMP_CRIT_C {
        health -= 25.0;
    } else if max_temp >= TEMP_WARN_C {
        health -= 10.0;
    }

    if throttling {
        health -= 20.0;
    }

    health.max(0.0)
}

fn set_card(
    card: &mut MetricCard,
    hist: &mut Ring,
    spark_max: f64,
    cur: f64,
    prev: f64,
    have_prev: bool,
    good_when_up: bool,
) {
    card.set_value(format!("{cur:.0}"));
    let vals = hist.push(cur);
    card.set_sparkline(vals).set_sparkline_max(spark_max);
    let mut tr = Trend::Neutral;
    let mut delta = String::new();
    if have_prev {
        let d = cur - prev;
        if d >= 1.0 {
            tr = Trend::Up;
            delta = format!("+{d:.0}");
        } else if d <= -1.0 {
            tr = Trend::Down;
            delta = format!("{d:.0}");
        }
    }
    card.set_trend(tr, delta, good_when_up);
}

pub fn short_model(m: &str) -> String {
    let stripped = m.strip_prefix("NVIDIA ").unwrap_or(m).trim();
    if stripped.is_empty() {
        "GPU".to_string()
    } else {
        stripped.to_string()
    }
}

pub fn first_line(s: &str) -> String {
    let line = s.lines().next().unwrap_or("");
    if line.is_empty() {
        "unreachable".to_string()
    } else {
        line.to_string()
    }
}

pub fn human_uptime(d: Duration) -> String {
    if d.is_zero() {
        return "?".to_string();
    }
    let total_mins = d.as_secs() / 60;
    let total_hrs = total_mins / 60;
    let days = total_hrs / 24;
    let hrs = total_hrs % 24;
    let mins = total_mins % 60;
    if days > 0 {
        format!("{days}d{hrs}h")
    } else if hrs > 0 {
        format!("{hrs}h{mins}m")
    } else {
        format!("{mins}m")
    }
}

pub fn human_count(v: f64) -> String {
    if v >= 10_000.0 {
        format!("{:.0}k", v / 1000.0)
    } else if v >= 1000.0 {
        format!("{:.1}k", v / 1000.0)
    } else {
        format!("{v:.0}")
    }
}

pub fn latency_val(ms: f64) -> String {
    if ms <= 0.0 {
        "–".to_string()
    } else {
        human_ms(ms)
    }
}

pub fn human_ms(ms: f64) -> String {
    if ms >= 1000.0 {
        format!("{:.1}s", ms / 1000.0)
    } else {
        format!("{ms:.0}ms")
    }
}

pub fn human_bytes(v: f64) -> String {
    const GIB: f64 = (1u64 << 30) as f64;
    const MIB: f64 = (1u64 << 20) as f64;
    const KIB: f64 = (1u64 << 10) as f64;
    if v >= GIB {
        format!("{:.1}G", v / GIB)
    } else if v >= MIB {
        format!("{:.1}M", v / MIB)
    } else if v >= KIB {
        format!("{:.0}K", v / KIB)
    } else {
        format!("{v:.0}B")
    }
}

pub fn human_dur(d: Duration) -> String {
    if d < Duration::from_secs(1) {
        format!("{:.1}s", d.as_secs_f64())
    } else {
        format!("{:.0}s", d.as_secs_f64())
    }
}

pub fn temp_tag(t: f64) -> String {
    if t <= 0.0 {
        "–°C".to_string()
    } else {
        format!("{t:.0}°C")
    }
}

pub const fn health_color(h: f64) -> Color {
    if h < 50.0 {
        Color::Red
    } else if h < 80.0 {
        Color::Yellow
    } else {
        Color::Green
    }
}

pub const fn clamp01(f: f64) -> f64 {
    if f < 0.0 {
        0.0
    } else if f > 1.0 {
        1.0
    } else {
        f
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::float_cmp)]
mod tests {
    use super::*;
    use crate::metrics::GPU;
    use std::time::SystemTime;

    #[test]
    fn test_cluster_inference_uses_shared_throughput_pane() {
        let cfg = Config::default();
        let nodes = vec![
            Node {
                name: "server".to_string(),
                ..Node::default()
            },
            Node {
                name: "worker".to_string(),
                ..Node::default()
            },
        ];
        let mut u = UI::new(cfg, &nodes);
        u.render(&[
            Snapshot {
                name: "server".to_string(),
                when: SystemTime::now(),
                up: true,
                infer_on: true,
                infer_up: true,
                infer_model: "model-a".to_string(),
                req_running: 2.0,
                gen_tok_per_sec: 74.0,
                prompt_tok_per_sec: 111.0,
                ..Snapshot::default()
            },
            Snapshot {
                name: "worker".to_string(),
                when: SystemTime::now(),
                up: true,
                infer_on: true,
                infer_worker: true,
                infer_peer: "server".to_string(),
                infer_model: "model-a".to_string(),
                ..Snapshot::default()
            },
        ]);

        assert!(u.cluster_tok_visible, "shared throughput pane is hidden");
        assert_eq!(
            u.cluster_tok.values.last().copied(),
            Some(74.0),
            "shared throughput != 74"
        );
        assert_eq!(u.nodes[0].infer_rows, 4);
        assert_eq!(u.nodes[1].infer_rows, 4);
        assert!(u.nodes[1].infer_stats_text.contains("READY"));
        assert!(u.nodes[1].infer_stats_text.contains("(via server)"));

        let area = Rect::new(0, 0, 200, 60);
        let mut buf = Buffer::empty(area);
        u.draw_content(&mut buf, area);

        let server_cores_y = u.nodes[0].cores_box_rect.y;
        let worker_cores_y = u.nodes[1].cores_box_rect.y;
        assert_eq!(
            server_cores_y, worker_cores_y,
            "core metrics are misaligned: server y={server_cores_y}, worker y={worker_cores_y}"
        );
        assert_eq!(u.cluster_tok_panel_rect.y, 51);
        assert_eq!(u.cluster_tok_panel_rect.height, 9);
    }

    #[test]
    fn test_health_score_and_throttling() {
        let mut w = NodeWidgets::new("spark-01", 60);
        let theme = resolve_theme(DEFAULT_THEME);

        // Sample 1: peak clock 2500 MHz
        let s1 = Snapshot {
            name: "spark-01".to_string(),
            up: true,
            gpu_up: true,
            ncpu: 20,
            cpu_pct: 50.0,
            mem_used_pct: 60.0,
            root_fs_pct: 40.0,
            load1: 5.0,
            gpus: vec![GPU {
                index: "0".to_string(),
                model: "NVIDIA GB10".to_string(),
                util_pct: 90.0,
                temp_c: 70.0,
                power_w: 100.0,
                sm_clock_mhz: 2500.0,
                ..GPU::default()
            }],
            ..Snapshot::default()
        };
        render_node(&mut w, &s1, 60, &theme);
        assert!(!w.status_text.contains("THROTTLING"));
        assert_eq!(w.health.progress, 1.0);

        // Sample 2: clock drops to 1800 MHz (< 0.85 * 2500 = 2125) while util is 95% and temp is 88C
        let s2 = Snapshot {
            gpus: vec![GPU {
                index: "0".to_string(),
                model: "NVIDIA GB10".to_string(),
                util_pct: 95.0,
                temp_c: 88.0,
                power_w: 140.0,
                sm_clock_mhz: 1800.0,
                ..GPU::default()
            }],
            ..s1
        };
        render_node(&mut w, &s2, 60, &theme);
        assert!(w.status_text.contains("THROTTLING"));
        // Health deducted 25 (temp >= 87) + 20 (throttling) = 55 -> 0.55
        assert!((w.health.progress - 0.55).abs() < 1e-6);
    }

    #[test]
    fn test_mock_generator_and_full_frame_draw_and_theme_cycling() {
        use crate::metrics::MockGenerator;
        use ratatui::backend::TestBackend;

        let mut mock = MockGenerator::new(Vec::new());
        let nodes = mock.nodes().to_vec();
        let snaps = mock.next_snapshots();
        assert_eq!(snaps.len(), 2);

        let cfg = Config::default();
        let mut u = UI::new(cfg, &nodes);
        assert_eq!(u.theme_name, "tokyonight-night");
        u.cycle_theme();
        assert_eq!(u.theme_name, "tokyonight-storm");

        u.render(&snaps);
        let backend = TestBackend::new(160, 50);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| u.draw_frame(f)).unwrap();
        assert!(u.top_text.contains("sparktop"));
        assert!(u.top_text.contains("2/2 nodes"));
    }
}
