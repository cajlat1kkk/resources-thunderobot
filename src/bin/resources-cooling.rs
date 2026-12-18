use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const THUNDEROBOT_DIR: &str = "/sys/devices/thunderobot_power";
const THUNDEROBOT_POWER_HELPER: &str = "/usr/local/libexec/thunderobot-power";
const SYSTEMCTL_BIN: &str = "/usr/bin/systemctl";
const FAN_SERVICE: &str = "thunderobot-fan.service";

fn find_thunderobot_hwmon() -> Option<PathBuf> {
    let hwmon_root = Path::new(THUNDEROBOT_DIR).join("hwmon");
    let entries = fs::read_dir(hwmon_root).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with("hwmon") {
            return Some(entry.path());
        }
    }
    None
}

fn duty_to_pwm(duty: u8) -> u8 {
    let clamped = u32::from(duty.min(100));
    ((clamped * 255 + 50) / 100) as u8
}

fn set_profile(profile: &str, save_default: bool) -> Result<(), String> {
    if !matches!(profile, "0" | "1" | "2") {
        return Err("invalid profile".into());
    }

    if Path::new(THUNDEROBOT_POWER_HELPER).is_file() {
        let status = Command::new(THUNDEROBOT_POWER_HELPER)
            .args(["set-current", profile])
            .status()
            .map_err(|e| format!("failed to run thunderobot-power set-current: {e}"))?;
        if !status.success() {
            return Err("thunderobot-power set-current failed".into());
        }
        if save_default {
            let status = Command::new(THUNDEROBOT_POWER_HELPER)
                .args(["set-default", profile])
                .status()
                .map_err(|e| format!("failed to run thunderobot-power set-default: {e}"))?;
            if !status.success() {
                return Err("thunderobot-power set-default failed".into());
            }
        }
        return Ok(());
    }

    let profile_path = Path::new(THUNDEROBOT_DIR).join("profile");
    fs::write(profile_path, format!("{profile}\n"))
        .map_err(|e| format!("failed to write profile sysfs: {e}"))?;
    Ok(())
}

fn stop_fan_service() {
    if Path::new(SYSTEMCTL_BIN).is_file() {
        let _ = Command::new(SYSTEMCTL_BIN)
            .args(["stop", FAN_SERVICE])
            .status();
    }
}

fn set_fan_mode_curve() -> Result<(), String> {
    if !Path::new(SYSTEMCTL_BIN).is_file() {
        return Err("systemctl not found".into());
    }
    let status = Command::new(SYSTEMCTL_BIN)
        .args(["start", FAN_SERVICE])
        .status()
        .map_err(|e| format!("failed to start {FAN_SERVICE}: {e}"))?;
    if !status.success() {
        return Err(format!("systemctl start {FAN_SERVICE} failed"));
    }
    Ok(())
}

fn set_fan_mode_auto() -> Result<(), String> {
    stop_fan_service();
    let hwmon = find_thunderobot_hwmon().ok_or_else(|| "thunderobot hwmon not found".to_string())?;
    for idx in [1, 2] {
        let enable_path = hwmon.join(format!("pwm{idx}_enable"));
        if enable_path.exists() {
            fs::write(&enable_path, "2\n")
                .map_err(|e| format!("failed to write {}: {e}", enable_path.display()))?;
        }
    }
    Ok(())
}

fn set_fan_manual(cpu_duty: u8, gpu_duty: u8) -> Result<(), String> {
    if cpu_duty > 100 || gpu_duty > 100 {
        return Err("duty out of range".into());
    }
    stop_fan_service();
    let hwmon = find_thunderobot_hwmon().ok_or_else(|| "thunderobot hwmon not found".to_string())?;

    for (idx, duty) in [(1, cpu_duty), (2, gpu_duty)] {
        let enable_path = hwmon.join(format!("pwm{idx}_enable"));
        let pwm_path = hwmon.join(format!("pwm{idx}"));
        if enable_path.exists() {
            let _ = fs::write(&enable_path, "1\n");
        }
        let pwm = duty_to_pwm(duty);
        fs::write(&pwm_path, format!("{pwm}\n"))
            .map_err(|e| format!("failed to write {}: {e}", pwm_path.display()))?;
    }
    Ok(())
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("profile") => {
            let profile = args.get(1).ok_or("missing profile code")?;
            let save = args.get(2).is_some_and(|s| s == "save");
            set_profile(profile, save)
        }
        Some("fan-mode") => match args.get(1).map(String::as_str) {
            Some("curve") => set_fan_mode_curve(),
            Some("auto") => set_fan_mode_auto(),
            _ => Err("unknown fan-mode".into()),
        },
        Some("fan-manual") => {
            let d1: u8 = args
                .get(1)
                .ok_or("missing cpu duty")?
                .parse()
                .map_err(|_| "invalid cpu duty")?;
            let d2: u8 = args
                .get(2)
                .ok_or("missing gpu duty")?
                .parse()
                .map_err(|_| "invalid gpu duty")?;
            set_fan_manual(d1, d2)
        }
        _ => Err("unknown command".into()),
    }
}

fn main() {
    if let Err(err) = run() {
        eprintln!("resources-cooling: {err}");
        std::process::exit(1);
    }
}
