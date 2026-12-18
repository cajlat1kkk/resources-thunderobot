use std::{fmt::Write, time::Duration};

use adw::{Toast, prelude::*, subclass::prelude::*};
use gtk::glib::{self, MainContext, clone};
use log::trace;

use crate::{
    config::DEVLOPMENT_BUILD,
    devices::cooling::{
        CoolingAction, CoolingData, FanControlMode, ThunderobotProfile, execute_cooling_action,
    },
    ui::widgets::{graph_box::ResGraphBox, stack_sidebar_item::UsageLabels},
    utils::{
        i18n::{i18n, i18n_f},
        units::{convert_frequency, convert_rpm, convert_temperature},
    },
};

pub const TAB_ID: &str = "cooling";

mod imp {
    use std::{
        cell::{Cell, RefCell},
        collections::HashMap,
    };

    use gtk::{
        CompositeTemplate,
        gio::{Icon, ThemedIcon},
        glib::{ParamSpec, Properties, Value},
    };

    use crate::ui::{
        pages::COOLING_PRIMARY_ORD,
        widgets::{graph_box::ResGraphBox, stack_sidebar_item::UsageLabels},
    };

    use super::*;

    #[derive(CompositeTemplate, Properties)]
    #[template(resource = "/org/gnome/Resources/ui/pages/cooling.ui")]
    #[properties(wrapper_type = super::ResCooling)]
    pub struct ResCooling {
        #[template_child]
        pub toast_overlay: TemplateChild<adw::ToastOverlay>,
        #[template_child]
        pub fans_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub control_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub profile_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub save_startup_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub fan_mode_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub manual_cpu_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub manual_cpu_scale: TemplateChild<gtk::Scale>,
        #[template_child]
        pub manual_gpu_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub manual_gpu_scale: TemplateChild<gtk::Scale>,
        #[template_child]
        pub apply_manual_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub apply_manual_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub platform_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub fan_boost_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub cpu_limit_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub dgpu_state_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub thermals_group: TemplateChild<adw::PreferencesGroup>,

        pub fan_boxes: RefCell<HashMap<String, ResGraphBox>>,
        pub no_fans_row: RefCell<Option<adw::ActionRow>>,
        pub thermal_rows: RefCell<HashMap<String, adw::ActionRow>>,

        pub updating_controls: Cell<bool>,
        pub action_in_flight: Cell<bool>,
        pub queued_action: RefCell<Option<(CoolingAction, Option<String>)>>,
        pub manual_debounce_seq: Cell<u64>,
        pub manual_debounce_pending: Cell<bool>,
        pub sliders_initialized: Cell<bool>,

        #[property(get)]
        uses_meter: Cell<bool>,

        #[property(get)]
        main_graph_color: glib::Bytes,

        #[property(get)]
        icon: RefCell<Icon>,

        #[property(get, set)]
        usage: Cell<f64>,

        #[property(get = Self::tab_name, set = Self::set_tab_name, type = glib::GString)]
        tab_name: Cell<glib::GString>,

        #[property(get = Self::tab_detail_string, set = Self::set_tab_detail_string, type = glib::GString)]
        tab_detail_string: Cell<glib::GString>,

        #[property(get, set, type = UsageLabels)]
        tab_usage_labels: RefCell<UsageLabels>,

        #[property(get = Self::tab_id, type = glib::GString)]
        tab_id: Cell<glib::GString>,

        #[property(get)]
        graph_locked_max_y: Cell<bool>,

        #[property(get)]
        primary_ord: Cell<u32>,

        #[property(get)]
        secondary_ord: Cell<u32>,
    }

    impl ResCooling {
        gstring_getter_setter!(tab_name, tab_detail_string, tab_id);
    }

