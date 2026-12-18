// SPDX-License-Identifier: GPL-2.0
#include <linux/acpi.h>
#include <linux/device.h>
#include <linux/dmi.h>
#include <linux/hwmon.h>
#include <linux/math.h>
#include <linux/minmax.h>
#include <linux/module.h>
#include <linux/mutex.h>
#include <linux/notifier.h>
#include <linux/reboot.h>
#include <linux/unaligned.h>

/* Verified against the NLXB TP122 ACPI table and live ERAM/H2RA probes. */
#define EC_PROFILE        0x95
#define EC_CPU            0x58
#define EC_GPU            0xb7
#define EC_FAN1_CTRL      0x2c
#define EC_FAN2_CTRL      0x2d
#define EC_FAN1_DUTY      0x2e
#define EC_FAN2_DUTY      0x2f
#define EC_FAN_MAX_STATUS 0xc3
#define EC_FAN_AUTO       0xff

static acpi_handle gwmi;
static struct device *power_device;
static struct device *hwmon_device;
static DEFINE_MUTEX(profile_lock);
static DEFINE_MUTEX(fan_lock);

static void restore_fans_auto(void)
{
	mutex_lock(&fan_lock);
	ec_write(EC_FAN1_CTRL, EC_FAN_AUTO);
	ec_write(EC_FAN2_CTRL, EC_FAN_AUTO);
	mutex_unlock(&fan_lock);
}

static int thunderobot_reboot_notify(struct notifier_block *nb,
				     unsigned long action, void *data)
{
	restore_fans_auto();
	return NOTIFY_DONE;
}

static struct notifier_block thunderobot_reboot_nb = {
	.notifier_call = thunderobot_reboot_notify,
};

static int get_profile(u8 *profile)
{
	int ret = ec_read(EC_PROFILE, profile);

	if (ret)
		return ret;
	return *profile <= 2 ? 0 : -ENODATA;
}

static int set_profile(u8 profile)
{
	u8 request[32] = { 0 };
	union acpi_object args[] = {
		{ .integer = { .type = ACPI_TYPE_INTEGER, .value = 0 } },
		{ .buffer = { .type = ACPI_TYPE_BUFFER, .length = sizeof(request),
			      .pointer = request } },
	};
	struct acpi_object_list params = { .count = ARRAY_SIZE(args), .pointer = args };
	u8 actual;
	int ret;

	put_unaligned_le16(0xfb00, request);
	put_unaligned_le16(0x0300, request + 2);
	put_unaligned_le32(profile, request + 4);
	if (ACPI_FAILURE(acpi_evaluate_object(gwmi, "WSAA", &params, NULL)))
		return -EIO;
	ret = get_profile(&actual);
	if (ret)
		return ret;
	return actual == profile ? 0 : -EIO;
}

static ssize_t profile_show(struct device *dev, struct device_attribute *attr, char *buf)
{
	u8 profile;
	int ret = get_profile(&profile);

	return ret ? ret : sysfs_emit(buf, "%u\n", profile);
}

static ssize_t profile_store(struct device *dev, struct device_attribute *attr,
			     const char *buf, size_t count)
{
	u8 requested, previous;
	int ret = kstrtou8(buf, 10, &requested);

	if (ret || requested > 2)
		return -EINVAL;
	mutex_lock(&profile_lock);
	ret = get_profile(&previous);
	if (!ret && previous != requested)
		ret = set_profile(requested);
	mutex_unlock(&profile_lock);
	if (ret)
		return ret;
	dev_info(dev, "verified firmware profile %u -> %u\n", previous, requested);
	return count;
}
static DEVICE_ATTR_RW(profile);

static ssize_t fan_boost_show(struct device *dev, struct device_attribute *attr, char *buf)
{
	u8 val;
	int ret = ec_read(EC_FAN_MAX_STATUS, &val);

	return ret ? ret : sysfs_emit(buf, "%u\n", val & 1);
}
static DEVICE_ATTR_RO(fan_boost);

