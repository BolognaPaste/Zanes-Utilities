//! App settings kept between starts.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::drivers::Preferences as Drivers;
use crate::fmhy::Preferences as Fmhy;
use crate::media::MediaSettings;
use crate::optimizer::Goal;
use crate::phone::Preferences as Phone;
use crate::protect::Protection;
use crate::ssh::Preferences as Ssh;
use crate::web_games::Preferences;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    #[serde(flatten)]
    appearance: Appearance,
    #[serde(skip_serializing_if = "balanced")]
    optimizer_goal: Goal,
    #[serde(skip_serializing_if = "Preferences::is_default")]
    web_games: Preferences,
    #[serde(skip_serializing_if = "MediaSettings::is_default")]
    media: MediaSettings,
    #[serde(skip_serializing_if = "Fmhy::is_default")]
    fmhy: Fmhy,
    #[serde(skip_serializing_if = "Drivers::is_default")]
    drivers: Drivers,
    #[serde(skip_serializing_if = "Phone::is_default")]
    phone: Phone,
    #[serde(skip_serializing_if = "Ssh::is_default")]
    ssh: Ssh,
}

fn balanced(goal: &Goal) -> bool {
    *goal == Goal::Balanced
}

/// A complete look for the app: colours, shapes and backdrop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Skin {
    /// Neon cyberdeck: animated grid floor, circuit traces and a lattice that reacts to the pointer.
    #[default]
    Cyberdeck,
    /// The starship bridge look of the Electron app: ice blue on navy with a still starfield.
    Bridge,
}

impl Skin {
    pub const ALL: [Self; 2] = [Self::Cyberdeck, Self::Bridge];

    pub fn name(self) -> &'static str {
        match self {
            Self::Cyberdeck => "Cyberdeck",
            Self::Bridge => "Bridge",
        }
    }

    /// The skin after this one, for a button that cycles through them.
    pub fn next(self) -> Self {
        match self {
            Self::Cyberdeck => Self::Bridge,
            Self::Bridge => Self::Cyberdeck,
        }
    }

    /// The skin with this name, ignoring case (used by `--skin`).
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|skin| skin.name().eq_ignore_ascii_case(name))
    }
}

/// How the app looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub skin: Skin,
    /// Moving backdrops and effects. Off gives a still picture and no click or decode effects.
    pub animate: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self { skin: Skin::default(), animate: true }
    }
}

/// The settings and the JSON file they are kept in.
#[derive(Debug)]
pub struct Settings {
    path: PathBuf,
    protection: Protection,
    pub appearance: Appearance,
    pub optimizer_goal: Goal,
    pub web_games: Preferences,
    pub media: MediaSettings,
    pub fmhy: Fmhy,
    pub drivers: Drivers,
    pub phone: Phone,
    pub ssh: Ssh,
    /// True when the last save failed.
    pub save_failed: bool,
}

impl Settings {
    /// Loads the settings; a missing or unreadable file gives the defaults.
    pub fn load(path: impl Into<PathBuf>) -> Self {
        Self::load_with(path, Protection::none())
    }

    /// As `load`, reading and saving the file through data protection.
    pub fn load_with(path: impl Into<PathBuf>, protection: Protection) -> Self {
        let path = path.into();
        let saved: Saved = protection.read(&path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        Self {
            path,
            protection,
            appearance: saved.appearance,
            optimizer_goal: saved.optimizer_goal,
            web_games: saved.web_games,
            media: saved.media,
            fmhy: saved.fmhy,
            drivers: saved.drivers,
            phone: saved.phone.normalized(),
            ssh: saved.ssh,
            save_failed: false,
        }
    }

    pub fn save(&mut self) {
        let written = serde_json::to_vec(&Saved {
            appearance: self.appearance,
            optimizer_goal: self.optimizer_goal,
            web_games: self.web_games.clone(),
            media: self.media.clone(),
            fmhy: self.fmhy.clone(),
            drivers: self.drivers.clone(),
            phone: self.phone.clone(),
            ssh: self.ssh.clone(),
        })
        .map_err(std::io::Error::from)
        .and_then(|json| self.protection.write(&self.path, &json));
        self.save_failed = written.is_err();
    }
}
