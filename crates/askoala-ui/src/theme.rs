//! Themes (`docs/design.md` section 5.4): named colors and a few metrics
//! the whole UI draws with. Built-in Light and Dark; custom themes are TOML
//! files that extend one of them.
//!
//! The active theme is process-wide and read on every frame, so switching
//! only needs a window refresh.

#![allow(clippy::unreadable_literal, reason = "colors read like #rrggbb")]

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

use gpui::{Hsla, Rgba, hsla};
use serde::Deserialize;

#[derive(Clone, Debug, PartialEq)]
pub struct Colors {
    /// Panel background; its opacity comes from the metrics.
    pub background: Hsla,
    /// Action panel and other floating surfaces.
    pub overlay: Hsla,
    pub text: Hsla,
    pub text_secondary: Hsla,
    pub text_tertiary: Hsla,
    pub placeholder: Hsla,
    pub accent: Hsla,
    /// Text on accent-colored surfaces, e.g. the submit button.
    pub on_accent: Hsla,
    pub danger: Hsla,
    pub success: Hsla,
    pub warning: Hsla,
    /// Window frame and input outlines.
    pub border: Hsla,
    /// Lines between header, list and footer.
    pub separator: Hsla,
    /// Selected list row.
    pub selection: Hsla,
    pub hover: Hsla,
    pub caret: Hsla,
    /// Selected text in inputs.
    pub text_selection: Hsla,
    /// Key hints such as `↵` in the footer.
    pub keycap: Hsla,
    pub keycap_text: Hsla,
    /// The entered command's label in the search bar.
    pub badge: Hsla,
    pub badge_text: Hsla,
    /// Input and form control fill.
    pub field: Hsla,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Metrics {
    /// Window corner radius in pixels.
    pub radius: f32,
    /// List row and control corner radius.
    pub row_radius: f32,
    /// Base font size in pixels; all text scales with it.
    pub font_size: f32,
    /// `None` uses the system UI font.
    pub font_family: Option<String>,
    pub caret_width: f32,
    /// Panel opacity over a compositor blur.
    pub blur_opacity: f32,
    /// Panel opacity without blur.
    pub opacity: f32,
    /// Lightness of generated glyph icon tiles.
    pub glyph_lightness: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub name: String,
    pub dark: bool,
    pub colors: Colors,
    pub metrics: Metrics,
}

/// One 0–255 channel of `hex` at bit offset `shift`, as 0.0–1.0.
fn channel(hex: u32, shift: u32) -> f32 {
    f32::from(u8::try_from((hex >> shift) & 0xff).unwrap_or(0)) / 255.0
}

fn rgb(hex: u32) -> Hsla {
    Rgba {
        r: channel(hex, 16),
        g: channel(hex, 8),
        b: channel(hex, 0),
        a: 1.0,
    }
    .into()
}

fn white(alpha: f32) -> Hsla {
    hsla(0.0, 0.0, 1.0, alpha)
}

fn black(alpha: f32) -> Hsla {
    hsla(0.0, 0.0, 0.0, alpha)
}

impl Theme {
    #[must_use]
    pub fn dark() -> Self {
        let accent = rgb(0x589cff);
        Self {
            name: "dark".to_owned(),
            dark: true,
            colors: Colors {
                background: rgb(0x1c1c1e),
                overlay: rgb(0x262629).opacity(0.98),
                text: rgb(0xededef),
                text_secondary: rgb(0x9e9ea4),
                text_tertiary: rgb(0x6e6e74),
                placeholder: rgb(0x6e6e74),
                accent,
                on_accent: rgb(0xffffff),
                danger: rgb(0xff6b6b),
                success: rgb(0x4cc38a),
                warning: rgb(0xf5a524),
                border: white(0.10),
                separator: white(0.07),
                selection: white(0.09),
                hover: white(0.05),
                caret: accent,
                text_selection: accent.opacity(0.35),
                keycap: white(0.09),
                keycap_text: rgb(0x9e9ea4),
                badge: white(0.10),
                badge_text: rgb(0xededef),
                field: white(0.05),
            },
            metrics: Metrics {
                radius: 12.0,
                row_radius: 8.0,
                font_size: 16.0,
                font_family: None,
                caret_width: 1.5,
                blur_opacity: 0.70,
                opacity: 0.94,
                glyph_lightness: 0.42,
            },
        }
    }

