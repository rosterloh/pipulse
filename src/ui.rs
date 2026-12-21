use crate::metrics::Snapshot;
use ratatui::{
    Frame, Terminal,
    backend::Backend,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Gauge, Paragraph, Sparkline},
};
use std::collections::VecDeque;

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Page {
    #[default]
    Overview,
    Network,
}

impl Page {
    pub const COUNT: usize = 2;

    pub fn next(self) -> Self {
        match self {
            Page::Overview => Page::Network,
            Page::Network => Page::Overview,
        }
    }

    pub fn prev(self) -> Self {
        // Two pages: prev wraps the same way as next.
        match self {
            Page::Overview => Page::Network,
            Page::Network => Page::Overview,
        }
    }

    fn index(self) -> usize {
        match self {
            Page::Overview => 1,
            Page::Network => 2,
        }
    }
}

pub struct AppState<'a> {
    pub snap: Snapshot,
    pub page: Page,
    pub cpu_history: &'a VecDeque<u64>,
    pub rx_history: &'a VecDeque<u64>,
    pub tx_history: &'a VecDeque<u64>,
}

const GREEN: Color = Color::Rgb(100, 185, 100);
const AMBER: Color = Color::Rgb(210, 170, 70);
const RED: Color = Color::Rgb(210, 90, 80);
/// Unfilled part of a gauge: dark, so only the filled part stands out.
const TRACK: Color = Color::Rgb(40, 40, 40);
/// Labels and secondary values.
const DIM: Color = Color::Rgb(110, 110, 110);
/// Horizontal rules.
const RULE: Color = Color::Rgb(60, 60, 60);

/// First text row of the Overview info rows (IP, temp, uptime, load), each two
/// rows tall. main.rs draws the icons there.
pub const OVERVIEW_ICON_ROW: i32 = 10;

/// Leading spaces on the Overview info rows, leaving room for the icons that
/// main.rs draws over them.
const ICON_PAD: &str = "    ";

fn traffic_color(pct: u8, warn: u8, crit: u8) -> Color {
    if pct >= crit {
        RED
    } else if pct >= warn {
        AMBER
    } else {
        GREEN
    }
}

fn temp_color(temp: f32) -> Color {
    if temp >= 70.0 {
        RED
    } else if temp >= 55.0 {
        AMBER
    } else {
        GREEN
    }
}

/// Load is fine below the core count, busy above it, overloaded above twice.
fn load_color(load: f64, cores: usize) -> Color {
    let cores = cores.max(1) as f64;
    if load >= 2.0 * cores {
        RED
    } else if load >= cores {
        AMBER
    } else {
        GREEN
    }
}

fn bold(color: Color) -> Style {
    Style::default().fg(color).add_modifier(Modifier::BOLD)
}

fn dim(text: impl Into<String>) -> Span<'static> {
    Span::styled(text.into(), Style::default().fg(DIM))
}

/// Width of the label + percentage column on the left of each gauge row.
const GAUGE_LABEL_W: u16 = 9;

/// Gauge row with `suffix` (may be empty) shown after the bar.
fn render_gauge_row(
    frame: &mut Frame<'_>,
    area: Rect,
    label: &str,
    pct: u8,
    (warn, crit): (u8, u8),
    suffix: &str,
) {
    let color = traffic_color(pct, warn, crit);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(GAUGE_LABEL_W),
            Constraint::Min(0),
            Constraint::Length(suffix.chars().count() as u16),
        ])
        .split(area);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            dim(format!("{label:<3} ")),
            Span::styled(format!("{pct:>3}%"), bold(color)),
        ])),
        cols[0],
    );
    frame.render_widget(
        Gauge::default()
            .gauge_style(Style::default().fg(color).bg(TRACK))
            .ratio(pct as f64 / 100.0)
            .label(""),
        cols[1],
    );
    frame.render_widget(Paragraph::new(dim(suffix)), cols[2]);
}

/// The newest `width` samples: `Sparkline` draws from the start of its data
/// and drops whatever doesn't fit, which would hide the latest samples.
fn latest(history: &VecDeque<u64>, width: u16) -> impl Iterator<Item = u64> + '_ {
    history
        .iter()
        .copied()
        .skip(history.len().saturating_sub(width as usize))
}