    impl Default for ResCooling {
        fn default() -> Self {
            Self {
                toast_overlay: Default::default(),
                fans_group: Default::default(),
                control_group: Default::default(),
                profile_row: Default::default(),
                save_startup_row: Default::default(),
                fan_mode_row: Default::default(),
                manual_cpu_row: Default::default(),
                manual_cpu_scale: Default::default(),
                manual_gpu_row: Default::default(),
                manual_gpu_scale: Default::default(),
                apply_manual_row: Default::default(),
                apply_manual_button: Default::default(),
                platform_group: Default::default(),
                fan_boost_row: Default::default(),
                cpu_limit_row: Default::default(),
                dgpu_state_row: Default::default(),
                thermals_group: Default::default(),
                fan_boxes: Default::default(),
                no_fans_row: Default::default(),
                thermal_rows: Default::default(),
                updating_controls: Cell::new(false),
                action_in_flight: Cell::new(false),
                queued_action: RefCell::new(None),
                manual_debounce_seq: Cell::new(0),
                manual_debounce_pending: Cell::new(false),
                sliders_initialized: Cell::new(false),
                uses_meter: Cell::new(true),
                main_graph_color: glib::Bytes::from_static(&super::ResCooling::MAIN_GRAPH_COLOR),
                icon: RefCell::new(ThemedIcon::new("fan-symbolic").into()),
                usage: Default::default(),
                tab_name: Cell::new(glib::GString::from(i18n("Cooling"))),
                tab_detail_string: Cell::new(glib::GString::new()),
                tab_usage_labels: Default::default(),
                tab_id: Cell::new(glib::GString::from(TAB_ID)),
                graph_locked_max_y: Cell::new(false),
                primary_ord: Cell::new(COOLING_PRIMARY_ORD),
                secondary_ord: Default::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ResCooling {
        const NAME: &'static str = "ResCooling";
        type Type = super::ResCooling;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            Self::bind_template(klass);
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for ResCooling {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();

            if DEVLOPMENT_BUILD {
                obj.add_css_class("devel");
            }
        }

        fn properties() -> &'static [ParamSpec] {
            Self::derived_properties()
        }

        fn set_property(&self, id: usize, value: &Value, pspec: &ParamSpec) {
            self.derived_set_property(id, value, pspec);
        }

        fn property(&self, id: usize, pspec: &ParamSpec) -> Value {
            self.derived_property(id, pspec)
        }
    }

    impl WidgetImpl for ResCooling {}
    impl BinImpl for ResCooling {}
}

glib::wrapper! {
    pub struct ResCooling(ObjectSubclass<imp::ResCooling>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Buildable, gtk::ConstraintTarget, gtk::Accessible;
}

impl Default for ResCooling {
    fn default() -> Self {
        Self::new()
    }
}

impl ResCooling {
    const MAIN_GRAPH_COLOR: [u8; 3] = [0x21, 0x90, 0xa4];
    const SECONDARY_FAN_COLOR: [u8; 3] = [0x1c, 0x71, 0xd8];
    const TERTIARY_FAN_COLOR: [u8; 3] = [0x26, 0xa2, 0x69];

    pub fn new() -> Self {
        trace!("Creating ResCooling GObject…");
        glib::Object::new::<Self>()
    }

    pub fn init(&self, initial: &CoolingData) {
        self.setup_widgets(initial);
        self.setup_signals();
        self.refresh_page(initial);
    }

    fn current_slider_duties(&self) -> (u8, u8) {
        let imp = self.imp();
        let cpu_duty = imp.manual_cpu_scale.value().round().clamp(0.0, 100.0) as u8;
        let gpu_duty = imp.manual_gpu_scale.value().round().clamp(0.0, 100.0) as u8;
        (cpu_duty, gpu_duty)
    }

    fn setup_widgets(&self, initial: &CoolingData) {
        let imp = self.imp();

        let profiles_model = gtk::StringList::new(&[
            &i18n("Quiet / Office (40% CPU Cap)"),
            &i18n("Balanced"),
            &i18n("Performance"),
        ]);
        imp.profile_row.set_model(Some(&profiles_model));

        let fan_modes_model = gtk::StringList::new(&[
            &FanControlMode::QuietCurve.display_name(),
            &FanControlMode::FirmwareAuto.display_name(),
            &FanControlMode::Manual.display_name(),
        ]);
        imp.fan_mode_row.set_model(Some(&fan_modes_model));

        imp.manual_cpu_scale
            .set_format_value_func(|_, val| format!("{} %", val.round() as i32));
        imp.manual_gpu_scale
            .set_format_value_func(|_, val| format!("{} %", val.round() as i32));

        imp.updating_controls.set(true);
        let save_startup = initial
            .thunderobot
            .startup_profile
            .is_some_and(|sp| Some(sp) == initial.thunderobot.profile);
        imp.save_startup_row
            .set_active(save_startup || initial.thunderobot.startup_profile.is_some());
        if let Some(p) = initial.thunderobot.profile {
            imp.profile_row.set_selected(p.combo_index());
        }
        if let Some(cpu_duty) = initial
            .thunderobot
            .saved_cpu_duty
            .or_else(|| initial.cpu_fan().and_then(|f| f.duty_percent))
        {
            imp.manual_cpu_scale.set_value(f64::from(cpu_duty));
            imp.sliders_initialized.set(true);
        }
        if let Some(gpu_duty) = initial
            .thunderobot
            .saved_gpu_duty
            .or_else(|| initial.gpu_fan().and_then(|f| f.duty_percent))
        {
            imp.manual_gpu_scale.set_value(f64::from(gpu_duty));
            imp.sliders_initialized.set(true);
        }
        if let Some(mode) = initial.thunderobot.fan_mode {
            imp.fan_mode_row.set_selected(mode.combo_index());
            self.set_manual_rows_visible(mode == FanControlMode::Manual);
        } else {
            self.set_manual_rows_visible(false);
        }
        imp.updating_controls.set(false);

        if initial.thunderobot.present {
            imp.set_tab_detail_string("Thunderobot");
        }
    }

    fn set_manual_rows_visible(&self, visible: bool) {
        let imp = self.imp();
        imp.manual_cpu_row.set_visible(visible);
        imp.manual_gpu_row.set_visible(visible);
        imp.apply_manual_row.set_visible(visible);
    }

    fn schedule_manual_autosave(&self) {
        let imp = self.imp();
        if imp.updating_controls.get() {
            return;
        }
        if FanControlMode::from_combo_index(imp.fan_mode_row.selected())
            != Some(FanControlMode::Manual)
        {
            return;
        }
        let next_seq = imp.manual_debounce_seq.get().wrapping_add(1);
        imp.manual_debounce_seq.set(next_seq);
        imp.manual_debounce_pending.set(true);

        glib::timeout_add_local_once(
            Duration::from_millis(400),
            clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    let imp = this.imp();
                    if imp.manual_debounce_seq.get() != next_seq {
                        return;
                    }
                    imp.manual_debounce_pending.set(false);
                    if FanControlMode::from_combo_index(imp.fan_mode_row.selected())
                        == Some(FanControlMode::Manual)
                    {
                        let (cpu_duty, gpu_duty) = this.current_slider_duties();
                        this.dispatch_action(
                            CoolingAction::SetFanManual { cpu_duty, gpu_duty },
                            None,
                        );
                    }
                }
            ),
        );
    }