    #[must_use]
    pub fn light() -> Self {
        let accent = rgb(0x2f6fe4);
        Self {
            name: "light".to_owned(),
            dark: false,
            colors: Colors {
                background: rgb(0xf6f6f7),
                overlay: rgb(0xffffff).opacity(0.98),
                text: rgb(0x1d1d1f),
                text_secondary: rgb(0x66666c),
                text_tertiary: rgb(0x98989e),
                placeholder: rgb(0x98989e),
                accent,
                on_accent: rgb(0xffffff),
                danger: rgb(0xd93a3a),
                success: rgb(0x1f9d61),
                warning: rgb(0xb8730c),
                border: black(0.10),
                separator: black(0.07),
                selection: black(0.07),
                hover: black(0.04),
                caret: accent,
                text_selection: accent.opacity(0.25),
                keycap: black(0.06),
                keycap_text: rgb(0x66666c),
                badge: black(0.07),
                badge_text: rgb(0x1d1d1f),
                field: black(0.03),
            },
            metrics: Metrics {
                radius: 12.0,
                row_radius: 8.0,
                font_size: 16.0,
                font_family: None,
                caret_width: 1.5,
                blur_opacity: 0.78,
                opacity: 0.96,
                glyph_lightness: 0.62,
            },
        }
    }

    /// GNOME High Contrast on top of any theme: opaque, strong outlines.
    #[must_use]
    pub fn with_high_contrast(mut self) -> Self {
        let (ink, paper) = if self.dark {
            (rgb(0xffffff), rgb(0x000000))
        } else {
            (rgb(0x000000), rgb(0xffffff))
        };
        let colors = &mut self.colors;
        colors.background = paper;
        colors.overlay = paper;
        colors.text = ink;
        colors.text_secondary = ink.opacity(0.85);
        colors.text_tertiary = ink.opacity(0.75);
        colors.placeholder = ink.opacity(0.7);
        colors.border = ink.opacity(0.8);
        colors.separator = ink.opacity(0.6);
        colors.selection = ink.opacity(0.28);
        colors.hover = ink.opacity(0.14);
        colors.keycap = ink.opacity(0.2);
        colors.keycap_text = ink;
        colors.badge = ink.opacity(0.2);
        colors.badge_text = ink;
        colors.field = ink.opacity(0.08);
        self.metrics.opacity = 1.0;
        self.metrics.blur_opacity = 1.0;
        self
    }

    /// Panel background for the current blur state.
    #[must_use]
    pub fn panel(&self, blurred: bool) -> Hsla {
        let opacity = if blurred {
            self.metrics.blur_opacity
        } else {
            self.metrics.opacity
        };
        self.colors.background.opacity(opacity)
    }
}

/// A theme file as written by the user; every field is optional.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ThemeFile {
    #[serde(default)]
    extends: Option<String>,
    #[serde(default)]
    colors: BTreeMap<String, String>,
    #[serde(default)]
    metrics: MetricsFile,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct MetricsFile {
    radius: Option<f32>,
    row_radius: Option<f32>,
    font_size: Option<f32>,
    font_family: Option<String>,
    caret_width: Option<f32>,
    blur_opacity: Option<f32>,
    opacity: Option<f32>,
    glyph_lightness: Option<f32>,
}

/// `#rrggbb` or `#rrggbbaa`.
///
/// # Errors
///
/// Returns a message for anything else.
pub fn parse_color(text: &str) -> Result<Hsla, String> {
    let hex = text
        .strip_prefix('#')
        .ok_or_else(|| format!("color {text:?} must start with #"))?;
    let value = u32::from_str_radix(hex, 16).map_err(|_| format!("color {text:?} is not hex"))?;
    let (rgb_value, alpha) = match hex.len() {
        6 => (value, 1.0),
        8 => (value >> 8, channel(value, 0)),
        _ => return Err(format!("color {text:?} must be #rrggbb or #rrggbbaa")),
    };
    Ok(rgb(rgb_value).opacity(alpha))
}

fn color_slot<'a>(colors: &'a mut Colors, name: &str) -> Option<&'a mut Hsla> {
    Some(match name {
        "background" => &mut colors.background,
        "overlay" => &mut colors.overlay,
        "text" => &mut colors.text,
        "text_secondary" => &mut colors.text_secondary,
        "text_tertiary" => &mut colors.text_tertiary,
        "placeholder" => &mut colors.placeholder,
        "accent" => &mut colors.accent,
        "on_accent" => &mut colors.on_accent,
        "danger" => &mut colors.danger,
        "success" => &mut colors.success,
        "warning" => &mut colors.warning,
        "border" => &mut colors.border,
        "separator" => &mut colors.separator,
        "selection" => &mut colors.selection,
        "hover" => &mut colors.hover,
        "caret" => &mut colors.caret,
        "text_selection" => &mut colors.text_selection,
        "keycap" => &mut colors.keycap,
        "keycap_text" => &mut colors.keycap_text,
        "badge" => &mut colors.badge,
        "badge_text" => &mut colors.badge_text,
        "field" => &mut colors.field,
        _ => return None,
    })
}