/// Header line: bold title on the left, then the clock and one dot per page.
fn render_header(frame: &mut Frame<'_>, area: Rect, title: &str, time: &str, page: Page) {
    let dots: String = (1..=Page::COUNT)
        .map(|i| if i == page.index() { '●' } else { '○' })
        .collect();
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Min(0),
            Constraint::Length(time.chars().count() as u16 + 1),
            Constraint::Length(Page::COUNT as u16),
        ])
        .split(area);
    frame.render_widget(
        Paragraph::new(Span::styled(title.to_string(), bold(Color::Cyan))),
        cols[0],
    );
    frame.render_widget(
        Paragraph::new(Span::styled(
            time.to_string(),
            Style::default().fg(Color::White),
        )),
        cols[1],
    );
    frame.render_widget(Paragraph::new(dim(dots)), cols[2]);
}

fn render_rule(frame: &mut Frame<'_>, area: Rect) {
    frame.render_widget(
        Paragraph::new("─".repeat(area.width as usize)).style(Style::default().fg(RULE)),
        area,
    );
}

fn fmt_rate(bps: u64) -> String {
    format!("{}/s", fmt_bytes(bps))
}

fn fmt_bytes(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.0} KB", b / 1e3)
    } else {
        format!("{bytes} B")
    }
}

fn render_overview(frame: &mut Frame<'_>, state: &AppState<'_>) {
    let m = &state.snap;
    // Rows 10-17 (`OVERVIEW_ICON_ROW`) are two text rows tall to fit the icons.
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // [0] header
            Constraint::Length(1), // [1] gap
            Constraint::Length(1), // [2] CPU
            Constraint::Length(2), // [3] CPU history
            Constraint::Length(1), // [4] gap
            Constraint::Length(1), // [5] Mem
            Constraint::Length(1), // [6] gap
            Constraint::Length(1), // [7] Disk
            Constraint::Length(1), // [8] rule
            Constraint::Length(2), // [9] IP
            Constraint::Length(2), // [10] Temp
            Constraint::Length(2), // [11] Uptime
            Constraint::Length(2), // [12] Load
            Constraint::Min(0),
        ])
        .split(frame.area());

    render_header(frame, rows[0], &m.hostname, &m.time, state.page);

    const CPU_LEVELS: (u8, u8) = (50, 80);
    render_gauge_row(frame, rows[2], "CPU", m.cpu_pct, CPU_LEVELS, "");
    // Under the gauge bar, scaled 0-100% so its height matches the gauge.
    let spark = Rect {
        x: rows[3].x + GAUGE_LABEL_W,
        width: rows[3].width.saturating_sub(GAUGE_LABEL_W),
        ..rows[3]
    };
    frame.render_widget(
        Sparkline::default()
            .data(latest(state.cpu_history, spark.width))
            .max(100)
            .style(Style::default().fg(traffic_color(m.cpu_pct, CPU_LEVELS.0, CPU_LEVELS.1))),
        spark,
    );
    let mem_gb = format!(" {:.1}G", m.mem_used as f64 / (1u64 << 30) as f64);
    render_gauge_row(frame, rows[5], "Mem", m.mem_pct, (60, 85), &mem_gb);
    render_gauge_row(frame, rows[7], "Dsk", m.disk_pct, (70, 90), "");
    render_rule(frame, rows[8]);

    let label = |l: &str| dim(format!("{ICON_PAD}{l:<5}"));

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::raw(ICON_PAD),
            Span::styled(m.ip.clone(), bold(Color::White)),
        ])),
        rows[9],
    );

    let temp = match m.temp {
        Some(t) => Span::styled(format!("{t:.1}\u{00b0}C"), bold(temp_color(t))),
        None => dim("--"),
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![label("temp"), temp])),
        rows[10],
    );

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            label("up"),
            Span::styled(m.uptime.clone(), Style::default().fg(Color::White)),
        ])),
        rows[11],
    );

    let [one, five, fifteen] = m.load;
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            label("load"),
            Span::styled(format!("{one:.2}"), bold(load_color(one, m.cores))),
            dim(format!(" {five:.2} {fifteen:.2}")),
        ])),
        rows[12],
    );
}

