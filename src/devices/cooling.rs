use std::{
    cmp::Ordering,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};
use glob::glob;
use log::{debug, trace, warn};

use crate::{
    config::LIBEXECDIR,
    utils::{
        FLATPAK_APP_PATH, FLATPAK_SPAWN, IS_FLATPAK,
        i18n::{i18n, i18n_f},
        read_parsed,
        units::convert_temperature,
    },
};

const THUNDEROBOT_DIR: &str = "/sys/devices/thunderobot_power";
const THUNDEROBOT_STARTUP_PROFILE: &str = "/etc/thunderobot-power/startup-profile";
const THUNDEROBOT_FAN_STATE: &str = "/etc/thunderobot-power/fan-state.json";
const THUNDEROBOT_FAN_CGROUP_PROCS: &str =
    "/sys/fs/cgroup/system.slice/thunderobot-fan.service/cgroup.procs";
const INTEL_PSTATE_MAX_PERF: &str = "/sys/devices/system/cpu/intel_pstate/max_perf_pct";
const INTEL_PSTATE_NO_TURBO: &str = "/sys/devices/system/cpu/intel_pstate/no_turbo";
const AC_ONLINE_PATH: &str = "/sys/class/power_supply/ADP1/online";
const DGPU_RUNTIME_STATUS_PATH: &str = "/sys/bus/pci/devices/0000:01:00.0/power/runtime_status";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FanRole {
    Cpu,
    Gpu,
    System,
}

#[derive(Debug, Clone)]
pub struct FanReading {
    pub id: String,
    pub chip_name: String,
    pub channel: usize,
    pub role: FanRole,
    pub label: String,
    pub rpm: Option<u32>,
    pub max_rpm: Option<u32>,
    pub pwm_raw: Option<u8>,
    pub duty_percent: Option<u8>,
    pub pwm_enable: Option<u8>,
}