    fn cancel_manual_autosave(&self) {
        let imp = self.imp();
        imp.manual_debounce_seq
            .set(imp.manual_debounce_seq.get().wrapping_add(1));
        imp.manual_debounce_pending.set(false);
    }

    fn setup_signals(&self) {
        let imp = self.imp();

        imp.profile_row.connect_selected_notify(clone!(
            #[weak(rename_to = this)]
            self,
            move |combo| {
                let imp = this.imp();
                if imp.updating_controls.get() {
                    return;
                }
                if let Some(profile) = ThunderobotProfile::from_combo_index(combo.selected()) {
                    let save_default = imp.save_startup_row.is_active();
                    let label = profile.display_name();
                    this.dispatch_action(
                        CoolingAction::SetProfile {
                            profile,
                            save_default,
                        },
                        Some(i18n_f("Power profile set to {}", &[&label])),
                    );
                }
            }
        ));

        imp.save_startup_row.connect_active_notify(clone!(
            #[weak(rename_to = this)]
            self,
            move |switch| {
                let imp = this.imp();
                if imp.updating_controls.get() || !switch.is_active() {
                    return;
                }
                if let Some(profile) =
                    ThunderobotProfile::from_combo_index(imp.profile_row.selected())
                {
                    let label = profile.display_name();
                    this.dispatch_action(
                        CoolingAction::SetProfile {
                            profile,
                            save_default: true,
                        },
                        Some(i18n_f("Startup power profile saved: {}", &[&label])),
                    );
                }
            }
        ));

        imp.fan_mode_row.connect_selected_notify(clone!(
            #[weak(rename_to = this)]
            self,
            move |combo| {
                let imp = this.imp();
                if imp.updating_controls.get() {
                    return;
                }
                let Some(mode) = FanControlMode::from_combo_index(combo.selected()) else {
                    return;
                };
                this.cancel_manual_autosave();
                match mode {
                    FanControlMode::QuietCurve => {
                        this.set_manual_rows_visible(false);
                        this.dispatch_action(
                            CoolingAction::SetFanModeCurve,
                            Some(i18n("Switched fans to quiet thermal curve")),
                        );
                    }
                    FanControlMode::FirmwareAuto => {
                        this.set_manual_rows_visible(false);
                        this.dispatch_action(
                            CoolingAction::SetFanModeAuto,
                            Some(i18n("Switched fans to EC firmware automatic mode")),
                        );
                    }
                    FanControlMode::Manual => {
                        this.set_manual_rows_visible(true);
                        let (cpu_duty, gpu_duty) = this.current_slider_duties();
                        let msg = i18n_f(
                            "Manual fan PWM saved: CPU {} %, GPU {} %",
                            &[&cpu_duty.to_string(), &gpu_duty.to_string()],
                        );
                        this.dispatch_action(
                            CoolingAction::SetFanManual { cpu_duty, gpu_duty },
                            Some(msg),
                        );
                    }
                }
            }
        ));

        imp.manual_cpu_scale.connect_value_changed(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.schedule_manual_autosave();
            }
        ));