fn render_network(frame: &mut Frame<'_>, state: &AppState<'_>) {
    let m = &state.snap;
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // [0] header
            Constraint::Length(1), // [1] gap
            Constraint::Length(1), // [2] iface + IP
            Constraint::Length(1), // [3] rule
            Constraint::Length(1), // [4] Rx label
            Constraint::Length(5), // [5] Rx sparkline
            Constraint::Length(1), // [6] Tx label
            Constraint::Length(5), // [7] Tx sparkline
            Constraint::Length(1), // [8] rule
            Constraint::Length(1), // [9] totals
            Constraint::Min(0),
        ])
        .split(frame.area());

    render_header(frame, rows[0], "Network", &m.time, state.page);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            dim(format!("{} ", m.iface)),
            Span::styled(m.ip.clone(), Style::default().fg(Color::White)),
        ])),
        rows[2],
    );
    render_rule(frame, rows[3]);

    for (label_row, spark_row, name, history, color) in [
        (rows[4], rows[5], "Rx \u{2193}", state.rx_history, GREEN),
        (
            rows[6],
            rows[7],
            "Tx \u{2191}",
            state.tx_history,
            Color::Cyan,
        ),
    ] {
        let current = history.back().copied().unwrap_or(0);
        let peak = history.iter().copied().max().unwrap_or(0);
        let peak_text = format!("peak {}", fmt_rate(peak));
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Min(0),
                Constraint::Length(peak_text.chars().count() as u16),
            ])
            .split(label_row);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(format!("{name} "), Style::default().fg(color)),
                Span::styled(fmt_rate(current), bold(color)),
            ])),
            cols[0],
        );
        frame.render_widget(Paragraph::new(dim(peak_text)), cols[1]);
        frame.render_widget(
            Sparkline::default()
                .data(latest(history, spark_row.width))
                .style(Style::default().fg(color)),
            spark_row,
        );
    }

    render_rule(frame, rows[8]);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            dim("total "),
            Span::styled(
                format!(
                    "\u{2193} {}  \u{2191} {}",
                    fmt_bytes(m.rx_total),
                    fmt_bytes(m.tx_total)
                ),
                Style::default().fg(Color::White),
            ),
        ])),
        rows[9],
    );
}

