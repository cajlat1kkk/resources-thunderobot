use std::{
    env, fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

const THUNDEROBOT_DIR: &str = "/sys/devices/thunderobot_power";
const THUNDEROBOT_POWER_HELPER: &str = "/usr/local/libexec/thunderobot-power";
const CONFIG_DIR: &str = "/etc/thunderobot-power";
const STATE_FILE: &str = "/etc/thunderobot-power/fan-state.json";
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

fn pwm_to_duty(pwm: u8) -> u8 {
    ((u32::from(pwm) * 100 + 127) / 255) as u8
}

fn read_current_hw_duties() -> (u8, u8) {
    let Some(hwmon) = find_thunderobot_hwmon() else {
        return (35, 30);
    };
    let read_duty = |idx: u8, fallback: u8| -> u8 {
        fs::read_to_string(hwmon.join(format!("pwm{idx}")))
            .ok()
            .and_then(|s| s.trim().parse::<u16>().ok())
            .map(|v| pwm_to_duty(v.min(255) as u8))
            .unwrap_or(fallback)
    };
    (read_duty(1, 35), read_duty(2, 30))
}

fn load_saved_state() -> (String, u8, u8) {
    let (hw_d1, hw_d2) = read_current_hw_duties();
    if let Ok(raw) = fs::read_to_string(STATE_FILE)
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
    {
        let mode = val
            .get("mode")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("curve")
            .to_string();
        let d1 = val
            .get("cpu_duty")
            .and_then(serde_json::Value::as_u64)
            .map(|v| v.min(100) as u8)
            .unwrap_or(hw_d1);
        let d2 = val
            .get("gpu_duty")
            .and_then(serde_json::Value::as_u64)
            .map(|v| v.min(100) as u8)
            .unwrap_or(hw_d2);
        return (mode, d1, d2);
    }
    ("curve".into(), hw_d1, hw_d2)
}

fn save_state(mode: &str, cpu_duty: u8, gpu_duty: u8) -> Result<(), String> {
    fs::create_dir_all(CONFIG_DIR).map_err(|e| format!("failed to create {CONFIG_DIR}: {e}"))?;
    let tmp_path = Path::new(CONFIG_DIR).join(".fan-state.json.tmp");
    let payload = serde_json::json!({
        "mode": mode,
        "cpu_duty": cpu_duty.min(100),
        "gpu_duty": gpu_duty.min(100),
    });
    let serialized = format!("{}\n", serde_json::to_string_pretty(&payload).unwrap());

    let mut file = fs::File::create(&tmp_path)
        .map_err(|e| format!("failed to create {}: {e}", tmp_path.display()))?;
    file.write_all(serialized.as_bytes())
        .map_err(|e| format!("failed to write {}: {e}", tmp_path.display()))?;
    file.set_permissions(fs::Permissions::from_mode(0o644))
        .map_err(|e| format!("failed to chmod {}: {e}", tmp_path.display()))?;
    file.sync_all()
        .map_err(|e| format!("failed to sync {}: {e}", tmp_path.display()))?;
    drop(file);

    fs::rename(&tmp_path, STATE_FILE)
        .map_err(|e| format!("failed to move state file into {STATE_FILE}: {e}"))?;
    Ok(())
}

fn apply_hw_manual(cpu_duty: u8, gpu_duty: u8) -> Result<(), String> {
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

fn apply_hw_auto() -> Result<(), String> {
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

fn ensure_and_reload_fan_service() {
    if Path::new(SYSTEMCTL_BIN).is_file() {
        let _ = Command::new(SYSTEMCTL_BIN)
            .args(["enable", "--now", FAN_SERVICE])
            .status();
        let _ = Command::new(SYSTEMCTL_BIN)
            .args(["kill", "-s", "HUP", FAN_SERVICE])
            .status();
    }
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
    } else {
        let profile_path = Path::new(THUNDEROBOT_DIR).join("profile");
        fs::write(profile_path, format!("{profile}\n"))
            .map_err(|e| format!("failed to write profile sysfs: {e}"))?;
    }

    // Firmware WSAA profile switch resets EC fan control registers to Auto;
    // immediately re-lock manual PWM if manual mode is active.
    let (saved_mode, d1, d2) = load_saved_state();
    if saved_mode == "manual" {
        let _ = apply_hw_manual(d1, d2);
    }
    ensure_and_reload_fan_service();
    Ok(())
}

fn set_fan_mode_curve() -> Result<(), String> {
    let (_, d1, d2) = load_saved_state();
    save_state("curve", d1, d2)?;
    ensure_and_reload_fan_service();
    Ok(())
}

fn set_fan_mode_auto() -> Result<(), String> {
    let (_, d1, d2) = load_saved_state();
    save_state("auto", d1, d2)?;
    apply_hw_auto()?;
    ensure_and_reload_fan_service();
    Ok(())
}

fn set_fan_manual(cpu_duty: u8, gpu_duty: u8) -> Result<(), String> {
    if cpu_duty > 100 || gpu_duty > 100 {
        return Err("duty out of range".into());
    }
    save_state("manual", cpu_duty, gpu_duty)?;
    apply_hw_manual(cpu_duty, gpu_duty)?;
    ensure_and_reload_fan_service();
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
