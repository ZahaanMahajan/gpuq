use ratatui::style::Color;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemePreset {
    #[default]
    CatppuccinMocha,
    CatppuccinLatte,
    TokyoNight,
    SolarizedOsaka,
    Dracula,
    Nord,
    GruvboxDark,
}

impl ThemePreset {
    pub const ALL: [Self; 7] = [
        Self::CatppuccinMocha,
        Self::CatppuccinLatte,
        Self::TokyoNight,
        Self::SolarizedOsaka,
        Self::Dracula,
        Self::Nord,
        Self::GruvboxDark,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::CatppuccinLatte => "Catppuccin Latte",
            Self::TokyoNight => "Tokyo Night",
            Self::SolarizedOsaka => "Solarized Osaka",
            Self::Dracula => "Dracula",
            Self::Nord => "Nord",
            Self::GruvboxDark => "Gruvbox Dark",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::CatppuccinMocha => "catppuccin-mocha",
            Self::CatppuccinLatte => "catppuccin-latte",
            Self::TokyoNight => "tokyo-night",
            Self::SolarizedOsaka => "solarized-osaka",
            Self::Dracula => "dracula",
            Self::Nord => "nord",
            Self::GruvboxDark => "gruvbox-dark",
        }
    }

    pub fn is_light(self) -> bool {
        matches!(self, Self::CatppuccinLatte)
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&p| p == self).unwrap_or(0)
    }

    pub fn from_name(raw: &str) -> Option<Self> {
        let norm = raw.trim().to_ascii_lowercase().replace('_', "-");
        match norm.as_str() {
            "catppuccin" | "catppuccin-mocha" | "mocha" => Some(Self::CatppuccinMocha),
            "catppuccin-latte" | "latte" => Some(Self::CatppuccinLatte),
            "tokyo-night" | "tokyonight" | "tokyo" => Some(Self::TokyoNight),
            "solarized-osaka" | "solarizedosaka" | "solarized" | "osaka" => {
                Some(Self::SolarizedOsaka)
            }
            "dracula" => Some(Self::Dracula),
            "nord" => Some(Self::Nord),
            "gruvbox" | "gruvbox-dark" => Some(Self::GruvboxDark),
            _ => None,
        }
    }

    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    pub fn palette(self) -> Theme {
        match self {
            Self::CatppuccinMocha => Theme {
                crust: Color::Rgb(0x11, 0x11, 0x1b),
                mantle: Color::Rgb(0x18, 0x18, 0x25),
                base: Color::Rgb(0x1e, 0x1e, 0x2e),
                surface0: Color::Rgb(0x31, 0x32, 0x44),
                surface1: Color::Rgb(0x45, 0x47, 0x5a),
                surface2: Color::Rgb(0x58, 0x5b, 0x70),
                text: Color::Rgb(0xcd, 0xd6, 0xf4),
                subtext: Color::Rgb(0xa6, 0xad, 0xc8),
                muted: Color::Rgb(0x6c, 0x70, 0x86),
                accent: Color::Rgb(0xcb, 0xa6, 0xf7), // mauve
                accent_alt: Color::Rgb(0x89, 0xb4, 0xfa), // blue
                sapphire: Color::Rgb(0x74, 0xc7, 0xec),
                teal: Color::Rgb(0x94, 0xe2, 0xd5),
                green: Color::Rgb(0xa6, 0xe3, 0xa1),
                yellow: Color::Rgb(0xf9, 0xe2, 0xaf),
                peach: Color::Rgb(0xfa, 0xb3, 0x87),
                red: Color::Rgb(0xf3, 0x8b, 0xa8),
            },
            Self::CatppuccinLatte => Theme {
                crust: Color::Rgb(0xdc, 0xe0, 0xe8),
                mantle: Color::Rgb(0xe6, 0xe9, 0xef),
                base: Color::Rgb(0xef, 0xf1, 0xf5),
                surface0: Color::Rgb(0xcc, 0xd0, 0xda),
                surface1: Color::Rgb(0xbc, 0xc0, 0xcc),
                surface2: Color::Rgb(0xac, 0xb0, 0xbe),
                text: Color::Rgb(0x4c, 0x4f, 0x69),
                subtext: Color::Rgb(0x5c, 0x5f, 0x77),
                muted: Color::Rgb(0x7c, 0x7f, 0x93),
                accent: Color::Rgb(0x88, 0x39, 0xef), // mauve
                accent_alt: Color::Rgb(0x1e, 0x66, 0xf5), // blue
                sapphire: Color::Rgb(0x20, 0x9f, 0xb5),
                teal: Color::Rgb(0x17, 0x92, 0x99),
                green: Color::Rgb(0x40, 0xa0, 0x2b),
                yellow: Color::Rgb(0xdf, 0x8e, 0x1d),
                peach: Color::Rgb(0xfe, 0x64, 0x0b),
                red: Color::Rgb(0xd2, 0x0f, 0x39),
            },
            Self::TokyoNight => Theme {
                crust: Color::Rgb(0x15, 0x16, 0x1e),
                mantle: Color::Rgb(0x16, 0x16, 0x1e),
                base: Color::Rgb(0x1a, 0x1b, 0x26),
                surface0: Color::Rgb(0x24, 0x28, 0x3b),
                surface1: Color::Rgb(0x34, 0x3a, 0x55),
                surface2: Color::Rgb(0x41, 0x48, 0x68),
                text: Color::Rgb(0xc0, 0xca, 0xf5),
                subtext: Color::Rgb(0xa9, 0xb1, 0xd6),
                muted: Color::Rgb(0x56, 0x5f, 0x89),
                accent: Color::Rgb(0x7a, 0xa2, 0xf7),
                accent_alt: Color::Rgb(0xbb, 0x9a, 0xf7),
                sapphire: Color::Rgb(0x7d, 0xcf, 0xff),
                teal: Color::Rgb(0x73, 0xda, 0xca),
                green: Color::Rgb(0x9e, 0xce, 0x6a),
                yellow: Color::Rgb(0xe0, 0xaf, 0x68),
                peach: Color::Rgb(0xff, 0x9e, 0x64),
                red: Color::Rgb(0xf7, 0x76, 0x8e),
            },
            Self::SolarizedOsaka => Theme {
                crust: Color::Rgb(0x00, 0x14, 0x1a),
                mantle: Color::Rgb(0x00, 0x22, 0x2b),
                base: Color::Rgb(0x00, 0x2d, 0x38),
                surface0: Color::Rgb(0x07, 0x36, 0x42),
                surface1: Color::Rgb(0x0e, 0x47, 0x56),
                surface2: Color::Rgb(0x58, 0x6e, 0x75),
                text: Color::Rgb(0xee, 0xe8, 0xd5),
                subtext: Color::Rgb(0x93, 0xa1, 0xa1),
                muted: Color::Rgb(0x65, 0x7b, 0x83),
                accent: Color::Rgb(0x26, 0x8b, 0xd2),     // blue
                accent_alt: Color::Rgb(0xd3, 0x36, 0x82), // magenta
                sapphire: Color::Rgb(0x2a, 0xa1, 0x98),   // cyan
                teal: Color::Rgb(0x2a, 0xa1, 0x98),
                green: Color::Rgb(0x85, 0x99, 0x00),
                yellow: Color::Rgb(0xb5, 0x89, 0x00),
                peach: Color::Rgb(0xcb, 0x4b, 0x16),
                red: Color::Rgb(0xdc, 0x32, 0x2f),
            },
            Self::Dracula => Theme {
                crust: Color::Rgb(0x19, 0x1a, 0x21),
                mantle: Color::Rgb(0x21, 0x22, 0x2c),
                base: Color::Rgb(0x28, 0x2a, 0x36),
                surface0: Color::Rgb(0x34, 0x37, 0x46),
                surface1: Color::Rgb(0x44, 0x47, 0x5a),
                surface2: Color::Rgb(0x62, 0x72, 0xa4),
                text: Color::Rgb(0xf8, 0xf8, 0xf2),
                subtext: Color::Rgb(0xbd, 0xc3, 0xd9),
                muted: Color::Rgb(0x62, 0x72, 0xa4),
                accent: Color::Rgb(0xbd, 0x93, 0xf9),
                accent_alt: Color::Rgb(0xff, 0x79, 0xc6),
                sapphire: Color::Rgb(0x8b, 0xe9, 0xfd),
                teal: Color::Rgb(0x50, 0xfa, 0x7b),
                green: Color::Rgb(0x50, 0xfa, 0x7b),
                yellow: Color::Rgb(0xf1, 0xfa, 0x8c),
                peach: Color::Rgb(0xff, 0xb8, 0x6c),
                red: Color::Rgb(0xff, 0x55, 0x55),
            },
            Self::Nord => Theme {
                crust: Color::Rgb(0x24, 0x29, 0x33),
                mantle: Color::Rgb(0x27, 0x2c, 0x37),
                base: Color::Rgb(0x2e, 0x34, 0x40),
                surface0: Color::Rgb(0x3b, 0x42, 0x52),
                surface1: Color::Rgb(0x43, 0x4c, 0x5e),
                surface2: Color::Rgb(0x4c, 0x56, 0x6a),
                text: Color::Rgb(0xec, 0xef, 0xf4),
                subtext: Color::Rgb(0xd8, 0xde, 0xe9),
                muted: Color::Rgb(0x7b, 0x88, 0xa1),
                accent: Color::Rgb(0x88, 0xc0, 0xd0),
                accent_alt: Color::Rgb(0x81, 0xa1, 0xc1),
                sapphire: Color::Rgb(0x8f, 0xbc, 0xbb),
                teal: Color::Rgb(0x8f, 0xbc, 0xbb),
                green: Color::Rgb(0xa3, 0xbe, 0x8c),
                yellow: Color::Rgb(0xeb, 0xcb, 0x8b),
                peach: Color::Rgb(0xd0, 0x87, 0x70),
                red: Color::Rgb(0xbf, 0x61, 0x6a),
            },
            Self::GruvboxDark => Theme {
                crust: Color::Rgb(0x1d, 0x20, 0x21),
                mantle: Color::Rgb(0x24, 0x24, 0x24),
                base: Color::Rgb(0x28, 0x28, 0x28),
                surface0: Color::Rgb(0x3c, 0x38, 0x36),
                surface1: Color::Rgb(0x50, 0x49, 0x45),
                surface2: Color::Rgb(0x66, 0x5c, 0x54),
                text: Color::Rgb(0xeb, 0xdb, 0xb2),
                subtext: Color::Rgb(0xd5, 0xc4, 0xa1),
                muted: Color::Rgb(0x92, 0x83, 0x74),
                accent: Color::Rgb(0xfa, 0xbd, 0x2f),
                accent_alt: Color::Rgb(0x83, 0xa5, 0x98),
                sapphire: Color::Rgb(0x83, 0xa5, 0x98),
                teal: Color::Rgb(0x8e, 0xc0, 0x7c),
                green: Color::Rgb(0xb8, 0xbb, 0x26),
                yellow: Color::Rgb(0xfa, 0xbd, 0x2f),
                peach: Color::Rgb(0xfe, 0x80, 0x19),
                red: Color::Rgb(0xfb, 0x49, 0x34),
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub crust: Color,
    pub mantle: Color,
    pub base: Color,
    pub surface0: Color,
    pub surface1: Color,
    pub surface2: Color,
    pub text: Color,
    pub subtext: Color,
    pub muted: Color,
    pub accent: Color,
    pub accent_alt: Color,
    pub sapphire: Color,
    pub teal: Color,
    pub green: Color,
    pub yellow: Color,
    pub peach: Color,
    pub red: Color,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_cycles_themes() {
        assert_eq!(
            ThemePreset::from_name("catppuccin-mocha"),
            Some(ThemePreset::CatppuccinMocha)
        );
        assert_eq!(
            ThemePreset::from_name("catppuccin-latte"),
            Some(ThemePreset::CatppuccinLatte)
        );
        assert_eq!(
            ThemePreset::from_name("latte"),
            Some(ThemePreset::CatppuccinLatte)
        );
        assert_eq!(
            ThemePreset::from_name("tokyo_night"),
            Some(ThemePreset::TokyoNight)
        );
        assert_eq!(
            ThemePreset::from_name("solarized-osaka"),
            Some(ThemePreset::SolarizedOsaka)
        );
        assert_eq!(
            ThemePreset::from_name("osaka"),
            Some(ThemePreset::SolarizedOsaka)
        );
        assert_eq!(
            ThemePreset::from_name("dracula"),
            Some(ThemePreset::Dracula)
        );
        assert_eq!(ThemePreset::from_name("nord"), Some(ThemePreset::Nord));
        assert_eq!(
            ThemePreset::from_name("gruvbox"),
            Some(ThemePreset::GruvboxDark)
        );
        assert_eq!(ThemePreset::from_name("unknown"), None);

        assert!(!ThemePreset::CatppuccinMocha.is_light());
        assert!(ThemePreset::CatppuccinLatte.is_light());
        assert!(!ThemePreset::SolarizedOsaka.is_light());

        let mut p = ThemePreset::CatppuccinMocha;
        for (i, &expected) in ThemePreset::ALL.iter().enumerate() {
            assert_eq!(p, expected);
            assert_eq!(p.index(), i);
            assert_eq!(ThemePreset::from_name(p.slug()), Some(p));
            let _ = p.palette();
            p = p.next();
        }
        assert_eq!(p, ThemePreset::CatppuccinMocha);
    }
}
