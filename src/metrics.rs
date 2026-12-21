use std::time::Instant;
use sysinfo::{Components, Disks, Networks, System};

/// One sample of every metric shown on the display.
pub struct Snapshot {
    pub ip: String,
    pub iface: String,
    pub hostname: String,
    pub cpu_pct: u8,
    pub mem_pct: u8,
    /// Used RAM in bytes.
    pub mem_used: u64,
    pub disk_pct: u8,
    pub temp: Option<f32>,
    pub uptime: String,
    /// 1, 5 and 15 minute load averages.
    pub load: [f64; 3],
    /// Logical CPU count, for judging the load average.
    pub cores: usize,
    /// Local time as `HH:MM`.
    pub time: String,
    /// Receive rate in bytes/sec since the previous sample.
    pub rx_bps: u64,
    /// Transmit rate in bytes/sec since the previous sample.
    pub tx_bps: u64,
    /// Bytes received on the primary interface since boot.
    pub rx_total: u64,
    /// Bytes transmitted on the primary interface since boot.
    pub tx_total: u64,
}

/// Long-lived sysinfo handles, refreshed in place on every sample rather than
/// rebuilt from scratch.
pub struct Metrics {
    sys: System,
    networks: Networks,
    disks: Disks,
    components: Components,
    net_iface: String,
    prev_rx: u64,
    prev_tx: u64,
    last_net: Instant,
}

impl Metrics {
    pub fn new() -> Self {
        let mut sys = System::new();
        sys.refresh_cpu_usage();
        let networks = Networks::new_with_refreshed_list();
        let (net_iface, prev_rx, prev_tx) = match primary_iface(&networks) {
            Some((name, _)) => {
                let (rx, tx) = iface_totals(&networks, name);
                (name.to_string(), rx, tx)
            }
            None => (String::new(), 0, 0),
        };
        Self {
            sys,
            networks,
            disks: Disks::new_with_refreshed_list(),
            components: Components::new_with_refreshed_list(),
            net_iface,
            prev_rx,
            prev_tx,
            last_net: Instant::now(),
        }
    }

    pub fn sample(&mut self) -> Snapshot {
        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();
        // `true` also picks up interfaces that appeared since the last refresh
        self.networks.refresh(true);
        self.components.refresh(false);
        if let Some(root) = self.disks.list_mut().iter_mut().find(|d| is_root(d)) {
            root.refresh();
        }

        let (ip, iface) = match primary_iface(&self.networks) {
            Some((name, ip)) => (ip, name.to_string()),
            None => ("no ip".into(), String::new()),
        };
        let (rx_bps, tx_bps) = self.net_rates(&iface);
        let (rx_total, tx_total) = iface_totals(&self.networks, &iface);
        let la = System::load_average();

        Snapshot {
            ip,
            iface,
            hostname: System::host_name().unwrap_or_else(|| "?".into()),
            cpu_pct: self.sys.global_cpu_usage().min(100.0) as u8,
            mem_pct: percent(self.sys.used_memory(), self.sys.total_memory()),
            mem_used: self.sys.used_memory(),
            disk_pct: self.disks.iter().find(|d| is_root(d)).map_or(0, |d| {
                let total = d.total_space();
                percent(total.saturating_sub(d.available_space()), total)
            }),
            temp: self.cpu_temp(),
            uptime: uptime_str(System::uptime()),
            load: [la.one, la.five, la.fifteen],
            cores: std::thread::available_parallelism().map_or(1, |n| n.get()),
            time: chrono::Local::now().format("%H:%M").to_string(),
            rx_bps,
            tx_bps,
            rx_total,
            tx_total,
        }
    }

    /// Returns `(rx_bytes_per_sec, tx_bytes_per_sec)` for `iface` since the
    /// last call. If the primary interface changed, the baseline is reset and
    /// this sample reports zero.
    fn net_rates(&mut self, iface: &str) -> (u64, u64) {
        let elapsed = self.last_net.elapsed().as_secs_f64().max(0.001);
        let (rx, tx) = iface_totals(&self.networks, iface);
        let rates = if iface == self.net_iface {
            (
                (rx.saturating_sub(self.prev_rx) as f64 / elapsed) as u64,
                (tx.saturating_sub(self.prev_tx) as f64 / elapsed) as u64,
            )
        } else {
            self.net_iface = iface.to_string();
            (0, 0)
        };
        self.prev_rx = rx;
        self.prev_tx = tx;
        self.last_net = Instant::now();
        rates
    }

    fn cpu_temp(&self) -> Option<f32> {
        if let Some(temp) = self.components.iter().find_map(|c| c.temperature()) {
            return Some(temp);
        }
        // Fallback for Raspberry Pi thermal zone
        std::fs::read_to_string("/sys/class/thermal/thermal_zone0/temp")
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok())
            .map(|m| m as f32 / 1000.0)
    }
}