static int read_fan(int channel, long *value)
{
	/* TP122 uses these fields in its GetHardwareInfo reply to Control Center. */
	static char high_field[][16] = { "\\_SB.FS1H", "\\_SB.FS2H" };
	static char low_field[][16] = { "\\_SB.FS1L", "\\_SB.FS2L" };
	unsigned long long high, low, check;
	int attempt;

	for (attempt = 0; attempt < 3; attempt++) {
		if (ACPI_FAILURE(acpi_evaluate_integer(NULL, high_field[channel], NULL, &high)) ||
		    ACPI_FAILURE(acpi_evaluate_integer(NULL, low_field[channel], NULL, &low)) ||
		    ACPI_FAILURE(acpi_evaluate_integer(NULL, high_field[channel], NULL, &check)))
			return -EIO;
		if (high == check) {
			*value = (high << 8) | low;
			return *value == 0xffff ? -ENODATA : 0;
		}
	}
	return -EAGAIN;
}

static int read_pwm(u32 attr, int channel, long *value)
{
	u8 ctrl_reg = channel ? EC_FAN2_CTRL : EC_FAN1_CTRL;
	u8 duty_reg = channel ? EC_FAN2_DUTY : EC_FAN1_DUTY;
	u8 ctrl, duty;
	int ret;

	mutex_lock(&fan_lock);
	ret = ec_read(ctrl_reg, &ctrl);
	if (ret) {
		mutex_unlock(&fan_lock);
		return ret;
	}
	if (attr == hwmon_pwm_enable) {
		mutex_unlock(&fan_lock);
		if (ctrl == EC_FAN_AUTO) {
			*value = 2;
			return 0;
		}
		if (ctrl <= 100) {
			*value = 1;
			return 0;
		}
		return -ENODATA;
	}
	if (attr == hwmon_pwm_input) {
		if (ctrl == EC_FAN_AUTO) {
			ret = ec_read(duty_reg, &duty);
			mutex_unlock(&fan_lock);
			if (ret)
				return ret;
		} else {
			mutex_unlock(&fan_lock);
			duty = ctrl;
		}
		if (duty > 100)
			duty = 100;
		*value = DIV_ROUND_CLOSEST((long)duty * 255, 100);
		return 0;
	}
	mutex_unlock(&fan_lock);
	return -EOPNOTSUPP;
}

static int write_pwm(u32 attr, int channel, long val)
{
	u8 ctrl_reg = channel ? EC_FAN2_CTRL : EC_FAN1_CTRL;
	u8 duty_reg = channel ? EC_FAN2_DUTY : EC_FAN1_DUTY;
	u8 ctrl, duty, pct;
	int ret;

	mutex_lock(&fan_lock);
	if (attr == hwmon_pwm_enable) {
		if (val == 2) {
			ret = ec_write(ctrl_reg, EC_FAN_AUTO);
		} else if (val == 1) {
			ret = ec_read(ctrl_reg, &ctrl);
			if (!ret && ctrl == EC_FAN_AUTO) {
				ret = ec_read(duty_reg, &duty);
				if (!ret) {
					if (duty > 100)
						duty = 100;
					ret = ec_write(ctrl_reg, duty);
				}
			}
		} else {
			ret = -EINVAL;
		}
		mutex_unlock(&fan_lock);
		return ret;
	}
	if (attr == hwmon_pwm_input) {
		if (val < 0 || val > 255) {
			mutex_unlock(&fan_lock);
			return -EINVAL;
		}
		pct = min_t(long, DIV_ROUND_CLOSEST(val * 100, 255), 100);
		ret = ec_write(ctrl_reg, pct);
		mutex_unlock(&fan_lock);
		return ret;
	}
	mutex_unlock(&fan_lock);
	return -EOPNOTSUPP;
}