/// Every color name a theme file may set, for templates and docs.
pub const COLOR_NAMES: &[&str] = &[
    "background",
    "overlay",
    "text",
    "text_secondary",
    "text_tertiary",
    "placeholder",
    "accent",
    "on_accent",
    "danger",
    "success",
    "warning",
    "border",
    "separator",
    "selection",
    "hover",
    "caret",
    "text_selection",
    "keycap",
    "keycap_text",
    "badge",
    "badge_text",
    "field",
];

/// Parses a custom theme named `name` on top of its `extends` base.
///
/// # Errors
///
/// Returns a message naming the first problem.
pub fn parse_theme(name: &str, text: &str) -> Result<Theme, String> {
    let file: ThemeFile = toml::from_str(text).map_err(|error| error.message().to_owned())?;
    let mut theme = match file.extends.as_deref() {
        None | Some("dark") => Theme::dark(),
        Some("light") => Theme::light(),
        Some(other) => return Err(format!("extends = {other:?}: use \"dark\" or \"light\"")),
    };
    name.clone_into(&mut theme.name);
    for (key, value) in &file.colors {
        let slot =
            color_slot(&mut theme.colors, key).ok_or_else(|| format!("unknown color {key:?}"))?;
        *slot = parse_color(value).map_err(|error| format!("colors.{key}: {error}"))?;
    }
    let metrics = file.metrics;
    let set = |value: Option<f32>, slot: &mut f32, name: &str, range: (f32, f32)| {
        if let Some(value) = value {
            if !(range.0..=range.1).contains(&value) {
                return Err(format!(
                    "metrics.{name} = {value} is outside {}–{}",
                    range.0, range.1
                ));
            }
            *slot = value;
        }
        Ok(())
    };
    let target = &mut theme.metrics;
    set(metrics.radius, &mut target.radius, "radius", (0.0, 24.0))?;
    set(
        metrics.row_radius,
        &mut target.row_radius,
        "row_radius",
        (0.0, 16.0),
    )?;
    set(
        metrics.font_size,
        &mut target.font_size,
        "font_size",
        (12.0, 22.0),
    )?;
    set(
        metrics.caret_width,
        &mut target.caret_width,
        "caret_width",
        (1.0, 4.0),
    )?;
    set(
        metrics.blur_opacity,
        &mut target.blur_opacity,
        "blur_opacity",
        (0.2, 1.0),
    )?;
    set(metrics.opacity, &mut target.opacity, "opacity", (0.5, 1.0))?;
    set(
        metrics.glyph_lightness,
        &mut target.glyph_lightness,
        "glyph_lightness",
        (0.1, 0.9),
    )?;
    if let Some(family) = metrics
        .font_family
        .filter(|family| !family.trim().is_empty())
    {
        target.font_family = Some(family);
    }
    Ok(theme)
}

/// One theme available to the user.
#[derive(Clone, Debug, PartialEq)]
pub struct ThemeEntry {
    pub name: String,
    pub custom: bool,
    /// Why a custom theme cannot be used.
    pub error: Option<String>,
}

/// Built-in themes, then `*.toml` files in `dir`, sorted by name.
#[must_use]
pub fn available(dir: &Path) -> Vec<ThemeEntry> {
    let mut entries = vec![
        ThemeEntry {
            name: "dark".to_owned(),
            custom: false,
            error: None,
        },
        ThemeEntry {
            name: "light".to_owned(),
            custom: false,
            error: None,
        },
    ];
    let mut custom: Vec<ThemeEntry> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "toml")
        })
        .filter_map(|path| {
            let name = path.file_stem()?.to_string_lossy().into_owned();
            if name == "dark" || name == "light" || name == "system" {
                return None;
            }
            let error = load_custom(dir, &name).err();
            Some(ThemeEntry {
                name,
                custom: true,
                error,
            })
        })
        .collect();
    custom.sort_by(|a, b| a.name.cmp(&b.name));
    entries.extend(custom);
    entries
}

