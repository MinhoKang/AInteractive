use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const STALE_AFTER: Duration = Duration::from_secs(10);
const COOLDOWN: Duration = Duration::from_secs(10);
const SWAP_WINDOW: Duration = Duration::from_secs(12);
const MAX_SWAP_HISTORY: usize = 64;

const REASON_MEASURING: &str = "시스템 자원 측정 중";
const REASON_STALE: &str = "시스템 자원 측정이 오래되었습니다";
const REASON_UNAVAILABLE: &str = "시스템 자원을 확인할 수 없습니다";
const REASON_READY: &str = "자원 여유";
const REASON_COOLDOWN: &str = "시스템 자원 안정화 대기 중";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Pressure {
    Normal,
    Warning,
    Critical,
    #[default]
    Unknown,
}

impl Pressure {
    fn as_korean(self) -> &'static str {
        match self {
            Self::Normal => "정상",
            Self::Warning => "주의",
            Self::Critical => "위험",
            Self::Unknown => "확인 불가",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CpuTicks {
    ticks: [u64; 4], // [user, system, idle, nice]
    wrap_u32: bool,
}

impl CpuTicks {
    fn utilization_since(self, prev: Self) -> Option<f64> {
        if self.wrap_u32 != prev.wrap_u32 {
            return None;
        }
        let d: [u64; 4] = std::array::from_fn(|i| {
            if self.wrap_u32 {
                (self.ticks[i] as u32).wrapping_sub(prev.ticks[i] as u32) as u64
            } else {
                self.ticks[i].saturating_sub(prev.ticks[i])
            }
        });
        let active = d[0].saturating_add(d[1]).saturating_add(d[3]);
        let total = active.saturating_add(d[2]);
        (total > 0).then(|| ((active as f64 / total as f64) * 100.0).clamp(0.0, 100.0))
    }
}

#[derive(Clone, Copy, Debug)]
struct RawSample {
    cpu: Option<CpuTicks>,
    available_mb: Option<f64>,
    pressure: Pressure,
    swap_mb: Option<f64>,
}

#[derive(Default)]
struct Readings {
    prev_cpu: Option<CpuTicks>,
    cpu_percent: Option<f64>,
    available_mb: Option<f64>,
    pressure: Pressure,
    swap_mb: Option<f64>,
    swap_delta_mb: Option<f64>,
    swap_history: VecDeque<(Instant, f64)>,
}

pub struct Sampler {
    test_ready: bool,
    ready: bool,
    reason: &'static str,
    last_sample_at: Option<Instant>,
    cooldown_until: Option<Instant>,
    readings: Readings,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new(test_ready_override())
    }
}

impl Sampler {
    fn new(test_ready: bool) -> Self {
        Self {
            test_ready,
            ready: false,
            reason: REASON_MEASURING,
            last_sample_at: None,
            cooldown_until: None,
            readings: Readings::default(),
        }
    }

    pub fn sample(&mut self) {
        if !self.test_ready {
            self.record(Instant::now(), platform::read_sample());
        }
    }

    pub fn status(&self) -> Value {
        self.status_at(Instant::now())
    }

    fn status_at(&self, now: Instant) -> Value {
        if self.test_ready {
            return json!({
                "ready": true, "reason": "테스트 자원 허용",
                "cpuPercent": 0.0, "availableMb": 4096.0,
                "pressure": Pressure::Normal.as_korean(),
                "swapMb": 0.0, "swapDeltaMb": 0.0,
            });
        }
        let (ready, reason) = match self.last_sample_at {
            None => (false, REASON_MEASURING),
            Some(at) if now.saturating_duration_since(at) > STALE_AFTER => (false, REASON_STALE),
            Some(_) => (self.ready, self.reason),
        };
        let r = &self.readings;
        json!({
            "ready": ready, "reason": reason,
            "cpuPercent": r.cpu_percent.map(round1),
            "availableMb": r.available_mb.map(round1),
            "pressure": r.pressure.as_korean(),
            "swapMb": r.swap_mb.map(round1),
            "swapDeltaMb": r.swap_delta_mb.map(round1),
        })
    }