impl FanReading {
    pub fn mode_short_label(
        &self,
        fan_mode: Option<FanControlMode>,
        fan_service_active: bool,
    ) -> Option<String> {
        if self.chip_name == "thunderobot" {
            match fan_mode {
                Some(FanControlMode::Manual) => return Some(i18n("Manual")),
                Some(FanControlMode::QuietCurve) if self.pwm_enable == Some(1) => {
                    return Some(i18n("Curve"));
                }
                Some(FanControlMode::FirmwareAuto) => return Some(i18n("Auto")),
                _ if fan_service_active && self.pwm_enable == Some(1) => {
                    return Some(i18n("Curve"));
                }
                _ => {}
            }
        }
        match self.pwm_enable {
            Some(1) => Some(i18n("Manual")),
            Some(2..) => Some(i18n("Auto")),
            Some(0) => Some(i18n("Max Speed")),
            None => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThunderobotProfile {
    Performance = 0,
    Balanced = 1,
    QuietOffice = 2,
}

impl ThunderobotProfile {
    pub fn from_u8(val: u8) -> Option<Self> {
        match val {
            0 => Some(Self::Performance),
            1 => Some(Self::Balanced),
            2 => Some(Self::QuietOffice),
            _ => None,
        }
    }

    pub fn code(self) -> u8 {
        self as u8
    }

    pub fn combo_index(self) -> u32 {
        match self {
            Self::QuietOffice => 0,
            Self::Balanced => 1,
            Self::Performance => 2,
        }
    }

    pub fn from_combo_index(idx: u32) -> Option<Self> {
        match idx {
            0 => Some(Self::QuietOffice),
            1 => Some(Self::Balanced),
            2 => Some(Self::Performance),
            _ => None,
        }
    }

    pub fn display_name(self) -> String {
        match self {
            Self::QuietOffice => i18n("Quiet / Office"),
            Self::Balanced => i18n("Balanced"),
            Self::Performance => i18n("Performance"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FanControlMode {
    QuietCurve,
    FirmwareAuto,
    Manual,
}

impl FanControlMode {
    pub fn combo_index(self) -> u32 {
        match self {
            Self::QuietCurve => 0,
            Self::FirmwareAuto => 1,
            Self::Manual => 2,
        }
    }

    pub fn from_combo_index(idx: u32) -> Option<Self> {
        match idx {
            0 => Some(Self::QuietCurve),
            1 => Some(Self::FirmwareAuto),
            2 => Some(Self::Manual),
            _ => None,
        }
    }

    pub fn display_name(self) -> String {
        match self {
            Self::QuietCurve => i18n("Quiet Curve (thunderobot-fan)"),
            Self::FirmwareAuto => i18n("Automatic (EC Firmware)"),
            Self::Manual => i18n("Manual (PWM %)"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ThermalItem {
    pub id: String,
    pub label: String,
    pub value_text: String,
    pub celsius: f64,
}

#[derive(Debug, Clone, Default)]
pub struct ThunderobotStatus {
    pub present: bool,
    pub profile: Option<ThunderobotProfile>,
    pub startup_profile: Option<ThunderobotProfile>,
    pub fan_boost: Option<bool>,
    pub fan_service_active: bool,
    pub fan_mode: Option<FanControlMode>,
    pub saved_cpu_duty: Option<u8>,
    pub saved_gpu_duty: Option<u8>,
    pub ec_cpu_temp: Option<f64>,
    pub ec_gpu_temp: Option<f64>,
    pub dgpu_runtime_status: Option<String>,
    pub cpu_max_perf_pct: Option<u8>,
    pub cpu_turbo_enabled: Option<bool>,
    pub ac_online: Option<bool>,
}

#[derive(Debug, Clone, Default)]
pub struct CoolingData {
    pub fans: Vec<FanReading>,
    pub thermals: Vec<ThermalItem>,
    pub thunderobot: ThunderobotStatus,
    pub avg_cpu_freq_hz: Option<f64>,
    pub max_cpu_freq_hz: Option<f64>,
}

#[derive(Debug, Clone, Copy)]
pub enum CoolingAction {
    SetProfile { profile: ThunderobotProfile, save_default: bool },
    SetFanModeCurve,
    SetFanModeAuto,
    SetFanManual { cpu_duty: u8, gpu_duty: u8 },
}

impl CoolingData {
    pub fn has_cooling_hardware() -> bool {
        if Path::new(THUNDEROBOT_DIR).is_dir() {
            return true;
        }
        if let Ok(paths) = glob("/sys/class/hwmon/hwmon*/fan*_input")
            && paths.flatten().next().is_some()
        {
            return true;
        }
        if let Ok(paths) = glob("/sys/class/hwmon/hwmon*/temp*_input")
            && paths.flatten().next().is_some()
        {
            return true;
        }
        false
    }

    pub fn new(cpu_frequencies: Option<&[Option<u64>]>) -> Self {
        trace!("Gathering cooling & sensor data…");

        let fan_service_active = is_fan_service_active();
        let fans = collect_fans();
        let thunderobot = collect_thunderobot_status(&fans, fan_service_active);
        let thermals = collect_thermals(&thunderobot);

        let (avg_cpu_freq_hz, max_cpu_freq_hz) = cpu_frequencies
            .map(summarize_frequencies)
            .unwrap_or_else(read_cpu_frequencies_summary);

        Self {
            fans,
            thermals,
            thunderobot,
            avg_cpu_freq_hz,
            max_cpu_freq_hz,
        }
    }

    pub fn cpu_fan(&self) -> Option<&FanReading> {
        self.fans
            .iter()
            .find(|f| f.role == FanRole::Cpu)
            .or_else(|| self.fans.first())
    }

    pub fn gpu_fan(&self) -> Option<&FanReading> {
        self.fans.iter().find(|f| f.role == FanRole::Gpu)
    }

    pub fn max_rpm(&self) -> Option<u32> {
        self.fans.iter().filter_map(|f| f.rpm).max()
    }

    pub fn max_temp_celsius(&self) -> Option<f64> {
        self.thermals
            .iter()
            .map(|t| t.celsius)
            .max_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal))
    }
}

fn summarize_frequencies(freqs: &[Option<u64>]) -> (Option<f64>, Option<f64>) {
    let mut sum = 0.0;
    let mut count = 0usize;
    let mut max_val = 0u64;
    for f in freqs.iter().flatten() {
        sum += *f as f64;
        count += 1;
        max_val = max_val.max(*f);
    }
    if count == 0 {
        (None, None)
    } else {
        (Some(sum / count as f64), Some(max_val as f64))
    }
}

fn read_cpu_frequencies_summary() -> (Option<f64>, Option<f64>) {
    let mut freqs = Vec::new();
    if let Ok(entries) = glob("/sys/devices/system/cpu/cpu[0-9]*/cpufreq/scaling_cur_freq") {
        for path in entries.flatten() {
            if let Ok(khz) = read_parsed::<u64>(&path) {
                freqs.push(Some(khz * 1000));
            }
        }
    }
    summarize_frequencies(&freqs)
}

fn is_fan_service_active() -> bool {
    std::fs::read_to_string(THUNDEROBOT_FAN_CGROUP_PROCS)
        .is_ok_and(|content| !content.trim().is_empty())
}

fn parse_channel_index(file_name: &str, prefix: &str, suffix: &str) -> Option<usize> {
    file_name
        .strip_prefix(prefix)?
        .strip_suffix(suffix)?
        .parse::<usize>()
        .ok()
}

fn collect_fans() -> Vec<FanReading> {
    let mut hwmons: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(entries) = glob("/sys/class/hwmon/hwmon*") {
        for path in entries.flatten() {
            let chip_name = read_parsed::<String>(path.join("name"))
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| "hwmon".to_string());
            hwmons.push((chip_name, path));
        }
    }

    // Prioritize `thunderobot` first so CPU Fan and GPU Fan always appear in consistent order.
    hwmons.sort_by(|(name_a, path_a), (name_b, path_b)| {
        let prio_a = usize::from(name_a != "thunderobot");
        let prio_b = usize::from(name_b != "thunderobot");
        prio_a.cmp(&prio_b).then_with(|| path_a.cmp(path_b))
    });

    let mut fans = Vec::new();

    for (chip_name, hwmon_path) in hwmons {
        let pattern = format!("{}/fan*_input", hwmon_path.to_string_lossy());
        let Ok(inputs) = glob(&pattern) else {
            continue;
        };

        let mut channels: Vec<(usize, PathBuf)> = inputs
            .flatten()
            .filter_map(|p| {
                let fname = p.file_name()?.to_str()?;
                let idx = parse_channel_index(fname, "fan", "_input")?;
                Some((idx, p))
            })
            .collect();
        channels.sort_by_key(|(idx, _)| *idx);

        for (idx, input_path) in channels {
            let raw_label = read_parsed::<String>(hwmon_path.join(format!("fan{idx}_label")))
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());

            let role = if chip_name == "thunderobot" {
                match idx {
                    1 => FanRole::Cpu,
                    2 => FanRole::Gpu,
                    _ => FanRole::System,
                }
            } else if let Some(lbl) = raw_label.as_deref() {
                let lower = lbl.to_ascii_lowercase();
                if lower.contains("cpu") {
                    FanRole::Cpu
                } else if lower.contains("gpu") || lower.contains("video") {
                    FanRole::Gpu
                } else {
                    FanRole::System
                }
            } else if matches!(chip_name.as_str(), "amdgpu" | "nouveau" | "xe") {
                FanRole::Gpu
            } else {
                FanRole::System
            };

            let label = if let Some(lbl) = raw_label {
                lbl
            } else if chip_name == "thunderobot" {
                match idx {
                    1 => i18n("CPU Fan"),
                    2 => i18n("GPU Fan"),
                    _ => i18n_f("Fan {}", &[&idx.to_string()]),
                }
            } else {
                format!("{} · {}", chip_name, i18n_f("Fan {}", &[&idx.to_string()]))
            };

            let rpm = read_parsed::<i64>(&input_path)
                .ok()
                .filter(|&v| (0..65_535).contains(&v))
                .map(|v| v as u32);

            let max_rpm = read_parsed::<u32>(hwmon_path.join(format!("fan{idx}_max")))
                .ok()
                .filter(|&v| v > 0 && v < 65_535);

            let pwm_raw = read_parsed::<u16>(hwmon_path.join(format!("pwm{idx}")))
                .ok()
                .map(|v| v.min(255) as u8);

            let duty_percent = pwm_raw.map(|pwm| ((u32::from(pwm) * 100 + 127) / 255) as u8);

            let pwm_enable = read_parsed::<u8>(hwmon_path.join(format!("pwm{idx}_enable"))).ok();

            fans.push(FanReading {
                id: format!("{chip_name}-fan{idx}"),
                chip_name: chip_name.clone(),
                channel: idx,
                role,
                label,
                rpm,
                max_rpm,
                pwm_raw,
                duty_percent,
                pwm_enable,
            });
        }
    }

    fans
}

fn read_valid_temp_celsius(path: &Path) -> Option<f64> {
    read_parsed::<f64>(path)
        .ok()
        .map(|milli| milli / 1000.0)
        .filter(|&c| (1.0..=130.0).contains(&c))
}

fn collect_thunderobot_status(fans: &[FanReading], fan_service_active: bool) -> ThunderobotStatus {
    let dir = Path::new(THUNDEROBOT_DIR);
    let present = dir.is_dir();

    let profile = present
        .then(|| read_parsed::<u8>(dir.join("profile")).ok())
        .flatten()
        .and_then(ThunderobotProfile::from_u8);

    let startup_profile = std::fs::read_to_string(THUNDEROBOT_STARTUP_PROFILE)
        .ok()
        .and_then(|s| s.trim().parse::<u8>().ok())
        .and_then(ThunderobotProfile::from_u8);

    let fan_boost = present
        .then(|| read_parsed::<u8>(dir.join("fan_boost")).ok())
        .flatten()
        .map(|v| (v & 1) != 0);

    let mut ec_cpu_temp = None;
    let mut ec_gpu_temp = None;
    if present
        && let Ok(mut entries) = glob(&format!("{THUNDEROBOT_DIR}/hwmon/hwmon*"))
        && let Some(Ok(hwmon)) = entries.next()
    {
        ec_cpu_temp = read_valid_temp_celsius(&hwmon.join("temp1_input"));
        ec_gpu_temp = read_valid_temp_celsius(&hwmon.join("temp2_input"));
    }

    let mut saved_mode: Option<FanControlMode> = None;
    let mut saved_cpu_duty: Option<u8> = None;
    let mut saved_gpu_duty: Option<u8> = None;

    if let Ok(raw) = std::fs::read_to_string(THUNDEROBOT_FAN_STATE)
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
    {
        saved_mode = match val.get("mode").and_then(serde_json::Value::as_str) {
            Some("manual") => Some(FanControlMode::Manual),
            Some("auto") => Some(FanControlMode::FirmwareAuto),
            Some("curve") => Some(FanControlMode::QuietCurve),
            _ => None,
        };
        saved_cpu_duty = val
            .get("cpu_duty")
            .and_then(serde_json::Value::as_u64)
            .map(|v| v.min(100) as u8);
        saved_gpu_duty = val
            .get("gpu_duty")
            .and_then(serde_json::Value::as_u64)
            .map(|v| v.min(100) as u8);
    }

    let fan_mode = if present {
        saved_mode.or_else(|| {
            if fan_service_active {
                Some(FanControlMode::QuietCurve)
            } else if fans
                .iter()
                .filter(|f| f.chip_name == "thunderobot")
                .any(|f| f.pwm_enable == Some(1))
            {
                Some(FanControlMode::Manual)
            } else {
                Some(FanControlMode::FirmwareAuto)
            }
        })
    } else {
        None
    };

    let dgpu_runtime_status = std::fs::read_to_string(DGPU_RUNTIME_STATUS_PATH)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let cpu_max_perf_pct = read_parsed::<u8>(INTEL_PSTATE_MAX_PERF).ok();
    let cpu_turbo_enabled = read_parsed::<u8>(INTEL_PSTATE_NO_TURBO)
        .ok()
        .map(|v| v == 0);
    let ac_online = read_parsed::<u8>(AC_ONLINE_PATH).ok().map(|v| v != 0);

    ThunderobotStatus {
        present,
        profile,
        startup_profile,
        fan_boost,
        fan_service_active,
        fan_mode,
        saved_cpu_duty,
        saved_gpu_duty,
        ec_cpu_temp,
        ec_gpu_temp,
        dgpu_runtime_status,
        cpu_max_perf_pct,
        cpu_turbo_enabled,
        ac_online,
    }
}

fn collect_thermals(tb: &ThunderobotStatus) -> Vec<ThermalItem> {
    let mut items = Vec::new();

    if let Some(cpu_ec) = tb.ec_cpu_temp {
        items.push(ThermalItem {
            id: "ec-cpu".into(),
            label: i18n("CPU (EC Controller)"),
            value_text: convert_temperature(cpu_ec),
            celsius: cpu_ec,
        });
    }

    if let Some(gpu_ec) = tb.ec_gpu_temp {
        items.push(ThermalItem {
            id: "ec-gpu".into(),
            label: i18n("GPU (EC Controller)"),
            value_text: convert_temperature(gpu_ec),
            celsius: gpu_ec,
        });
    }

    // Collect hwmon sensors (coretemp/k10temp, nvme, iwlwifi, etc.)
    if let Ok(entries) = glob("/sys/class/hwmon/hwmon*") {
        let mut hwmons: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter_map(|p| {
                let name = read_parsed::<String>(p.join("name")).ok()?.trim().to_string();
                Some((name, p))
            })
            .collect();
        hwmons.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        for (chip, path) in hwmons {
            if chip == "thunderobot" || chip == "acpitz" {
                continue;
            }

            if matches!(chip.as_str(), "coretemp" | "k10temp" | "zenpower") {
                let mut pkg_temp: Option<f64> = None;
                let mut core_min: Option<f64> = None;
                let mut core_max: Option<f64> = None;

                if let Ok(inputs) = glob(&format!("{}/temp*_input", path.to_string_lossy())) {
                    for input in inputs.flatten() {
                        let Some(temp) = read_valid_temp_celsius(&input) else {
                            continue;
                        };
                        let label_path = input.with_file_name(
                            input
                                .file_name()
                                .unwrap()
                                .to_string_lossy()
                                .replace("_input", "_label"),
                        );
                        let label = read_parsed::<String>(&label_path)
                            .unwrap_or_default()
                            .to_ascii_lowercase();
                        if label.contains("package") || label.contains("tctl") || label.contains("tdie") {
                            pkg_temp = Some(temp);
                        } else if label.contains("core") {
                            core_min = Some(core_min.map_or(temp, |m| m.min(temp)));
                            core_max = Some(core_max.map_or(temp, |m| m.max(temp)));
                        } else if pkg_temp.is_none() {
                            pkg_temp = Some(temp);
                        }
                    }
                }

                if let Some(pkg) = pkg_temp.or(core_max) {
                    let value_text = if let (Some(cmin), Some(cmax)) = (core_min, core_max) {
                        format!(
                            "{} ({}: {} – {})",
                            convert_temperature(pkg),
                            i18n("cores"),
                            convert_temperature(cmin),
                            convert_temperature(cmax),
                        )
                    } else {
                        convert_temperature(pkg)
                    };
                    items.push(ThermalItem {
                        id: format!("{chip}-pkg"),
                        label: i18n("CPU Package & Cores"),
                        value_text,
                        celsius: pkg,
                    });
                }
                continue;
            }

            if chip == "nvme" {
                let comp = read_valid_temp_celsius(&path.join("temp1_input"));
                let s1 = read_valid_temp_celsius(&path.join("temp2_input"));
                let s2 = read_valid_temp_celsius(&path.join("temp3_input"));

                if let Some(main_temp) = comp.or(s1) {
                    let mut text = convert_temperature(main_temp);
                    if let Some(ctrl) = s2.filter(|&t| (t - main_temp).abs() >= 1.0) {
                        text = format!(
                            "{} ({}: {})",
                            text,
                            i18n("controller"),
                            convert_temperature(ctrl)
                        );
                    }
                    items.push(ThermalItem {
                        id: format!("nvme-{}", path.file_name().unwrap().to_string_lossy()),
                        label: i18n("NVMe Drive"),
                        value_text: text,
                        celsius: main_temp.max(s2.unwrap_or(main_temp)),
                    });
                }
                continue;
            }

            if chip.starts_with("iwlwifi") || chip.starts_with("mt79") || chip.starts_with("ath") {
                if let Some(temp) = read_valid_temp_celsius(&path.join("temp1_input")) {
                    items.push(ThermalItem {
                        id: chip.clone(),
                        label: i18n("Wi-Fi Adapter"),
                        value_text: convert_temperature(temp),
                        celsius: temp,
                    });
                }
                continue;
            }

            // Generic additional hwmon temperatures
            if let Ok(inputs) = glob(&format!("{}/temp*_input", path.to_string_lossy())) {
                for input in inputs.flatten() {
                    let Some(temp) = read_valid_temp_celsius(&input) else {
                        continue;
                    };
                    let fname = input.file_name().unwrap().to_string_lossy();
                    let label_path = input.with_file_name(fname.replace("_input", "_label"));
                    let sublabel = read_parsed::<String>(&label_path)
                        .ok()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                    let display = match sublabel {
                        Some(sub) => format!("{chip} · {sub}"),
                        None => chip.clone(),
                    };
                    items.push(ThermalItem {
                        id: format!("{chip}-{fname}"),
                        label: display,
                        value_text: convert_temperature(temp),
                        celsius: temp,
                    });
                }
            }
        }
    }

    // Collect board sensors SEN1..SEN9 from /sys/class/thermal if present
    let mut board_temps: Vec<(String, f64)> = Vec::new();
    if let Ok(zones) = glob("/sys/class/thermal/thermal_zone*") {
        for zone in zones.flatten() {
            let Ok(ztype) = read_parsed::<String>(zone.join("type")) else {
                continue;
            };
            let ztype = ztype.trim();
            if ztype.starts_with("SEN")
                && let Some(temp) = read_valid_temp_celsius(&zone.join("temp"))
            {
                board_temps.push((ztype.to_string(), temp));
            }
        }
    }
    board_temps.sort_by(|a, b| a.0.cmp(&b.0));
    if !board_temps.is_empty() {
        let max_board = board_temps
            .iter()
            .map(|(_, t)| *t)
            .fold(0.0_f64, f64::max);
        let joined = board_temps
            .iter()
            .map(|(name, t)| format!("{name}: {}", convert_temperature(*t)))
            .collect::<Vec<_>>()
            .join(" · ");
        items.push(ThermalItem {
            id: "board-sen".into(),
            label: i18n("Motherboard Zones"),
            value_text: joined,
            celsius: max_board,
        });
    }

    items
}

fn run_privileged_helper<S: AsRef<OsStr>, I: IntoIterator<Item = S>>(args: I) -> Result<()> {
    let helper_path = if *IS_FLATPAK {
        format!(
            "{}/libexec/resources/resources-cooling",
            FLATPAK_APP_PATH.as_str()
        )
    } else {
        format!("{LIBEXECDIR}/resources-cooling")
    };

    let args: Vec<OsString> = args.into_iter().map(|s| s.as_ref().to_os_string()).collect();

    let status_code = if *IS_FLATPAK {
        Command::new(FLATPAK_SPAWN)
            .args(["--host", "pkexec", "--disable-internal-agent"])
            .arg(&helper_path)
            .args(&args)
            .output()
            .context("failed to run flatpak-spawn pkexec")?
            .status
            .code()
            .unwrap_or(1)
    } else if unsafe { libc::geteuid() } == 0 {
        Command::new(&helper_path)
            .args(&args)
            .output()
            .context("failed to run resources-cooling")?
            .status
            .code()
            .unwrap_or(1)
    } else {
        debug!(
            "Executing pkexec --disable-internal-agent {helper_path} {:?}",
            args
        );
        Command::new("pkexec")
            .arg("--disable-internal-agent")
            .arg(&helper_path)
            .args(&args)
            .output()
            .context("failed to invoke pkexec for resources-cooling")?
            .status
            .code()
            .unwrap_or(1)
    };

    if status_code == 0 {
        Ok(())
    } else {
        warn!("resources-cooling exited with code {status_code}");
        bail!("resources-cooling exited with status {status_code}")
    }
}

pub fn execute_cooling_action(action: CoolingAction) -> Result<()> {
    match action {
        CoolingAction::SetProfile {
            profile,
            save_default,
        } => {
            let code = profile.code().to_string();
            if save_default {
                run_privileged_helper(["profile", code.as_str(), "save"])
            } else {
                run_privileged_helper(["profile", code.as_str()])
            }
        }
        CoolingAction::SetFanModeCurve => run_privileged_helper(["fan-mode", "curve"]),
        CoolingAction::SetFanModeAuto => run_privileged_helper(["fan-mode", "auto"]),
        CoolingAction::SetFanManual { cpu_duty, gpu_duty } => {
            let d1 = cpu_duty.min(100).to_string();
            let d2 = gpu_duty.min(100).to_string();
            run_privileged_helper(["fan-manual", d1.as_str(), d2.as_str()])
        }
    }
}
