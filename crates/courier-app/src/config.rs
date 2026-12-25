//! Persistent preferences, stored as TOML under `$XDG_CONFIG_HOME/courier/`.
//! Holds no secrets (see SECURITY.md).

use courier_ipc::{ColorScheme, Settings, SettingsPatch, ZOOM_MAX, ZOOM_MIN};
use gtk::glib;
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};

use crate::APP_DIR;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Config {
    pub run_in_background: bool,
    pub start_at_login: bool,
    pub message_previews: bool,
    pub color_scheme: ColorScheme,
    pub zoom: f64,
    pub spell_check: bool,
    pub check_updates: bool,
    /// Read once at startup.
    pub hardware_acceleration: bool,
    pub window_width: i32,
    pub window_height: i32,
    pub maximized: bool,
    /// PipeWire node names for calls; `None` follows the system default.
    pub audio_input: Option<String>,
    pub audio_output: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            run_in_background: true,
            start_at_login: false,
            message_previews: true,
            color_scheme: ColorScheme::System,
            zoom: 1.0,
            spell_check: true,
            check_updates: true,
            hardware_acceleration: true,
            window_width: 1100,
            window_height: 720,
            maximized: false,
            audio_input: None,
            audio_output: None,
        }
    }
}

impl Config {
    pub fn path() -> PathBuf {
        glib::user_config_dir().join(APP_DIR).join("config.toml")
    }

    pub fn load() -> Self {
        let path = Self::path();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(e) => {
                tracing::warn!(error = %e, "config unreadable; using defaults");
                return Self::default();
            }
        };
        match toml::from_str::<Self>(&text) {
            Ok(mut config) => {
                config.zoom = config.zoom.clamp(ZOOM_MIN, ZOOM_MAX);
                // Device names reach a GStreamer pipeline description; a hand-edited
                // config gets the same check as the IPC.
                let valid = |d: &String| !d.is_empty() && courier_ipc::validate_device(d).is_ok();
                config.audio_input = config.audio_input.take().filter(valid);
                config.audio_output = config.audio_output.take().filter(valid);
                config
            }
            Err(e) => {
                tracing::warn!(error = %e, "config invalid; using defaults");
                Self::default()
            }
        }
    }

    /// Atomic write: a crash mid-save never leaves a truncated file.
    pub fn save(&self) {
        let path = Self::path();
        let result = (|| -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir)?;
            }
            let text = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
            let tmp = path.with_extension("toml.tmp");
            fs::write(&tmp, text)?;
            fs::rename(tmp, &path)
        })();
        if let Err(e) = result {
            tracing::error!(error = %e, "could not save config");
        }
    }

    pub fn to_settings(&self, tray_available: bool) -> Settings {
        Settings {
            run_in_background: self.run_in_background,
            start_at_login: self.start_at_login,
            message_previews: self.message_previews,
            color_scheme: self.color_scheme,
            zoom: self.zoom,
            spell_check: self.spell_check,
            check_updates: self.check_updates,
            tray_available,
        }
    }

    /// Apply an already-validated patch. Returns true if anything changed.
    pub fn apply(&mut self, patch: &SettingsPatch) -> bool {
        let before = self.clone();
        if let Some(v) = patch.run_in_background {
            self.run_in_background = v;
        }
        if let Some(v) = patch.start_at_login {
            self.start_at_login = v;
        }
        if let Some(v) = patch.message_previews {
            self.message_previews = v;
        }
        if let Some(v) = patch.color_scheme {
            self.color_scheme = v;
        }
        if let Some(v) = patch.zoom {
            self.zoom = v.clamp(ZOOM_MIN, ZOOM_MAX);
        }
        if let Some(v) = patch.spell_check {
            self.spell_check = v;
        }
        if let Some(v) = patch.check_updates {
            self.check_updates = v;
        }
        *self != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_toml_fills_defaults() {
        let c: Config = toml::from_str("zoom = 1.5\ncolor_scheme = \"dark\"").unwrap();
        assert_eq!(c.zoom, 1.5);
        assert_eq!(c.color_scheme, ColorScheme::Dark);
        assert!(c.run_in_background);
    }

    #[test]
    fn apply_reports_changes_and_clamps() {
        let mut c = Config::default();
        assert!(!c.apply(&SettingsPatch::default()));
        assert!(c.apply(&SettingsPatch {
            zoom: Some(9.0),
            ..Default::default()
        }));
        assert_eq!(c.zoom, ZOOM_MAX);
    }
}