        imp.manual_gpu_scale.connect_value_changed(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.schedule_manual_autosave();
            }
        ));

        imp.apply_manual_button.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.cancel_manual_autosave();
                let (cpu_duty, gpu_duty) = this.current_slider_duties();
                let msg = i18n_f(
                    "Manual fan PWM saved: CPU {} %, GPU {} %",
                    &[&cpu_duty.to_string(), &gpu_duty.to_string()],
                );
                this.dispatch_action(
                    CoolingAction::SetFanManual { cpu_duty, gpu_duty },
                    Some(msg),
                );
            }
        ));
    }

    fn dispatch_action(&self, action: CoolingAction, success_message: Option<String>) {
        let imp = self.imp();
        if imp.action_in_flight.get() {
            *imp.queued_action.borrow_mut() = Some((action, success_message));
            return;
        }
        imp.action_in_flight.set(true);

        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let res = execute_cooling_action(action);
            let _ = tx.send_blocking(res);
        });

        MainContext::default().spawn_local(clone!(
            #[weak(rename_to = this)]
            self,
            async move {
                if let Ok(result) = rx.recv().await {
                    let imp = this.imp();
                    imp.action_in_flight.set(false);
                    match result {
                        Ok(()) => {
                            if let Some(msg) = success_message {
                                imp.toast_overlay.add_toast(Toast::new(&msg));
                            }
                        }
                        Err(err) => {
                            let msg = i18n_f(
                                "Failed to apply cooling setting: {}",
                                &[&err.to_string()],
                            );
                            imp.toast_overlay.add_toast(Toast::new(&msg));
                        }
                    }
                    let next = imp.queued_action.borrow_mut().take();
                    if let Some((next_action, next_msg)) = next {
                        this.dispatch_action(next_action, next_msg);
                    }
                }
            }
        ));
    }

    pub fn refresh_page(&self, data: &CoolingData) {
        trace!("Refreshing ResCooling…");
        let imp = self.imp();

        // 1. Update fan graph boxes
        if data.fans.is_empty() {
            let mut no_fans = imp.no_fans_row.borrow_mut();
            if no_fans.is_none() {
                let row = adw::ActionRow::builder()
                    .title(i18n("No hardware fan tachometers detected"))
                    .build();
                imp.fans_group.add(&row);
                *no_fans = Some(row);
            }
        } else {
            if let Some(row) = imp.no_fans_row.borrow_mut().take() {
                imp.fans_group.remove(&row);
            }

            let mut fan_boxes = imp.fan_boxes.borrow_mut();
            for (idx, fan) in data.fans.iter().enumerate() {
                let graph_box = fan_boxes.entry(fan.id.clone()).or_insert_with(|| {
                    let gb = ResGraphBox::new();
                    gb.set_title_label(&fan.label);
                    let color = match idx {
                        0 => Self::MAIN_GRAPH_COLOR,
                        1 => Self::SECONDARY_FAN_COLOR,
                        _ => Self::TERTIARY_FAN_COLOR,
                    };
                    gb.graph().set_graph_color(color[0], color[1], color[2]);
                    gb.graph().set_locked_max_y(None);
                    imp.fans_group.add(&gb);
                    gb
                });
                graph_box.set_title_label(&fan.label);
                graph_box.add_fan_point(
                    Some(fan),
                    data.thunderobot.fan_mode,
                    data.thunderobot.fan_service_active,
                );
            }
        }

        // 2. Update Thunderobot control & platform status
        imp.control_group.set_visible(data.thunderobot.present);

        if data.thunderobot.present
            && !imp.action_in_flight.get()
            && !imp.manual_debounce_pending.get()
        {
            imp.updating_controls.set(true);

            if let Some(profile) = data.thunderobot.profile
                && imp.profile_row.selected() != profile.combo_index()
            {
                imp.profile_row.set_selected(profile.combo_index());
            }

            if let Some(mode) = data.thunderobot.fan_mode {
                if imp.fan_mode_row.selected() != mode.combo_index() {
                    imp.fan_mode_row.set_selected(mode.combo_index());
                }
                self.set_manual_rows_visible(mode == FanControlMode::Manual);
            }

            if let Some(saved_cpu) = data.thunderobot.saved_cpu_duty {
                if (imp.manual_cpu_scale.value().round() as u8) != saved_cpu {
                    imp.manual_cpu_scale.set_value(f64::from(saved_cpu));
                }
                imp.sliders_initialized.set(true);
            } else if !imp.sliders_initialized.get()
                && let Some(cpu_duty) = data.cpu_fan().and_then(|f| f.duty_percent)
            {
                imp.manual_cpu_scale.set_value(f64::from(cpu_duty));
                imp.sliders_initialized.set(true);
            }

            if let Some(saved_gpu) = data.thunderobot.saved_gpu_duty {
                if (imp.manual_gpu_scale.value().round() as u8) != saved_gpu {
                    imp.manual_gpu_scale.set_value(f64::from(saved_gpu));
                }
                imp.sliders_initialized.set(true);
            } else if !imp.sliders_initialized.get()
                && let Some(gpu_duty) = data.gpu_fan().and_then(|f| f.duty_percent)
            {
                imp.manual_gpu_scale.set_value(f64::from(gpu_duty));
                imp.sliders_initialized.set(true);
            }

            imp.updating_controls.set(false);
        }

        // Platform Status rows
        let has_platform_info = data.thunderobot.present
            || data.thunderobot.cpu_max_perf_pct.is_some()
            || data.thunderobot.dgpu_runtime_status.is_some();
        imp.platform_group.set_visible(has_platform_info);

        imp.fan_boost_row
            .set_visible(data.thunderobot.fan_boost.is_some());
        if let Some(boost) = data.thunderobot.fan_boost {
            imp.fan_boost_row.set_subtitle(&if boost {
                i18n("Active (Maximum Speed)")
            } else {
                i18n("Off")
            });
        }

        let mut cpu_status_parts = Vec::new();
        if let Some(avg_hz) = data.avg_cpu_freq_hz {
            cpu_status_parts.push(convert_frequency(avg_hz));
        }
        if let Some(limit) = data.thunderobot.cpu_max_perf_pct {
            cpu_status_parts.push(i18n_f("Limit {} %", &[&limit.to_string()]));
        }
        if let Some(turbo) = data.thunderobot.cpu_turbo_enabled {
            cpu_status_parts.push(if turbo {
                i18n("Turbo On")
            } else {
                i18n("Turbo Off")
            });
        }
        if let Some(ac) = data.thunderobot.ac_online {
            cpu_status_parts.push(if ac {
                i18n("AC Power")
            } else {
                i18n("On Battery")
            });
        }
        imp.cpu_limit_row.set_visible(!cpu_status_parts.is_empty());
        if !cpu_status_parts.is_empty() {
            imp.cpu_limit_row
                .set_subtitle(&cpu_status_parts.join(" · "));
        }

        imp.dgpu_state_row
            .set_visible(data.thunderobot.dgpu_runtime_status.is_some());
        if let Some(status) = data.thunderobot.dgpu_runtime_status.as_deref() {
            let readable = match status {
                "suspended" => i18n("Sleeping (Power Saving)"),
                "active" => i18n("Active"),
                other => other.to_string(),
            };
            imp.dgpu_state_row.set_subtitle(&readable);
        }

        // 3. Update Temperature Sensors group
        imp.thermals_group.set_visible(!data.thermals.is_empty());
        let mut thermal_rows = imp.thermal_rows.borrow_mut();
        for item in &data.thermals {
            let row = thermal_rows.entry(item.id.clone()).or_insert_with(|| {
                let r = adw::ActionRow::builder()
                    .title(&item.label)
                    .subtitle_selectable(true)
                    .css_classes(["property"])
                    .build();
                imp.thermals_group.add(&r);
                r
            });
            row.set_title(&item.label);
            row.set_subtitle(&item.value_text);
        }

        // 4. Update Sidebar UsageLabels and meter
        let mut usage_labels = UsageLabels::default();
        for fan in data.fans.iter().take(2) {
            if let Some(rpm) = fan.rpm {
                let mut text = convert_rpm(f64::from(rpm));
                if data.fans.len() == 1
                    && let Some(duty) = fan.duty_percent
                {
                    let _ = write!(text, " ({duty} %)");
                }
                usage_labels.add_with_icon("fan-symbolic", &fan.label, text);
            }
        }
        if let Some(max_temp) = data.max_temp_celsius() {
            usage_labels.add_with_icon(
                "thermometer-symbolic",
                i18n("Temperature"),
                convert_temperature(max_temp),
            );
        }

        let max_rpm = data.max_rpm().map_or(0.0, f64::from);
        self.set_property("usage", max_rpm);
        self.set_tab_usage_labels(usage_labels);
    }
}
