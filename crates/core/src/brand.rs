//! The operator's own branding of a hosted install: a product name, a
//! colour, light or dark, and up to three images. Images are checked from
//! their bytes (type, size in pixels) and never decoded.

use serde::{Deserialize, Serialize};

use crate::hosted::{hex_color, logo_type, product_name};
use crate::ValidationErrors;

/// Light or dark, for the dashboard and portals.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrandTheme {
    /// Each person's choice.
    #[default]
    Choice,
    Light,
    Dark,
}

/// The operator's settings; everything unset looks like mcp-forge.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InstallBranding {
    /// 1 to 60 characters. Setting it replaces mcp-forge's name everywhere.
    pub product_name: Option<String>,
    /// `#rrggbb`.
    pub primary_color: Option<String>,
    pub theme: BrandTheme,
}

impl InstallBranding {
    /// Checks the settings, trims the name and lower-cases the colour.
    pub fn normalized(mut self) -> Result<Self, ValidationErrors> {
        let mut errs = ValidationErrors::default();
        if let Some(n) = &mut self.product_name {
            *n = product_name(n, &mut errs);
            if n.chars().any(char::is_control) {
                errs.push("product_name", "can't contain line breaks or tabs");
            }
        }
        if let Some(c) = &mut self.primary_color {
            *c = hex_color("primary_color", c, &mut errs);
        }
        errs.into_result().map(|()| self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrandImage {
    Logo,
    /// Shown in browser tabs.
    Icon,
    /// Beside the sign-in form.
    Picture,
}

impl BrandImage {
    /// The refusal of an image over [`max_bytes`](Self::max_bytes).
    pub fn too_big(self) -> ValidationErrors {
        let most = match self.max_bytes() / 1024 {
            1024 => "1 MiB".to_owned(),
            kib => format!("{kib} KiB"),
        };
        ValidationErrors::single(
            self.as_str(),
            format!("{} must be at most {most}.", self.label()),
        )
    }

    pub const ALL: [Self; 3] = [Self::Logo, Self::Icon, Self::Picture];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Logo => "logo",
            Self::Icon => "icon",
            Self::Picture => "picture",
        }
    }

    /// Largest file accepted.
    pub const fn max_bytes(self) -> usize {
        match self {
            Self::Logo => 256 * 1024,
            Self::Icon => 64 * 1024,
            Self::Picture => 1024 * 1024,
        }
    }

    /// Smallest and largest side, in pixels.
    const fn sides(self) -> (u32, u32) {
        match self {
            Self::Logo => (32, 2048),
            Self::Icon => (32, 512),
            Self::Picture => (300, 2400),
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Logo => "The logo",
            Self::Icon => "The browser icon",
            Self::Picture => "The sign-in picture",
        }
    }
}

/// What an image's own bytes say about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageInfo {
    pub content_type: &'static str,
    pub width: u32,
    pub height: u32,
}

/// Checks an uploaded image. Errors name the field `kind.as_str()`.
pub fn check_brand_image(kind: BrandImage, bytes: &[u8]) -> Result<ImageInfo, ValidationErrors> {
    let refuse = |why: String| {
        Err(ValidationErrors::single(
            kind.as_str(),
            format!("{} {why}", kind.label()),
        ))
    };
    if bytes.len() > kind.max_bytes() {
        return Err(kind.too_big());
    }
    let Some(content_type) = logo_type(bytes) else {
        return refuse("must be a PNG or WebP image.".into());
    };
    let header = if content_type == "image/png" {
        png_header(bytes)
    } else {
        webp_header(bytes)
    };
    let Some((width, height, animated)) = header else {
        return refuse("can't be read. Save it again as PNG or WebP.".into());
    };
    if animated {
        return refuse("is animated. Use a still image.".into());
    }
    if kind == BrandImage::Icon && width != height {
        return refuse(format!("must be square. This one is {width} by {height}."));
    }
    let (min, max) = kind.sides();
    if [width, height].iter().any(|s| !(min..=max).contains(s)) {
        return refuse(format!(
            "must be {min} to {max} pixels on each side. This one is {width} by {height}."
        ));
    }
    Ok(ImageInfo {
        content_type,
        width,
        height,
    })
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn le24(b: &[u8], at: usize) -> Option<u32> {
    let c = b.get(at..at + 3)?;
    Some(u32::from(c[0]) | u32::from(c[1]) << 8 | u32::from(c[2]) << 16)
}

/// Width, height, and whether an `acTL` chunk before the image data makes
/// it an animation.
fn png_header(b: &[u8]) -> Option<(u32, u32, bool)> {
    if b.get(12..16)? != b"IHDR" {
        return None;
    }
    let (w, h) = (be32(b, 16)?, be32(b, 20)?);
    let mut at = 8;
    while let (Some(len), Some(kind)) = (be32(b, at), b.get(at + 4..at + 8)) {
        match kind {
            b"acTL" => return Some((w, h, true)),
            b"IDAT" => break,
            _ => at = at.checked_add(len as usize)?.checked_add(12)?,
        }
    }
    Some((w, h, false))
}

/// The three WebP forms: lossy, lossless and extended.
fn webp_header(b: &[u8]) -> Option<(u32, u32, bool)> {
    match b.get(12..16)? {
        b"VP8 " => {
            if b.get(23..26)? != [0x9d, 0x01, 0x2a] {
                return None;
            }
            let side = |at: usize| {
                Some(u32::from(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?)) & 0x3fff)
            };
            Some((side(26)?, side(28)?, false))
        }
        b"VP8L" => {
            if *b.get(20)? != 0x2f {
                return None;
            }
            let bits = u32::from_le_bytes(b.get(21..25)?.try_into().ok()?);
            Some(((bits & 0x3fff) + 1, (bits >> 14 & 0x3fff) + 1, false))
        }
        b"VP8X" => {
            let animated = b.get(20)? & 0x02 != 0;
            Some((le24(b, 24)? + 1, le24(b, 27)? + 1, animated))
        }
        _ => None,
    }
}

