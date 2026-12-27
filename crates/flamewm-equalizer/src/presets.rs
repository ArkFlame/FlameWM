//! Built-in presets: Default, `FlameWM`'s Earbuds, then qmmp 2.4.2
//! (`src/plugins/Ui/skinned/resources/eq.preset`) in qmmp's order.
//!
//! The "earphones" preset named in the feature request is qmmp's `Laptop/Headphones`.

use crate::dsp::BAND_COUNT;

/// A named set of slider positions in dB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preset {
    pub name: &'static str,
    pub preamp: i8,
    pub bands: [i8; BAND_COUNT],
}

/// The preset that is flat and cannot be deleted or edited in place.
pub const DEFAULT_PRESET: &str = "Default";

/// All built-in presets in list order. Every preamp is 0.
pub const BUILTIN: [Preset; 18] = [
    Preset {
        name: DEFAULT_PRESET,
        preamp: 0,
        bands: [0; BAND_COUNT],
    },
    Preset {
        name: "Earbuds",
        preamp: 0,
        bands: [5, 10, 5, -4, 0, -5, -3, -3, 0, 0],
    },
    Preset {
        name: "Club",
        preamp: 0,
        bands: [0, 0, 4, 6, 6, 6, 4, 0, 0, 0],
    },
    Preset {
        name: "Dance",
        preamp: 0,
        bands: [10, 7, 2, 0, 0, -6, -8, -8, 0, 0],
    },
    Preset {
        name: "Full Bass",
        preamp: 0,
        bands: [14, 14, 14, 8, 4, -4, -9, -10, -11, -11],
    },
    Preset {
        name: "Full Treble",
        preamp: 0,
        bands: [-10, -10, -10, -5, 3, 11, 16, 16, 16, 17],
    },
    Preset {
        name: "Full Bass + Treble",
        preamp: 0,
        bands: [7, 6, 0, -8, -5, 2, 9, 11, 12, 12],
    },
    Preset {
        name: "Laptop/Headphones",
        preamp: 0,
        bands: [5, 10, 5, -4, 0, -6, -8, -8, 0, 0],
    },
    Preset {
        name: "Large Hall",
        preamp: 0,
        bands: [10, 10, 6, 6, 0, -5, -5, -5, 0, 0],
    },
    Preset {
        name: "Live",
        preamp: 0,
        bands: [-5, 0, 4, 5, 6, 6, 4, 3, 3, 2],
    },
    Preset {
        name: "Party",
        preamp: 0,
        bands: [7, 7, 0, 0, 0, 0, 0, 0, 7, 7],
    },
    Preset {
        name: "Pop",
        preamp: 0,
        bands: [-2, 5, 7, 8, 5, -1, -3, -3, -2, -2],
    },
    Preset {
        name: "Reggae",
        preamp: 0,
        bands: [0, 0, -1, -6, 0, -7, -7, 0, 0, 0],
    },
    Preset {
        name: "Rock",
        preamp: 0,
        bands: [8, 5, -6, -8, -4, 4, 9, 11, 11, 11],
    },
    Preset {
        name: "Soft",
        preamp: 0,
        bands: [5, 2, -1, -3, -1, 4, 9, 10, 11, 12],
    },
    Preset {
        name: "Ska",
        preamp: 0,
        bands: [-3, -5, -5, -1, 4, 6, 9, 10, 11, 10],
    },
    Preset {
        name: "Soft Rock",
        preamp: 0,
        bands: [4, 4, 2, -1, -5, -6, -4, -1, 3, 9],
    },
    Preset {
        name: "Techno",
        preamp: 0,
        bands: [8, 6, 0, -6, -5, 0, 8, 10, 10, 9],
    },
];

/// The built-in preset with this exact name.
#[must_use]
pub fn builtin(name: &str) -> Option<&'static Preset> {
    BUILTIN.iter().find(|preset| preset.name == name)
}

/// Whether `name` collides with a built-in preset, ignoring ASCII case.
#[must_use]
pub fn is_builtin_name(name: &str) -> bool {
    BUILTIN
        .iter()
        .any(|preset| preset.name.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_list_leads_with_default_and_earbuds() {
        let names: Vec<&str> = BUILTIN.iter().map(|p| p.name).collect();
        assert_eq!(names.len(), 18);
        assert_eq!(names[..3], [DEFAULT_PRESET, "Earbuds", "Club"]);
        assert_eq!(names[7], "Laptop/Headphones");
        assert_eq!(names[17], "Techno");
        assert_eq!(
            builtin("Earbuds").unwrap().bands,
            [5, 10, 5, -4, 0, -5, -3, -3, 0, 0]
        );
        let mut unique = names.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), names.len());
    }

    #[test]
    fn values_match_qmmp_eq_preset() {
        assert_eq!(
            builtin("Laptop/Headphones").unwrap().bands,
            [5, 10, 5, -4, 0, -6, -8, -8, 0, 0]
        );
        assert_eq!(
            builtin("Full Bass").unwrap().bands,
            [14, 14, 14, 8, 4, -4, -9, -10, -11, -11]
        );
        assert_eq!(
            builtin("Techno").unwrap().bands,
            [8, 6, 0, -6, -5, 0, 8, 10, 10, 9]
        );
        assert!(builtin("Default").unwrap().bands.iter().all(|&db| db == 0));
        assert!(BUILTIN.iter().all(|p| p.preamp == 0));
    }

    #[test]
    fn builtin_names_are_reserved_case_insensitively() {
        assert!(is_builtin_name("default"));
        assert!(is_builtin_name("FULL BASS"));
        assert!(!is_builtin_name("My Bass"));
    }
}