#[must_use]
pub fn custom_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.toml"))
}

fn load_custom(dir: &Path, name: &str) -> Result<Theme, String> {
    let path = custom_path(dir, name);
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    parse_theme(name, &text).map_err(|error| format!("{}: {error}", path.display()))
}

/// Resolves a configured theme name. `system` follows `prefers_dark`; an
/// unknown or broken custom theme falls back to its base (or the system
/// choice) and reports why.
#[must_use]
pub fn resolve(name: &str, prefers_dark: bool, dir: &Path) -> (Theme, Option<String>) {
    let system = || {
        if prefers_dark {
            Theme::dark()
        } else {
            Theme::light()
        }
    };
    match name {
        "" | "system" => (system(), None),
        "dark" => (Theme::dark(), None),
        "light" => (Theme::light(), None),
        custom => match load_custom(dir, custom) {
            Ok(theme) => (theme, None),
            Err(error) => {
                let fallback = std::fs::read_to_string(custom_path(dir, custom))
                    .ok()
                    .and_then(|text| toml::from_str::<toml::Table>(&text).ok())
                    .and_then(|table| table.get("extends")?.as_str().map(str::to_owned));
                let theme = match fallback.as_deref() {
                    Some("light") => Theme::light(),
                    Some("dark") => Theme::dark(),
                    _ => system(),
                };
                (theme, Some(format!("theme {custom:?}: {error}")))
            }
        },
    }
}

/// A starter file listing every setting of `base`, all commented out.
#[must_use]
pub fn template(base: &Theme) -> String {
    use std::fmt::Write as _;

    let mut text = format!(
        "# Askoala theme. Uncomment and change what you need; the rest comes from\n\
         # `extends`. Colors are #rrggbb or #rrggbbaa.\n\
         extends = \"{}\"\n\n[colors]\n",
        if base.dark { "dark" } else { "light" }
    );
    let mut colors = base.colors.clone();
    for name in COLOR_NAMES {
        if let Some(color) = color_slot(&mut colors, name) {
            let _ = writeln!(text, "# {name} = \"{}\"", hex(*color));
        }
    }
    let metrics = &base.metrics;
    let _ = write!(
        text,
        "\n[metrics]\n# radius = {}\n# row_radius = {}\n# font_size = {}\n\
         # font_family = \"Inter\"\n# caret_width = {}\n# blur_opacity = {}\n\
         # opacity = {}\n# glyph_lightness = {}\n",
        metrics.radius,
        metrics.row_radius,
        metrics.font_size,
        metrics.caret_width,
        metrics.blur_opacity,
        metrics.opacity,
        metrics.glyph_lightness
    );
    text
}

/// `#rrggbbaa` for a color.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to 0–255 first"
)]
pub fn hex(color: Hsla) -> String {
    let rgba = Rgba::from(color);
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}{:02x}",
        channel(rgba.r),
        channel(rgba.g),
        channel(rgba.b),
        channel(rgba.a)
    )
}

static ACTIVE: RwLock<Option<Arc<Theme>>> = RwLock::new(None);

/// Makes `theme` the one every window draws with; the caller refreshes
/// windows afterwards.
pub fn set_active(theme: Theme) {
    if let Ok(mut active) = ACTIVE.write() {
        *active = Some(Arc::new(theme));
    }
}

/// The active theme, Dark until one is set.
#[must_use]
pub fn active() -> Arc<Theme> {
    ACTIVE
        .read()
        .ok()
        .and_then(|active| active.clone())
        .unwrap_or_else(|| Arc::new(Theme::dark()))
}