static umode_t sensor_visibility(const void *data, enum hwmon_sensor_types type,
				 u32 attr, int channel)
{
	if (type == hwmon_pwm)
		return 0644;
	return 0444;
}

static int read_sensor(struct device *dev, enum hwmon_sensor_types type,
		       u32 attr, int channel, long *value)
{
	u8 temp;
	int ret;

	if (type == hwmon_fan)
		return read_fan(channel, value);
	if (type == hwmon_pwm)
		return read_pwm(attr, channel, value);
	ret = ec_read(channel ? EC_GPU : EC_CPU, &temp);
	if (ret)
		return ret;
	if (!temp || temp > 125)
		return -ENODATA;
	*value = temp * 1000;
	return 0;
}

static int write_sensor(struct device *dev, enum hwmon_sensor_types type,
			u32 attr, int channel, long val)
{
	if (type == hwmon_pwm)
		return write_pwm(attr, channel, val);
	return -EOPNOTSUPP;
}

static const struct hwmon_ops sensor_ops = {
	.is_visible = sensor_visibility,
	.read = read_sensor,
	.write = write_sensor,
};

static const struct hwmon_channel_info * const sensor_channels[] = {
	HWMON_CHANNEL_INFO(fan, HWMON_F_INPUT, HWMON_F_INPUT),
	HWMON_CHANNEL_INFO(temp, HWMON_T_INPUT, HWMON_T_INPUT),
	HWMON_CHANNEL_INFO(pwm,
			   HWMON_PWM_INPUT | HWMON_PWM_ENABLE,
			   HWMON_PWM_INPUT | HWMON_PWM_ENABLE),
	NULL
};

static const struct hwmon_chip_info sensor_chip = {
	.ops = &sensor_ops,
	.info = sensor_channels,
};

static int __init thunderobot_profile_init(void)
{
	int ret;

	if (!dmi_match(DMI_SYS_VENDOR, "THUNDEROBOT") ||
	    !dmi_match(DMI_PRODUCT_NAME, "911XWildHunterG3XD") ||
	    !dmi_match(DMI_BOARD_NAME, "NLXB") || !dmi_match(DMI_BIOS_VERSION, "TP122"))
		return -ENODEV;
	if (ACPI_FAILURE(acpi_get_handle(NULL, "\\_SB.GWMI", &gwmi)))
		return -ENODEV;

	power_device = root_device_register("thunderobot_power");
	if (IS_ERR(power_device))
		return PTR_ERR(power_device);
	ret = device_create_file(power_device, &dev_attr_profile);
	if (ret)
		goto unregister_device;
	ret = device_create_file(power_device, &dev_attr_fan_boost);
	if (ret)
		goto remove_profile;
	hwmon_device = hwmon_device_register_with_info(power_device, "thunderobot",
						      NULL, &sensor_chip, NULL);
	if (IS_ERR(hwmon_device)) {
		ret = PTR_ERR(hwmon_device);
		goto remove_boost;
	}
	register_reboot_notifier(&thunderobot_reboot_nb);
	return 0;

remove_boost:
	device_remove_file(power_device, &dev_attr_fan_boost);
remove_profile:
	device_remove_file(power_device, &dev_attr_profile);
unregister_device:
	root_device_unregister(power_device);
	return ret;
}

static void __exit thunderobot_profile_exit(void)
{
	unregister_reboot_notifier(&thunderobot_reboot_nb);
	restore_fans_auto();
	hwmon_device_unregister(hwmon_device);
	device_remove_file(power_device, &dev_attr_fan_boost);
	device_remove_file(power_device, &dev_attr_profile);
	root_device_unregister(power_device);
}

module_init(thunderobot_profile_init);
module_exit(thunderobot_profile_exit);
MODULE_LICENSE("GPL");
MODULE_DESCRIPTION("Thunderobot NLXB TP122 firmware profiles, sensors, and safe fan PWM control");