    fn fail_closed(&mut self, now: Instant, reason: &'static str, cooldown: bool) {
        self.ready = false;
        self.reason = reason;
        if cooldown {
            self.cooldown_until = Some(now + COOLDOWN);
        }
    }

    fn record(&mut self, now: Instant, raw: RawSample) {
        if self
            .last_sample_at
            .is_some_and(|p| now.saturating_duration_since(p) > STALE_AFTER)
        {
            self.readings = Readings::default();
            self.ready = false;
        }
        self.last_sample_at = Some(now);
        let r = &mut self.readings;
        r.available_mb = smooth(r.available_mb, raw.available_mb, 0.6);
        r.pressure = raw.pressure;

        if let Some(swap) = raw.swap_mb.filter(|v| v.is_finite() && *v >= 0.0) {
            r.swap_mb = Some(swap);
            while r.swap_history.front().is_some_and(|&(at, _)| {
                (r.swap_history.len() > 1 && now.saturating_duration_since(at) > SWAP_WINDOW)
                    || r.swap_history.len() >= MAX_SWAP_HISTORY
            }) {
                r.swap_history.pop_front();
            }
            r.swap_delta_mb = r.swap_history.front().map(|&(_, base)| swap - base);
            r.swap_history.push_back((now, swap));
        } else {
            r.swap_mb = None;
            r.swap_delta_mb = None;
            r.swap_history.clear();
        }

        let baseline = match (r.prev_cpu, raw.cpu) {
            (Some(prev), Some(curr)) => {
                r.prev_cpu = Some(curr);
                r.cpu_percent = smooth(r.cpu_percent, curr.utilization_since(prev), 0.4);
                false
            }
            (None, Some(curr)) => {
                r.prev_cpu = Some(curr);
                r.cpu_percent = None;
                true
            }
            (_, None) => {
                r.prev_cpu = None;
                r.cpu_percent = None;
                false
            }
        };

        if baseline
            && r.available_mb.is_some()
            && r.swap_mb.is_some()
            && r.pressure != Pressure::Unknown
        {
            return self.fail_closed(now, REASON_MEASURING, false);
        }
        let (Some(cpu), Some(avail), Some(swap_delta)) =
            (r.cpu_percent, r.available_mb, r.swap_delta_mb)
        else {
            return self.fail_closed(now, REASON_UNAVAILABLE, true);
        };
        let pressure = r.pressure;
        let recovering = !self.ready && self.cooldown_until.is_some();

        if let Some(reason) = overload_reason(cpu, avail, pressure, swap_delta, recovering) {
            self.fail_closed(now, reason, true);
        } else if self.cooldown_until.is_some_and(|until| now < until) {
            self.fail_closed(now, REASON_COOLDOWN, false);
        } else {
            self.ready = true;
            self.reason = REASON_READY;
            self.cooldown_until = None;
        }
    }
}

fn overload_reason(
    cpu: f64,
    avail_mb: f64,
    pressure: Pressure,
    swap_delta_mb: f64,
    recovering: bool,
) -> Option<&'static str> {
    match pressure {
        Pressure::Critical => Some("메모리 압력이 위험 수준입니다"),
        Pressure::Warning => Some("메모리 압력이 높습니다"),
        Pressure::Unknown => Some(REASON_UNAVAILABLE),
        Pressure::Normal if avail_mb < if recovering { 2048.0 } else { 1536.0 } => {
            Some("가용 메모리가 부족합니다")
        }
        Pressure::Normal
            if (recovering && swap_delta_mb > 32.0) || (!recovering && swap_delta_mb >= 128.0) =>
        {
            Some("스왑 사용량이 빠르게 증가하고 있습니다")
        }
        Pressure::Normal if (recovering && cpu > 75.0) || (!recovering && cpu >= 85.0) => {
            Some("CPU 사용률이 높습니다")
        }
        Pressure::Normal => None,
    }
}

fn smooth(prev: Option<f64>, raw: Option<f64>, alpha: f64) -> Option<f64> {
    let curr = raw.filter(|v| v.is_finite() && *v >= 0.0)?;
    Some(prev.map_or(curr, |p| alpha * curr + (1.0 - alpha) * p))
}

fn round1(value: f64) -> f64 {
    let r = (value * 10.0).round() / 10.0;
    if r == 0.0 { 0.0 } else { r }
}

