//! The `AudioMuse` section (this fork): an AudioMuse-AI server the person runs themselves, whose
//! Smart Fade plans how one library song mixes into the next. Octo asks it for a pair's plan and
//! hands the plan to the Octo apps (getTransitionPlan); the apps play it, and blend from
//! octo-sonic's transition profiles whenever there is no plan.

use serde::{Deserialize, Serialize};

/// AudioMuse-AI, off until someone turns fades on and gives it an address and a token.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct AudioMuseSettings {
    /// The address of the AudioMuse-AI web server, as Octo's container reaches it, such as
    /// `http://audiomuse:8000`. AudioMuse__Url.
    pub url: String,

    /// AudioMuse-AI's API token (its Setup Wizard's, the one its Navidrome plugin uses).
    /// AudioMuse__ApiToken.
    pub api_token: String,

    /// Whether the Octo apps are offered AudioMuse's Smart Fade plans. AudioMuse__Fades.
    pub fades: bool,
}

impl AudioMuseSettings {
    /// The address without the spaces and trailing slashes it may have been typed with.
    pub fn effective_url(&self) -> String {
        self.url.trim().trim_end_matches('/').to_string()
    }

    /// Fades are on, and an address and a token are set.
    pub fn fades_ready(&self) -> bool {
        self.fades && !self.effective_url().is_empty() && !self.api_token.trim().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fades_need_the_switch_an_address_and_a_token() {
        let full = AudioMuseSettings {
            url: " http://audiomuse:8000/ ".into(),
            api_token: "token".into(),
            fades: true,
        };
        assert!(full.fades_ready());
        assert_eq!(full.effective_url(), "http://audiomuse:8000");
        assert!(
            !AudioMuseSettings {
                fades: false,
                ..full.clone()
            }
            .fades_ready()
        );
        assert!(
            !AudioMuseSettings {
                url: "  ".into(),
                ..full.clone()
            }
            .fades_ready()
        );
        assert!(
            !AudioMuseSettings {
                api_token: " ".into(),
                ..full
            }
            .fades_ready()
        );
        assert!(!AudioMuseSettings::default().fades_ready());
    }

    #[test]
    fn the_section_binds_from_its_names() {
        use crate::config::ConfigTree;
        let mut tree = ConfigTree::new();
        tree.set("AudioMuse:Url", Some("http://audiomuse:8000".into()));
        tree.set("AudioMuse:ApiToken", Some("token".into()));
        tree.set("AudioMuse:Fades", Some("true".into()));
        let (settings, warnings) = crate::settings::AppSettings::bind(&tree);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(settings.audio_muse.fades_ready());
    }
}