// Shorthands for render code.
#[must_use]
pub fn text() -> Hsla {
    active().colors.text
}
#[must_use]
pub fn muted() -> Hsla {
    active().colors.text_secondary
}
#[must_use]
pub fn tertiary() -> Hsla {
    active().colors.text_tertiary
}
#[must_use]
pub fn accent() -> Hsla {
    active().colors.accent
}
#[must_use]
pub fn on_accent() -> Hsla {
    active().colors.on_accent
}
#[must_use]
pub fn danger() -> Hsla {
    active().colors.danger
}
#[must_use]
pub fn border() -> Hsla {
    active().colors.border
}
#[must_use]
pub fn separator() -> Hsla {
    active().colors.separator
}
#[must_use]
pub fn selection() -> Hsla {
    active().colors.selection
}
#[must_use]
pub fn hover() -> Hsla {
    active().colors.hover
}
#[must_use]
pub fn overlay() -> Hsla {
    active().colors.overlay
}
#[must_use]
pub fn field() -> Hsla {
    active().colors.field
}

#[cfg(test)]
mod tests {
    use super::{Theme, available, hex, parse_color, parse_theme, resolve, template};

    #[test]
    fn parses_colors() {
        assert_eq!(hex(parse_color("#ff6363").unwrap()), "#ff6363ff");
        assert_eq!(hex(parse_color("#00000080").unwrap()), "#00000080");
        assert!(parse_color("ff6363").is_err());
        assert!(parse_color("#ff63").is_err());
        assert!(parse_color("#gggggg").is_err());
    }

    #[test]
    fn custom_themes_extend_a_base_and_reject_mistakes() {
        let theme = parse_theme(
            "sunset",
            "extends = \"light\"\n[colors]\naccent = \"#ff6363\"\n[metrics]\nradius = 6\n",
        )
        .unwrap();
        assert!(!theme.dark);
        assert_eq!(hex(theme.colors.accent), "#ff6363ff");
        assert!((theme.metrics.radius - 6.0).abs() < f32::EPSILON);
        assert_eq!(theme.colors.text, Theme::light().colors.text, "inherited");

        assert!(
            parse_theme("x", "[colors]\naccnet = \"#fff000\"\n")
                .unwrap_err()
                .contains("accnet")
        );
        assert!(parse_theme("x", "[colors]\ntext = \"red\"\n").is_err());
        assert!(parse_theme("x", "[metrics]\nfont_size = 80\n").is_err());
        assert!(parse_theme("x", "extends = \"solarized\"\n").is_err());
        assert!(
            parse_theme("x", "colour = 1\n").is_err(),
            "unknown top-level key"
        );
    }

    #[test]
    fn templates_round_trip_and_cover_every_color() {
        let text = template(&Theme::dark());
        let uncommented: String = text
            .lines()
            .map(|line| {
                line.strip_prefix("# ")
                    .filter(|_| line.contains(" = "))
                    .unwrap_or(line)
            })
            .filter(|line| !line.starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n");
        let theme = parse_theme("copy", &uncommented).unwrap();
        // Colors round-trip through 8-bit hex, so compare them that way.
        let mut copied = theme.colors.clone();
        let mut original = Theme::dark().colors;
        for name in super::COLOR_NAMES {
            let a = super::color_slot(&mut copied, name).map(|color| hex(*color));
            let b = super::color_slot(&mut original, name).map(|color| hex(*color));
            assert_eq!(a, b, "{name}");
        }
        assert!((theme.metrics.radius - Theme::dark().metrics.radius).abs() < f32::EPSILON);
    }

    #[test]
    fn resolves_system_builtin_custom_and_broken_themes() {
        let dir = tempfile::tempdir().unwrap();
        assert!(resolve("system", true, dir.path()).0.dark);
        assert!(!resolve("system", false, dir.path()).0.dark);
        assert!(!resolve("light", true, dir.path()).0.dark);

        std::fs::write(dir.path().join("mine.toml"), "extends = \"light\"\n").unwrap();
        std::fs::write(
            dir.path().join("broken.toml"),
            "extends = \"light\"\n[colors]\ntext = \"oops\"\n",
        )
        .unwrap();
        let (mine, error) = resolve("mine", true, dir.path());
        assert_eq!(
            (mine.name.as_str(), mine.dark, error),
            ("mine", false, None)
        );
        let (broken, error) = resolve("broken", true, dir.path());
        assert!(!broken.dark, "falls back to its base");
        assert!(error.unwrap().contains("colors.text"));
        let (missing, error) = resolve("missing", true, dir.path());
        assert!(missing.dark && error.is_some());

        let names: Vec<String> = available(dir.path())
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        assert_eq!(names, ["dark", "light", "broken", "mine"]);
    }
}
