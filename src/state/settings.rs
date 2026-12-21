use slint::{ComponentHandle, ModelRc, ToSharedString, VecModel};

use crate::state::state::State;
use crate::{
    AppWindow, SettingsUi, Theme, UiState,
    config::{config, config_write},
    theme::load_themes,
    ui,
};
use crate::{ColorPalette, DashboardUi, MagicPalette};
use anyhow;

/// Applies a user theme to both foam's UiState and the palette that @vivi components read.
pub fn apply_theme(ui: &AppWindow, theme: &ColorPalette) {
    ui.global::<Theme>().set_active(theme.clone());
    ui.set_vivi_theme(MagicPalette {
        background: theme.colors.background.into(),
        foreground: theme.colors.text_base.into(),
        placeholder_foreground: theme.colors.text_muted.into(),
        alternate_background: theme.colors.surface_1.into(),
        control_background: theme.colors.elevate_2.into(),
        control_foreground: theme.colors.text_strong.into(),
        accent_background: theme.colors.primary.into(),
        accent_foreground: theme.colors.surface_0.into(),
        destructive_background: theme.colors.primary_status.into(),
        destructive_foreground: theme.colors.surface_0.into(),
        border: theme.colors.border.into(),
        focus_border: theme.colors.secondary_strong.into(),
        state_pressed: theme.colors.surface_hover.into(),
        state_hovered: theme.colors.surface_hover.into(),
        selection_background: theme.colors.border.into(),
    });
}

#[derive(Clone, Default)]
pub struct SettingsState {}

impl State for SettingsState {
    fn sync_ui(&self, ui: &AppWindow) -> anyhow::Result<()> {
        let [font_size, column_count] = {
            let c = config();
            [
                c.font_size.clamp(12, 24),
                c.calendar_day_buckets.clamp(1, 7),
            ]
        };
        ui.global::<UiState>().set_font_size(font_size);
        ui.global::<SettingsUi>().set_font_size(font_size);
        ui.global::<DashboardUi>()
            .set_column_count(column_count + 2);
        let weak = ui.as_weak();
        ui.global::<SettingsUi>().on_set_font_size(move |size| {
            let Some(ui) = weak.upgrade() else { return };
            let size = size.clamp(4, 24);
            ui.global::<UiState>().set_font_size(size);
            ui.global::<SettingsUi>().set_font_size(size);
            let mut config = config_write();
            config.font_size = size;
            let error = config
                .save()
                .err()
                .map(|e| format!("Could not save font size: {e}"))
                .unwrap_or_default();
            ui.global::<SettingsUi>().set_save_error(error.into());
        });
        let weak = ui.as_weak();
        ui.global::<DashboardUi>()
            .on_set_column_count(move |count| {
                let Some(ui) = weak.upgrade() else { return };
                let count = (count - 2).clamp(1, 7);
                ui.global::<DashboardUi>().set_column_count(count + 2);
                let mut config = config_write();
                config.calendar_day_buckets = count;
                let error = config
                    .save()
                    .err()
                    .map(|e| format!("Could not save font size: {e}"))
                    .unwrap_or_default();
                ui.global::<SettingsUi>().set_save_error(error.into());
            });
        Ok(())
    }
}

impl SettingsState {
    pub fn init_ui(&self, ui: &AppWindow) {
        let global = ui.global::<UiState>();
        let themes = match load_themes(
            config().data_dir(),
            global.get_default_dark_theme(),
            global.get_default_light_theme(),
        ) {
            Ok(themes) => themes,
            Err(error) => {
                ui::show_error(format!("Could not load themes: {error}"));
                return;
            }
        };
        let selected_name = config().selected_theme.clone();
        let selected = themes
            .iter()
            .position(|theme| theme.name == selected_name)
            .unwrap_or(0);
        ui.global::<Theme>()
            .set_active(themes[selected].palette.clone());
        apply_theme(ui, &themes[selected].palette);
        let settings = ui.global::<SettingsUi>();
        settings.set_themes(ModelRc::new(VecModel::from(
            themes
                .iter()
                .map(|theme| crate::ComboBoxItem {
                    text: theme.name.to_shared_string(),
                })
                .collect::<Vec<_>>(),
        )));
        settings.set_selected_theme(selected as i32);

        let weak = ui.as_weak();
        settings.on_select_theme(move |index| {
            let Some(ui) = weak.upgrade() else { return };
            let Some(theme) = usize::try_from(index).ok().and_then(|i| themes.get(i)) else {
                return;
            };
            ui.global::<Theme>().set_active(theme.palette.clone());
            apply_theme(&ui, &theme.palette);
            let mut config = config_write();
            config.selected_theme = theme.name.clone();
            let error = config
                .save()
                .err()
                .map(|e| format!("Could not save theme: {e}"))
                .unwrap_or_default();
            ui.global::<SettingsUi>().set_save_error(error.into());
        });
    }
}