#[cfg(any(debug_assertions, test))]
fn test_override_allowed(
    flag: Option<&str>,
    home: Option<&std::ffi::OsStr>,
    default_home: Option<&std::path::Path>,
) -> bool {
    flag == Some("ready")
        && home.filter(|v| !v.is_empty()).is_some_and(|h| {
            default_home.is_none_or(|dir| std::path::Path::new(h) != dir.join(".ainteractive"))
        })
}

#[cfg(debug_assertions)]
fn test_ready_override() -> bool {
    test_override_allowed(
        std::env::var("AINTERACTIVE_TEST_RESOURCES").ok().as_deref(),
        std::env::var_os("AINTERACTIVE_HOME").as_deref(),
        std::env::home_dir().as_deref(),
    )
}

#[cfg(not(debug_assertions))]
fn test_ready_override() -> bool {
    false
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{CpuTicks, Pressure, RawSample};
    use std::{
        ffi::CStr,
        mem::{MaybeUninit, size_of},
        sync::OnceLock,
    };

    fn sysctl_val<T>(name: &CStr) -> Option<T> {
        let (mut val, mut size) = (MaybeUninit::<T>::zeroed(), size_of::<T>());
        let rc = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                val.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        (rc == 0 && size == size_of::<T>()).then(|| unsafe { val.assume_init() })
    }

    fn host_info<T, P>(
        call: impl FnOnce(*mut P, *mut libc::mach_msg_type_number_t) -> libc::kern_return_t,
    ) -> Option<T> {
        let expected =
            (size_of::<T>() / size_of::<libc::integer_t>()) as libc::mach_msg_type_number_t;
        let (mut count, mut out) = (expected, MaybeUninit::<T>::zeroed());
        let rc = call(out.as_mut_ptr().cast(), &mut count);
        (rc == libc::KERN_SUCCESS && count == expected).then(|| unsafe { out.assume_init() })
    }

    pub(super) fn read_sample() -> RawSample {
        static HOST: OnceLock<libc::mach_port_t> = OnceLock::new();
        // libc deprecates mach_host_self in favor of the mach2 crate; keep dependency-free.
        #[allow(deprecated)]
        let host = *HOST.get_or_init(|| unsafe { libc::mach_host_self() });

        let cpu = host_info::<libc::host_cpu_load_info, _>(|p, c| unsafe {
            libc::host_statistics(host, libc::HOST_CPU_LOAD_INFO, p, c)
        })
        .map(|info| {
            let t = info.cpu_ticks;
            CpuTicks {
                ticks: [
                    t[libc::CPU_STATE_USER as usize] as u64,
                    t[libc::CPU_STATE_SYSTEM as usize] as u64,
                    t[libc::CPU_STATE_IDLE as usize] as u64,
                    t[libc::CPU_STATE_NICE as usize] as u64,
                ],
                wrap_u32: true,
            }
        });
        let available_mb = (|| {
            let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
            let total = sysctl_val::<u64>(c"hw.memsize").filter(|&b| b > 0 && page > 0)?;
            let vm = host_info::<libc::vm_statistics64, _>(|p, c| unsafe {
                libc::host_statistics64(host, libc::HOST_VM_INFO64, p, c)
            })?;
            let used = (vm.internal_page_count as u64)
                .saturating_sub(vm.purgeable_count as u64)
                .saturating_add(vm.wire_count as u64)
                .saturating_add(vm.compressor_page_count as u64);
            Some(total.saturating_sub(used.saturating_mul(page as u64)) as f64 / 1_048_576.0)
        })();
        let pressure = match sysctl_val::<libc::c_int>(c"kern.memorystatus_vm_pressure_level") {
            Some(1) => Pressure::Normal,
            Some(2) => Pressure::Warning,
            Some(4) => Pressure::Critical,
            Some(_) => Pressure::Unknown,
            None => match sysctl_val::<libc::c_int>(c"vm.memory_pressure") {
                Some(0) => Pressure::Normal,
                Some(_) => Pressure::Warning,
                None => Pressure::Unknown,
            },
        };
        let swap_mb =
            sysctl_val::<libc::xsw_usage>(c"vm.swapusage").map(|s| s.xsu_used as f64 / 1_048_576.0);
        RawSample {
            cpu,
            available_mb,
            pressure,
            swap_mb,
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_proc_stat(text: &str) -> Option<CpuTicks> {
    let vals: Vec<u64> = text
        .lines()
        .find(|l| l.starts_with("cpu "))?
        .split_whitespace()
        .skip(1)
        .take(8)
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    if vals.len() < 4 {
        return None;
    }
    let active = vals[..3]
        .iter()
        .chain(vals.get(5..).unwrap_or(&[]))
        .copied()
        .fold(0u64, u64::saturating_add);
    let idle = vals[3].saturating_add(vals.get(4).copied().unwrap_or(0));
    Some(CpuTicks {
        ticks: [active, 0, idle, 0],
        wrap_u32: false,
    })
}

#[cfg(any(target_os = "linux", test))]
fn parse_proc_meminfo(text: &str) -> Option<(f64, f64, f64)> {
    let (mut total, mut avail, mut free, mut buf, mut cached, mut sw_total, mut sw_free) =
        (None, None, None, 0u64, 0u64, None, None);
    for line in text.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let val = rest.split_whitespace().next().and_then(|s| s.parse().ok());
        match key {
            "MemTotal" => total = val,
            "MemAvailable" => avail = val,
            "MemFree" => free = val,
            "Buffers" => buf = val.unwrap_or(0),
            "Cached" => cached = val.unwrap_or(0),
            "SwapTotal" => sw_total = val,
            "SwapFree" => sw_free = val,
            _ => {}
        }
    }
    let total_kb = total.filter(|&v| v > 0)?;
    let avail_kb = avail.or_else(|| free.map(|f| f.saturating_add(buf).saturating_add(cached)))?;
    let swap_kb = sw_total?.saturating_sub(sw_free?);
    Some((
        total_kb as f64 / 1024.0,
        avail_kb as f64 / 1024.0,
        swap_kb as f64 / 1024.0,
    ))
}

#[cfg(any(target_os = "linux", test))]
fn parse_proc_pressure(text: &str) -> Option<Pressure> {
    let (mut some, mut full) = (None, 0.0);
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(kind) = parts.next() else { continue };
        let avg10 = parts
            .find_map(|tok| tok.strip_prefix("avg10="))
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0);
        match (kind, avg10) {
            ("some", Some(v)) => some = Some(v),
            ("full", Some(v)) => full = v,
            _ => {}
        }
    }
    let some = some?;
    Some(if full >= 5.0 || some >= 25.0 {
        Pressure::Critical
    } else if full >= 1.0 || some >= 10.0 {
        Pressure::Warning
    } else {
        Pressure::Normal
    })
}