/// Returns `(interface_name, ipv4_address)` for the first non-virtual interface
/// with an IPv4 address. Interfaces are checked in name order so the choice is
/// stable between samples (e.g. `eth0` is preferred over `wlan0`).
fn primary_iface(networks: &Networks) -> Option<(&str, String)> {
    let mut names: Vec<&String> = networks
        .keys()
        .filter(|n| !(n.starts_with("lo") || n.starts_with("docker") || n.starts_with("veth")))
        .collect();
    names.sort();
    names.into_iter().find_map(|name| {
        networks[name]
            .ip_networks()
            .iter()
            .find(|ip| ip.addr.is_ipv4() && !ip.addr.is_loopback())
            .map(|ip| (name.as_str(), ip.addr.to_string()))
    })
}

fn iface_totals(networks: &Networks, iface: &str) -> (u64, u64) {
    networks
        .get(iface)
        .map_or((0, 0), |d| (d.total_received(), d.total_transmitted()))
}

fn is_root(disk: &sysinfo::Disk) -> bool {
    disk.mount_point() == std::path::Path::new("/")
}

fn percent(used: u64, total: u64) -> u8 {
    if total == 0 {
        return 0;
    }
    ((used as f64 / total as f64) * 100.0).min(100.0) as u8
}

fn uptime_str(secs: u64) -> String {
    let days = secs / 86400;
    let hours = (secs % 86400) / 3600;
    let mins = (secs % 3600) / 60;
    if days > 0 {
        format!("{days}d {hours}h {mins}m")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else {
        format!("{mins}m")
    }
}

/// Fixed, realistic sample data for screenshots: run the simulator with
/// `PIPULSE_DEMO=1`. Network rates follow a repeating wave so the sparklines
/// have shape.
#[cfg(feature = "sim")]
pub struct Demo {
    tick: usize,
}

#[cfg(feature = "sim")]
impl Demo {
    pub fn new() -> Self {
        Self { tick: 0 }
    }

    /// Rates for tick `i`: (rx, tx) in bytes/sec.
    pub fn rates(i: usize) -> (u64, u64) {
        // Cheap deterministic jitter so bars aren't a perfect sine
        let jitter = |seed: usize| ((i * 7919 + seed) % 97) as f64 / 97.0;
        let wave = 0.5 + 0.5 * (i as f64 / 6.0).sin();
        let rx = 20_000.0 + 2_400_000.0 * wave * (0.4 + 0.6 * jitter(13));
        let tx = 5_000.0 + 380_000.0 * wave * (0.4 + 0.6 * jitter(71));
        (rx as u64, tx as u64)
    }

    /// CPU % for tick `i`, wandering around the fixed `cpu_pct` of 37.
    pub fn cpu(i: usize) -> u64 {
        (37.0 + 25.0 * (i as f64 / 4.0).sin() * (i as f64 / 11.0).cos()) as u64
    }

    pub fn sample(&mut self) -> Snapshot {
        let (rx_bps, tx_bps) = Self::rates(self.tick);
        self.tick += 1;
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
            rx_bps,
            tx_bps,
            rx_total: 18_400_000_000,
            tx_total: 2_100_000_000,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_handles_zero_and_overflow() {
        assert_eq!(percent(0, 0), 0);
        assert_eq!(percent(5, 0), 0);
        assert_eq!(percent(0, 100), 0);
        assert_eq!(percent(1, 3), 33);
        assert_eq!(percent(100, 100), 100);
        assert_eq!(percent(150, 100), 100);
    }

    #[test]
    fn uptime_str_drops_leading_zero_units() {
        assert_eq!(uptime_str(0), "0m");
        assert_eq!(uptime_str(59), "0m");
        assert_eq!(uptime_str(60), "1m");
        assert_eq!(uptime_str(3599), "59m");
        assert_eq!(uptime_str(3600), "1h 0m");
        assert_eq!(uptime_str(86_399), "23h 59m");
        assert_eq!(uptime_str(86_400), "1d 0h 0m");
        assert_eq!(uptime_str(2 * 86_400 + 4 * 3600 + 12 * 60), "2d 4h 12m");
    }

    /// Smoke test against the machine running the tests.
    #[test]
    fn live_sample_is_in_range() {
        let mut m = Metrics::new();
        let s = m.sample();
        assert!(s.cpu_pct <= 100);
        assert!(s.mem_pct <= 100);
        assert!(s.disk_pct <= 100);
        assert!(s.cores >= 1);
        assert!(!s.hostname.is_empty());
        assert!(!s.uptime.is_empty());
        assert_eq!(s.time.len(), 5, "time {:?}", s.time);
        assert_eq!(s.time.as_bytes()[2], b':');
        if s.iface.is_empty() {
            assert_eq!(s.ip, "no ip");
        } else {
            assert!(s.ip.parse::<std::net::Ipv4Addr>().is_ok(), "ip {:?}", s.ip);
        }
    }

    #[cfg(feature = "sim")]
    #[test]
    fn demo_data_is_deterministic_and_in_range() {
        for i in 0..1000 {
            assert!(Demo::cpu(i) <= 100);
            let (rx, tx) = Demo::rates(i);
            assert!(rx > 0 && tx > 0);
        }
        let (mut a, mut b) = (Demo::new(), Demo::new());
        let (a0, a1) = (a.sample(), a.sample());
        let b0 = b.sample();
        assert_eq!((a0.rx_bps, a0.tx_bps), (b0.rx_bps, b0.tx_bps));
        assert_ne!((a0.rx_bps, a0.tx_bps), (a1.rx_bps, a1.tx_bps));
    }
}