pub fn render<B: Backend>(
    terminal: &mut Terminal<B>,
    state: &AppState<'_>,
) -> Result<(), B::Error> {
    terminal.draw(|frame| match state.page {
        Page::Overview => render_overview(frame, state),
        Page::Network => render_network(frame, state),
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, buffer::Buffer};

    /// Terminal size given by mousefood's 7x13 font on the 240x240 panel.
    const COLS: u16 = 34;
    const ROWS: u16 = 18;

    fn snap() -> Snapshot {
        Snapshot {
            ip: "192.168.1.42".into(),
            iface: "wlan0".into(),
            hostname: "pipulse".into(),
            cpu_pct: 37,
            mem_pct: 61,
            mem_used: 2_620_000_000,
            disk_pct: 28,
            temp: Some(52.3),
            uptime: "2d 4h 12m".into(),
            load: [0.45, 0.38, 0.31],
            cores: 4,
            time: "21:47".into(),
            rx_bps: 1_500_000,
            tx_bps: 2_000,
            rx_total: 18_400_000_000,
            tx_total: 2_100_000_000,
        }
    }

    fn draw(snap: Snapshot, page: Page) -> Buffer {
        let cpu: VecDeque<u64> = (0..40).map(|i| i * 2).collect();
        let rx: VecDeque<u64> = (0..40).map(|i| i * 100_000).collect();
        let tx: VecDeque<u64> = [5_000, 2_000].into();
        let state = AppState {
            snap,
            page,
            cpu_history: &cpu,
            rx_history: &rx,
            tx_history: &tx,
        };
        let mut terminal = Terminal::new(TestBackend::new(COLS, ROWS)).unwrap();
        render(&mut terminal, &state).unwrap();
        terminal.backend().buffer().clone()
    }

    fn lines(buf: &Buffer) -> Vec<String> {
        buf.content
            .chunks(buf.area.width as usize)
            .map(|row| row.iter().map(|c| c.symbol()).collect())
            .collect()
    }

    /// Foreground colour of the first cell of `needle` on row `y`.
    fn fg_of(buf: &Buffer, y: usize, needle: &str) -> Color {
        let line = &lines(buf)[y];
        let x = line[..line.find(needle).expect(needle)].chars().count();
        buf[(x as u16, y as u16)].fg
    }

    #[test]
    fn pages_cycle() {
        assert!(Page::default() == Page::Overview);
        for page in [Page::Overview, Page::Network] {
            assert!(page.next() != page);
            assert!(page.next().prev() == page);
            assert!(page.prev().next() == page);
        }
        assert_eq!(Page::Network.index(), Page::COUNT);
    }

    #[test]
    fn thresholds() {
        assert_eq!(traffic_color(49, 50, 80), GREEN);
        assert_eq!(traffic_color(50, 50, 80), AMBER);
        assert_eq!(traffic_color(80, 50, 80), RED);
        assert_eq!(temp_color(54.9), GREEN);
        assert_eq!(temp_color(55.0), AMBER);
        assert_eq!(temp_color(70.0), RED);
        assert_eq!(load_color(3.9, 4), GREEN);
        assert_eq!(load_color(4.0, 4), AMBER);
        assert_eq!(load_color(8.0, 4), RED);
        // Zero cores is treated as one rather than dividing the scale away
        assert_eq!(load_color(0.5, 0), GREEN);
        assert_eq!(load_color(1.0, 0), AMBER);
    }

    #[test]
    fn byte_formatting() {
        assert_eq!(fmt_bytes(0), "0 B");
        assert_eq!(fmt_bytes(999), "999 B");
        assert_eq!(fmt_bytes(1_000), "1 KB");
        assert_eq!(fmt_bytes(999_499), "999 KB");
        assert_eq!(fmt_bytes(1_000_000), "1.0 MB");
        assert_eq!(fmt_bytes(18_400_000_000), "18.4 GB");
        assert_eq!(fmt_rate(1_500_000), "1.5 MB/s");
    }

    #[test]
    fn latest_keeps_newest_samples() {
        let h: VecDeque<u64> = (0..10).collect();
        assert_eq!(latest(&h, 3).collect::<Vec<_>>(), [7, 8, 9]);
        assert_eq!(latest(&h, 20).count(), 10);
        assert_eq!(latest(&VecDeque::new(), 5).count(), 0);
    }

    #[test]
    fn overview_layout() {
        let buf = draw(snap(), Page::Overview);
        let l = lines(&buf);
        assert!(l[0].starts_with("pipulse"), "{:?}", l[0]);
        assert!(l[0].ends_with("21:47 ●○"), "{:?}", l[0]);
        assert!(l[2].starts_with("CPU  37%"), "{:?}", l[2]);
        assert!(l[6].starts_with("Mem  61%"), "{:?}", l[6]);
        assert!(l[6].ends_with(" 2.4G"), "{:?}", l[6]);
        assert!(l[8].starts_with("Dsk  28%"), "{:?}", l[8]);
        // main.rs draws icons over ICON_PAD on these rows
        let row = OVERVIEW_ICON_ROW as usize;
        let expect = [
            "192.168.1.42",
            "temp 52.3°C",
            "up   2d 4h 12m",
            "load 0.45 0.38 0.31",
        ];
        for (i, text) in expect.into_iter().enumerate() {
            let line = &l[row + 2 * i];
            assert_eq!(
                line.trim_end(),
                format!("{ICON_PAD}{text}"),
                "row {}",
                row + 2 * i
            );
        }
        assert_eq!(fg_of(&buf, 2, "37%"), GREEN);
        assert_eq!(fg_of(&buf, row + 2, "52.3"), GREEN);
    }

    #[test]
    fn overview_colours_follow_thresholds() {
        let mut s = snap();
        s.cpu_pct = 90;
        s.mem_pct = 70;
        s.temp = Some(75.0);
        s.load = [9.0, 1.0, 1.0];
        let buf = draw(s, Page::Overview);
        let row = OVERVIEW_ICON_ROW as usize;
        assert_eq!(fg_of(&buf, 2, "90%"), RED);
        assert_eq!(fg_of(&buf, 6, "70%"), AMBER);
        assert_eq!(fg_of(&buf, row + 2, "75.0"), RED);
        assert_eq!(fg_of(&buf, row + 6, "9.00"), RED);
    }

    #[test]
    fn overview_without_temperature() {
        let mut s = snap();
        s.temp = None;
        let l = lines(&draw(s, Page::Overview));
        let row = OVERVIEW_ICON_ROW as usize + 2;
        assert_eq!(l[row].trim_end(), format!("{ICON_PAD}temp --"));
    }

    #[test]
    fn network_layout() {
        let l = lines(&draw(snap(), Page::Network));
        assert!(l[0].starts_with("Network"), "{:?}", l[0]);
        assert!(l[0].ends_with("21:47 ○●"), "{:?}", l[0]);
        assert!(l[2].starts_with("wlan0 192.168.1.42"), "{:?}", l[2]);
        // Current is the newest history sample, peak the largest
        assert!(l[4].starts_with("Rx ↓ 3.9 MB/s"), "{:?}", l[4]);
        assert!(l[4].ends_with("peak 3.9 MB/s"), "{:?}", l[4]);
        assert!(l[10].starts_with("Tx ↑ 2 KB/s"), "{:?}", l[10]);
        assert!(l[10].ends_with("peak 5 KB/s"), "{:?}", l[10]);
        assert_eq!(l[17].trim_end(), "total ↓ 18.4 GB  ↑ 2.1 GB");
    }
}