#[cfg(any(target_os = "linux", test))]
fn fallback_linux_pressure(total_mb: f64, avail_mb: f64) -> Pressure {
    if !total_mb.is_finite() || total_mb <= 0.0 || !avail_mb.is_finite() || avail_mb < 0.0 {
        return Pressure::Unknown;
    }
    let ratio = avail_mb / total_mb;
    if ratio < 0.08 || avail_mb < 512.0 {
        Pressure::Critical
    } else if ratio < 0.15 || avail_mb < 1024.0 {
        Pressure::Warning
    } else {
        Pressure::Normal
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;

    pub(super) fn read_sample() -> RawSample {
        let cpu = std::fs::read_to_string("/proc/stat")
            .ok()
            .and_then(|s| parse_proc_stat(&s));
        let mem = std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|s| parse_proc_meminfo(&s));
        let psi = std::fs::read_to_string("/proc/pressure/memory")
            .ok()
            .and_then(|s| parse_proc_pressure(&s));
        let (available_mb, swap_mb, pressure) = match mem {
            Some((t, a, s)) => (
                Some(a),
                Some(s),
                psi.unwrap_or_else(|| fallback_linux_pressure(t, a)),
            ),
            None => (None, None, psi.unwrap_or(Pressure::Unknown)),
        };
        RawSample {
            cpu,
            available_mb,
            pressure,
            swap_mb,
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod platform {
    use super::{Pressure, RawSample};

    pub(super) fn read_sample() -> RawSample {
        RawSample {
            cpu: None,
            available_mb: None,
            pressure: Pressure::Unknown,
            swap_mb: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsStr, path::Path};

    struct Harness {
        sampler: Sampler,
        t0: Instant,
        active: u64,
        idle: u64,
    }

    impl Harness {
        fn new() -> Self {
            Self {
                sampler: Sampler::new(false),
                t0: Instant::now(),
                active: 0,
                idle: 0,
            }
        }
        fn ticks(&mut self, a: u64, i: u64) -> CpuTicks {
            self.active += a;
            self.idle += i;
            CpuTicks {
                ticks: [self.active, 0, self.idle, 0],
                wrap_u32: false,
            }
        }
        fn raw(
            &mut self,
            sec: u64,
            cpu: Option<CpuTicks>,
            available_mb: Option<f64>,
            pressure: Pressure,
            swap_mb: Option<f64>,
        ) -> Value {
            let now = self.t0 + Duration::from_secs(sec);
            self.sampler.record(
                now,
                RawSample {
                    cpu,
                    available_mb,
                    pressure,
                    swap_mb,
                },
            );
            self.sampler.status_at(now)
        }
        fn step(&mut self, sec: u64, cpu: u64, avail: f64, pressure: Pressure, swap: f64) -> Value {
            let t = self.ticks(cpu, 100 - cpu);
            self.raw(sec, Some(t), Some(avail), pressure, Some(swap))
        }
        fn ok(&mut self, sec: u64, cpu: u64) -> Value {
            self.step(sec, cpu, 4096.0, Pressure::Normal, 256.0)
        }
        fn at(&self, sec: u64) -> Value {
            self.sampler.status_at(self.t0 + Duration::from_secs(sec))
        }
    }

    #[test]
    fn fails_closed_initial_stale_and_errors() {
        let mut h = Harness::new();
        assert_eq!(
            h.at(0),
            json!({
                "ready": false, "reason": REASON_MEASURING, "cpuPercent": null,
                "availableMb": null, "pressure": "확인 불가", "swapMb": null, "swapDeltaMb": null,
            })
        );
        let first = h.ok(0, 10);
        assert_eq!(
            (&first["ready"], &first["reason"]),
            (&json!(false), &json!(REASON_MEASURING))
        );
        assert!(first["cpuPercent"].is_null() && first["swapDeltaMb"].is_null());
        assert_eq!(
            h.ok(2, 25),
            json!({
                "ready": true, "reason": REASON_READY, "cpuPercent": 25.0,
                "availableMb": 4096.0, "pressure": "정상", "swapMb": 256.0, "swapDeltaMb": 0.0,
            })
        );
        assert_eq!(
            (&h.at(13)["ready"], &h.at(13)["reason"]),
            (&json!(false), &json!(REASON_STALE))
        );
        assert_eq!(h.ok(14, 20)["reason"], REASON_MEASURING);
        assert_eq!(h.ok(16, 20)["ready"], true);

        let same = h.ticks(0, 0);
        let zero = h.raw(18, Some(same), Some(4096.0), Pressure::Normal, Some(256.0));
        assert_eq!(
            (&zero["ready"], &zero["reason"]),
            (&json!(false), &json!(REASON_UNAVAILABLE))
        );
        assert!(zero["cpuPercent"].is_null());

        let next = h.ticks(20, 80);
        let no_ram = h.raw(20, Some(next), None, Pressure::Normal, Some(256.0));
        assert_eq!(no_ram["reason"], REASON_UNAVAILABLE);
        assert!(no_ram["availableMb"].is_null());
        assert_eq!(h.ok(22, 20)["reason"], REASON_COOLDOWN);
        assert_eq!(h.ok(30, 20)["ready"], true);
    }

    #[test]
    fn cpu_smoothing_hysteresis_and_cooldown() {
        let mut h = Harness::new();
        h.ok(0, 0);
        assert_eq!(h.ok(2, 20)["ready"], true);
        let spike = h.ok(4, 100);
        assert_eq!(
            (&spike["ready"], &spike["cpuPercent"]),
            (&json!(true), &json!(52.0))
        );
        h.ok(6, 20);
        for sec in [8, 10] {
            h.ok(sec, 100);
        }
        assert_eq!(h.ok(12, 100)["reason"], "CPU 사용률이 높습니다");
        for sec in [14, 16] {
            assert_eq!(h.ok(sec, 78)["reason"], "CPU 사용률이 높습니다");
        }
        for sec in [18, 24] {
            assert_eq!(h.ok(sec, 10)["reason"], REASON_COOLDOWN);
        }
        assert_eq!(h.ok(26, 10)["ready"], true);
    }

    #[test]
    fn ram_pressure_and_swap_growth() {
        let mut h = Harness::new();
        h.ok(0, 20);
        assert_eq!(h.ok(2, 20)["ready"], true);
        h.step(4, 20, 1000.0, Pressure::Normal, 256.0);
        assert_eq!(
            h.step(6, 20, 1000.0, Pressure::Normal, 256.0)["reason"],
            "가용 메모리가 부족합니다"
        );
        assert_eq!(
            h.step(8, 20, 1900.0, Pressure::Normal, 256.0)["reason"],
            "가용 메모리가 부족합니다"
        );
        assert_eq!(
            h.step(10, 20, 3000.0, Pressure::Normal, 256.0)["reason"],
            REASON_COOLDOWN
        );
        assert_eq!(
            h.step(18, 20, 3000.0, Pressure::Normal, 256.0)["ready"],
            true
        );

        let warn = h.step(20, 20, 4096.0, Pressure::Warning, 256.0);
        assert_eq!(
            (&warn["pressure"], &warn["reason"]),
            (&json!("주의"), &json!("메모리 압력이 높습니다"))
        );
        let crit = h.step(22, 20, 4096.0, Pressure::Critical, 256.0);
        assert_eq!(
            (&crit["pressure"], &crit["reason"]),
            (&json!("위험"), &json!("메모리 압력이 위험 수준입니다"))
        );
        assert_eq!(h.ok(24, 20)["reason"], REASON_COOLDOWN);
        assert_eq!(h.ok(32, 20)["ready"], true);

        let mut sw = Harness::new();
        sw.step(0, 20, 4096.0, Pressure::Normal, 2048.0);
        assert_eq!(
            sw.step(2, 20, 4096.0, Pressure::Normal, 2048.0)["ready"],
            true
        );
        assert_eq!(
            sw.step(4, 20, 4096.0, Pressure::Normal, 2098.0)["swapDeltaMb"],
            50.0
        );
        let trip = sw.step(6, 20, 4096.0, Pressure::Normal, 2198.0);
        assert_eq!(
            (&trip["reason"], &trip["swapDeltaMb"]),
            (
                &json!("스왑 사용량이 빠르게 증가하고 있습니다"),
                &json!(150.0)
            )
        );
        assert_eq!(
            sw.step(14, 20, 4096.0, Pressure::Normal, 2198.0)["reason"],
            "스왑 사용량이 빠르게 증가하고 있습니다"
        );
        let cool = sw.step(18, 20, 4096.0, Pressure::Normal, 2198.0);
        assert_eq!(
            (&cool["reason"], &cool["swapDeltaMb"]),
            (&json!(REASON_COOLDOWN), &json!(0.0))
        );
        assert_eq!(
            sw.step(24, 20, 4096.0, Pressure::Normal, 2198.0)["ready"],
            true
        );
    }

    #[test]
    fn macos_wraparound_and_linux_parsers() {
        let prev = CpuTicks {
            ticks: [(u32::MAX - 9) as u64, 100, (u32::MAX - 29) as u64, 0],
            wrap_u32: true,
        };
        let curr = CpuTicks {
            ticks: [10, 100, 30, 0],
            wrap_u32: true,
        };
        assert_eq!(curr.utilization_since(prev), Some(25.0));

        let ticks =
            parse_proc_stat("cpu  100 10 50 800 40 5 5 0 20 0\ncpu0 50 5 25 400\n").unwrap();
        assert_eq!(
            (ticks.ticks[0], ticks.ticks[2], ticks.wrap_u32),
            (170, 840, false)
        );
        assert!(parse_proc_stat("cpu  100 bad 50 800\n").is_none());

        let mem = "MemTotal: 16777216 kB\nMemAvailable: 6291456 kB\nSwapTotal: 4194304 kB\nSwapFree: 3145728 kB\n";
        assert_eq!(parse_proc_meminfo(mem), Some((16384.0, 6144.0, 1024.0)));
        let legacy = "MemTotal: 8388608 kB\nMemFree: 1048576 kB\nBuffers: 524288 kB\nCached: 524288 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB\n";
        assert_eq!(parse_proc_meminfo(legacy), Some((8192.0, 2048.0, 0.0)));
        assert!(parse_proc_meminfo("MemTotal: 0 kB\n").is_none());

        assert_eq!(
            parse_proc_pressure("some avg10=0.50 total=1\nfull avg10=0.00 total=0\n"),
            Some(Pressure::Normal)
        );
        assert_eq!(
            parse_proc_pressure("some avg10=12.00 total=1\nfull avg10=0.50 total=0\n"),
            Some(Pressure::Warning)
        );
        assert_eq!(
            parse_proc_pressure("some avg10=30.00 total=1\nfull avg10=6.00 total=0\n"),
            Some(Pressure::Critical)
        );
        assert!(parse_proc_pressure("").is_none());
        assert_eq!(fallback_linux_pressure(16384.0, 4096.0), Pressure::Normal);
        assert_eq!(fallback_linux_pressure(16384.0, 1600.0), Pressure::Warning);
        assert_eq!(fallback_linux_pressure(16384.0, 400.0), Pressure::Critical);
        assert_eq!(fallback_linux_pressure(0.0, 100.0), Pressure::Unknown);
    }

    #[test]
    fn test_override_gate() {
        let home = Path::new("/Users/tester");
        let isolated = OsStr::new("/tmp/fixture-home");
        assert!(test_override_allowed(
            Some("ready"),
            Some(isolated),
            Some(home)
        ));
        assert!(!test_override_allowed(Some("ready"), None, Some(home)));
        assert!(!test_override_allowed(
            Some("ready"),
            Some(OsStr::new("")),
            Some(home)
        ));
        assert!(!test_override_allowed(
            Some("ready"),
            Some(OsStr::new("/Users/tester/.ainteractive")),
            Some(home)
        ));
        assert!(!test_override_allowed(
            Some("true"),
            Some(isolated),
            Some(home)
        ));

        let st = Sampler::new(true).status_at(Instant::now());
        assert_eq!(
            (&st["ready"], &st["pressure"]),
            (&json!(true), &json!("정상"))
        );
        assert_eq!(
            (
                &st["cpuPercent"],
                &st["availableMb"],
                &st["swapMb"],
                &st["swapDeltaMb"]
            ),
            (&json!(0.0), &json!(4096.0), &json!(0.0), &json!(0.0))
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_live_read_provides_all_metrics() {
        let mut sampler = Sampler::new(false);
        sampler.sample();
        let first = sampler.status();
        assert_eq!(first["ready"], false);
        assert!(first["cpuPercent"].is_null() && first["swapDeltaMb"].is_null());
        assert!(first["availableMb"].as_f64().is_some_and(|v| v >= 0.0));
        assert!(first["swapMb"].as_f64().is_some_and(|v| v >= 0.0));
        assert!(matches!(
            first["pressure"].as_str(),
            Some("정상" | "주의" | "위험")
        ));

        std::thread::sleep(Duration::from_millis(120));
        sampler.sample();
        let second = sampler.status();
        assert!(second["ready"].is_boolean());
        assert!(
            second["cpuPercent"]
                .as_f64()
                .is_some_and(|v| (0.0..=100.0).contains(&v))
        );
        assert!(second["availableMb"].as_f64().is_some_and(|v| v >= 0.0));
        assert!(second["swapMb"].as_f64().is_some_and(|v| v >= 0.0));
        assert!(second["swapDeltaMb"].as_f64().is_some());
        assert!(matches!(
            second["pressure"].as_str(),
            Some("정상" | "주의" | "위험")
        ));
        assert!(second["reason"].as_str().is_some_and(|s| {
            !s.is_empty() && !matches!(s, REASON_MEASURING | REASON_STALE | REASON_UNAVAILABLE)
        }));
    }
}