/// Colours that are safe to use together, worked out from one `#rrggbb`.
/// `ui/src/lib/brandPalette.ts` does the same sums; both are tested against
/// `crates/core/tests/brand_colors.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Palette {
    /// Buttons.
    pub primary: String,
    /// Text on buttons.
    pub on_primary: String,
    /// Links, active items and focus rings.
    pub link: String,
    /// The sign-in panel, and tinted parts of the dashboard.
    pub tint: String,
}

const LIGHT_PAGE: &str = "#fcfaf6";
const DARK_PAGE: &str = "#171815";

/// Expects a checked `#rrggbb`; other text counts as black.
pub fn palette(color: &str, dark: bool) -> Palette {
    let (page, text) = if dark {
        (DARK_PAGE, "#f4f1e9")
    } else {
        (LIGHT_PAGE, "#24241e")
    };
    let color = &mix(color, color, 0.0);
    let (primary, tint) = if dark {
        (
            until(color, "#ffffff", &[page], 3.0),
            mix(page, color, 0.16),
        )
    } else {
        (color.clone(), mix("#ffffff", color, 0.12))
    };
    Palette {
        on_primary: text_on(&primary),
        link: until(color, text, &[page, &tint], 4.5),
        primary,
        tint,
    }
}

fn rgb(hex: &str) -> [f64; 3] {
    [1, 3, 5].map(|i| {
        hex.get(i..i + 2)
            .and_then(|h| u8::from_str_radix(h, 16).ok())
            .map_or(0.0, f64::from)
    })
}

/// `a` with the share `t` of `b` mixed in.
fn mix(a: &str, b: &str, t: f64) -> String {
    let (a, b) = (rgb(a), rgb(b));
    let c = |i: usize| (a[i] + (b[i] - a[i]) * t).round() as u8;
    format!("#{:02x}{:02x}{:02x}", c(0), c(1), c(2))
}

/// WCAG contrast between two `#rrggbb` colours.
fn contrast(a: &str, b: &str) -> f64 {
    let light = |hex: &str| {
        let [r, g, b] = rgb(hex).map(|v| {
            let v = v / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
    };
    let (a, b) = (light(a), light(b));
    a.max(b) / a.min(b)
}

/// `color` moved towards `to` in 5% steps until it has `least` contrast on
/// every ground.
fn until(color: &str, to: &str, grounds: &[&str], least: f64) -> String {
    (0..=20)
        .map(|i| mix(color, to, f64::from(i) / 20.0))
        .find(|c| grounds.iter().all(|g| contrast(c, g) >= least))
        .unwrap_or_else(|| to.to_owned())
}

fn text_on(ground: &str) -> String {
    let better = if contrast(ground, "#ffffff") >= contrast(ground, "#1b1500") {
        "#ffffff"
    } else {
        "#1b1500"
    };
    if contrast(ground, better) >= 4.5 {
        better.to_owned()
    } else {
        "#000000".to_owned()
    }
}

#[cfg(test)]
#[path = "../tests/unit/brand.rs"]
mod tests;
