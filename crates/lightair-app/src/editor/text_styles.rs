//! The Text panel's styles: words to add, in kinds (Basic, Bold, Labels…), each drawn in one of
//! the fonts every Lightair app ships, so a style looks the same on the desktop and the phones.
//! Their cards are pictures of the style drawn by the renderer itself (made once, off the
//! window's thread, kept in the cache folder), so a card shows the font, outline and box the
//! canvas will.

use std::path::PathBuf;

use lightair_fonts::FontRef;
use lightair_render::sequence::TextStyle;
use lightair_render::sequence::Transform;

/// One style: what the card shows and what a click adds.
pub(super) struct Style {
    pub name: &'static str,
    pub kind: &'static str,
    /// The words on its card and in the clip it adds.
    pub words: &'static str,
    font: Option<(&'static str, u16)>,
    /// Its size in a 1080-high picture.
    size: f32,
    color: u32,
    bold: bool,
    background: Option<(u32, f32)>,
    outline: Option<u32>,
    /// Lower thirds: left-aligned, narrower, at the lower left.
    lower: bool,
    /// Where it goes, as fractions of the picture from its centre.
    at: (f32, f32),
}

/// The kinds, in the panel's order.
pub(super) const KINDS: [&str; 11] = [
    "Basic",
    "Bold",
    "Labels",
    "Lower thirds",
    "Outline",
    "Neon",
    "Elegant",
    "Handwritten",
    "Playful",
    "Retro",
    "Social",
];

const fn s(
    name: &'static str,
    kind: &'static str,
    words: &'static str,
    font: Option<(&'static str, u16)>,
    size: f32,
    color: u32,
) -> Style {
    Style {
        name,
        kind,
        words,
        font,
        size,
        color,
        bold: false,
        background: None,
        outline: None,
        lower: false,
        at: (0.0, 0.0),
    }
}

impl Style {
    const fn bold(mut self) -> Style {
        self.bold = true;
        self
    }
    const fn boxed(mut self, colour: u32, opacity: f32) -> Style {
        self.background = Some((colour, opacity));
        self
    }
    const fn outlined(mut self, colour: u32) -> Style {
        self.outline = Some(colour);
        self
    }
    const fn lower(mut self) -> Style {
        self.lower = true;
        self.at = (-0.26, 0.3);
        self
    }
    const fn at(mut self, x: f32, y: f32) -> Style {
        self.at = (x, y);
        self
    }

    /// The style for a picture of `size`, and where it goes.
    pub fn make(&self, size: (u32, u32)) -> (TextStyle, Transform) {
        let (w, h) = (size.0 as f32, size.1 as f32);
        let style = TextStyle {
            text: self.words.into(),
            size: self.size * h / 1080.0,
            color: self.color,
            bold: self.bold,
            align: if self.lower { 0 } else { 1 },
            background: self.background,
            outline: self.outline,
            width: w * if self.lower { 0.4 } else { 0.8 },
            font: self.font.map(|(family, weight)| FontRef::new(family, weight)),
        };
        (style, Transform { x: self.at.0 * w, y: self.at.1 * h, ..Transform::default() })
    }
}

const fn f(family: &'static str, weight: u16) -> Option<(&'static str, u16)> {
    Some((family, weight))
}

const WHITE: u32 = 0xFFFFFF;
const INK: u32 = 0x111111;

/// Every style, kind by kind.
pub(super) const STYLES: &[Style] = &[
    // Basic
    s("Title", "Basic", "Title", None, 110.0, WHITE).bold(),
    s("Subtitle", "Basic", "Subtitle", None, 60.0, WHITE).outlined(0x000000).at(0.0, 0.3),
    s("Heading", "Basic", "Heading", f("Montserrat", 700), 84.0, WHITE),
    s("Body", "Basic", "Body text", f("Inter", 400), 48.0, WHITE),
    s("Caption", "Basic", "Caption", f("Inter", 500), 46.0, WHITE).boxed(0x000000, 0.6).at(0.0, 0.36),
    s("Small print", "Basic", "Small print", f("Inter", 400), 34.0, 0xD4D4D8).at(0.0, 0.42),
    // Bold
    s("Headline", "Bold", "HEADLINE", f("Anton", 400), 140.0, WHITE),
    s("Impact", "Bold", "IMPACT", f("Bebas Neue", 400), 170.0, 0xFACC15),
    s("Poster", "Bold", "POSTER", f("Oswald", 700), 130.0, WHITE),
    s("Block", "Bold", "Block", f("Archivo Black", 400), 110.0, WHITE),
    s("Slab", "Bold", "Slab", f("Alfa Slab One", 400), 120.0, 0xF97316),
    s("Sport", "Bold", "SPORT", f("Russo One", 400), 110.0, WHITE),
    s("Condensed", "Bold", "CONDENSED", f("Barlow Condensed", 700), 130.0, WHITE),
    s("Marquee", "Bold", "MARQUEE", f("Bungee", 400), 96.0, 0x67E8F9),
    // Labels
    s("Label", "Labels", "NEW", f("Inter", 800), 52.0, INK).boxed(0xFACC15, 1.0).at(0.32, -0.32),
    s("Black box", "Labels", "Black box", f("Inter", 700), 56.0, WHITE).boxed(INK, 1.0),
    s("White box", "Labels", "White box", f("Inter", 700), 56.0, INK).boxed(WHITE, 1.0),
    s("Breaking", "Labels", "BREAKING", f("Oswald", 700), 64.0, WHITE).boxed(0xE11D48, 1.0).at(-0.3, 0.28),
    s("Pill", "Labels", "Pill", f("Poppins", 600), 52.0, WHITE).boxed(0x3B82F6, 1.0),
    s("Sticker", "Labels", "Sticker", f("Fredoka", 600), 60.0, INK).boxed(0xA3E635, 1.0).at(0.3, -0.3),
    s("Quote", "Labels", "“A few words”", None, 64.0, WHITE).boxed(0x000000, 0.55),
    s("Sale", "Labels", "50% OFF", f("Anton", 400), 84.0, WHITE).boxed(0xF97316, 1.0).at(0.3, -0.3),
    // Lower thirds
    s("Lower third", "Lower thirds", "Name · Role", None, 46.0, WHITE).bold().boxed(0x111827, 0.85).lower(),
    s("Lower third light", "Lower thirds", "Name · Role", f("Inter", 600), 46.0, INK).boxed(WHITE, 0.92).lower(),
    s("Lower third blue", "Lower thirds", "Name · Role", f("Poppins", 600), 46.0, WHITE).boxed(0x1D4ED8, 1.0).lower(),
    s("Lower third minimal", "Lower thirds", "Name · Role", f("Poppins", 500), 50.0, WHITE).outlined(0x000000).lower(),
    s("Lower third serif", "Lower thirds", "Name · Role", f("Playfair Display", 700), 50.0, WHITE)
        .boxed(0x000000, 0.7)
        .lower(),
    s("Lower third yellow", "Lower thirds", "NAME · ROLE", f("Montserrat", 800), 44.0, INK)
        .boxed(0xFACC15, 1.0)
        .lower(),
    // Outline
    s("Meme", "Outline", "MEME TEXT", f("Anton", 400), 130.0, WHITE).outlined(0x000000).at(0.0, -0.34),
    s("Comic", "Outline", "POW!", f("Bangers", 400), 160.0, 0xFACC15).outlined(0x000000),
    s("Bubble", "Outline", "Bubble", f("Fredoka", 700), 130.0, WHITE).outlined(0x7C3AED),
    s("Gamer", "Outline", "GG", f("Russo One", 400), 140.0, 0x67E8F9).outlined(0x000000),
    s("Pop", "Outline", "Pop", f("Poppins", 800), 130.0, 0xF472B6).outlined(WHITE),
    s("Shout", "Outline", "Look!", f("Montserrat", 800), 120.0, 0xFACC15).outlined(0x000000),
    // Neon
    s("Neon", "Neon", "Neon", f("Righteous", 400), 130.0, 0x67E8F9).outlined(0x0E7490),
    s("Neon pink", "Neon", "Neon", f("Righteous", 400), 130.0, 0xF9A8D4).outlined(0xBE185D),
    s("Neon green", "Neon", "Neon", f("Righteous", 400), 130.0, 0x86EFAC).outlined(0x15803D),
    s("Neon violet", "Neon", "Neon", f("Righteous", 400), 130.0, 0xD8B4FE).outlined(0x7E22CE),
    s("Neon orange", "Neon", "Neon", f("Righteous", 400), 130.0, 0xFDBA74).outlined(0xC2410C),
    s("Neon yellow", "Neon", "Neon", f("Righteous", 400), 130.0, 0xFDE68A).outlined(0xA16207),
    // Elegant
    s("Classic", "Elegant", "Classic", f("Playfair Display", 700), 110.0, WHITE),
    s("Editorial", "Elegant", "Editorial", f("DM Serif Display", 400), 110.0, WHITE),
    s("Fashion", "Elegant", "Fashion", f("Abril Fatface", 400), 120.0, WHITE),
    s("Book", "Elegant", "Once upon a time", f("Lora", 500), 72.0, 0xF5F5F4),
    s("Gold", "Elegant", "Gold", f("Playfair Display", 700), 120.0, 0xF5D08A),
    s("Invitation", "Elegant", "You’re invited", f("DM Serif Display", 400), 64.0, INK).boxed(0xFAF7F0, 1.0),
    // Handwritten
    s("Marker", "Handwritten", "Marker", f("Permanent Marker", 400), 100.0, WHITE),
    s("Notebook", "Handwritten", "Notebook", f("Caveat", 600), 120.0, WHITE),
    s("Signature", "Handwritten", "Signature", f("Satisfy", 400), 110.0, WHITE),
    s("Retro script", "Handwritten", "Retro", f("Lobster", 400), 120.0, 0xFB7185),
    s("Surf", "Handwritten", "Surf", f("Pacifico", 400), 100.0, 0xFDE68A),
    s("Script", "Handwritten", "Script", f("Dancing Script", 700), 120.0, WHITE),
    // Playful
    s("Rounded", "Playful", "Rounded", f("Fredoka", 600), 110.0, WHITE),
    s("Kids", "Playful", "Hooray", f("Baloo 2", 800), 120.0, 0xFDE047),
    s("Soft", "Playful", "Soft", f("Quicksand", 700), 100.0, WHITE),
    s("Friendly", "Playful", "Friendly", f("Comfortaa", 700), 96.0, 0xA5F3FC),
    s("Party", "Playful", "PARTY", f("Bangers", 400), 140.0, 0xF472B6).outlined(0x1E1B4B),
    // Retro
    s("Pixel", "Retro", "PIXEL", f("Press Start 2P", 400), 56.0, WHITE),
    s("Terminal", "Retro", "> hello_", f("VT323", 400), 90.0, 0x4ADE80).boxed(0x000000, 0.75),
    s("8-bit", "Retro", "8-BIT", f("Silkscreen", 400), 90.0, 0xFACC15),
    s("Disco", "Retro", "Disco", f("Righteous", 400), 120.0, 0xF0ABFC),
    s("Typewriter", "Retro", "Typed", f("Space Mono", 400), 72.0, WHITE),
    // Social
    s("Subscribe", "Social", "SUBSCRIBE", f("Inter", 800), 60.0, WHITE).boxed(0xE11D48, 1.0).at(0.3, 0.32),
    s("Follow", "Social", "Follow", f("Poppins", 700), 56.0, INK).boxed(WHITE, 1.0).at(0.3, 0.32),
    s("Hashtag", "Social", "#lightair", f("DM Sans", 800), 72.0, 0x60A5FA),
    s("Chapter", "Social", "Chapter 1", f("Space Grotesk", 700), 90.0, WHITE),
    s("Question", "Social", "What do you think?", f("Inter", 700), 64.0, WHITE).boxed(0x000000, 0.6),
    s("Link", "Social", "link in bio", f("Inter", 600), 54.0, WHITE).boxed(0x7C3AED, 1.0).at(0.0, 0.36),
];

/// A style by its name (any case).
pub(super) fn named(name: &str) -> Option<&'static Style> {
    STYLES.iter().find(|s| s.name.eq_ignore_ascii_case(name))
}

/// Whether a style matches what's typed in the panel's search (its name, kind or words).
pub(super) fn matches(s: &Style, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    q.is_empty() || [s.name, s.kind, s.words, s.font.map_or("", |f| f.0)].iter().any(|t| t.to_lowercase().contains(&q))
}

/// The cards' pictures: in the cache folder, named for what they show (a style that changes
/// gets a new one).
pub(super) struct Cards {
    dir: PathBuf,
    /// Each style's picture, once made (by index in [`STYLES`]).
    pub pictures: Vec<Option<PathBuf>>,
    making: bool,
}

impl Cards {
    pub fn new() -> Cards {
        Cards {
            dir: lightair_platform::paths::data_dir().join("cache").join("text-styles"),
            pictures: Vec::new(),
            making: false,
        }
    }

    /// Whether the pictures should be made now (once).
    pub fn want(&mut self) -> Option<PathBuf> {
        if self.making || !self.pictures.is_empty() {
            return None;
        }
        self.making = true;
        Some(self.dir.clone())
    }

    pub fn made(&mut self, pictures: Vec<Option<PathBuf>>) {
        self.making = false;
        self.pictures = pictures;
    }
}

/// The card's picture size (twice its points, for Retina).
const CARD: (u32, u32) = (300, 120);

/// Makes every card's picture that isn't in `dir` yet (off the window's thread): the style's
/// words drawn by the renderer, fitted inside the card, on transparent pixels.
pub(super) fn make_cards(dir: &std::path::Path) -> Vec<Option<PathBuf>> {
    lightair_preview::install_fonts();
    let _ = std::fs::create_dir_all(dir);
    STYLES
        .iter()
        .map(|st| {
            // drawn big, then shrunk to fit: the same shapes the canvas draws, crisp at the card's size
            let (mut style, _) = st.make((1920, 1080));
            style.width = 4000.0;
            let key = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                serde_json::to_string(&style).unwrap_or_default().hash(&mut h);
                format!("{:016x}.png", h.finish())
            };
            let path = dir.join(key);
            if path.is_file() {
                return Some(path);
            }
            let r = lightair_render::generate::text(&style);
            let (w, h) = r.size;
            let img = image::RgbaImage::from_raw(w, h, r.rgba)?;
            // (with room around it: at most three quarters of the card's width, under half its height)
            let k = ((CARD.0 as f32 * 0.74) / w as f32).min((CARD.1 as f32 * 0.46) / h as f32).min(1.0);
            let (fw, fh) = (((w as f32 * k).round() as u32).max(1), ((h as f32 * k).round() as u32).max(1));
            // (shrunk premultiplied, so edges don't darken; then back to plain colour for the file)
            let mut small = image::imageops::resize(&img, fw, fh, image::imageops::FilterType::Lanczos3);
            for p in small.pixels_mut() {
                let a = p[3] as u32;
                if a > 0 && a < 255 {
                    for c in 0..3 {
                        p[c] = ((p[c] as u32 * 255 + a / 2) / a).min(255) as u8;
                    }
                }
            }
            let mut card = image::RgbaImage::new(CARD.0, CARD.1);
            image::imageops::overlay(&mut card, &small, ((CARD.0 - fw) / 2) as i64, ((CARD.1 - fh) / 2) as i64);
            card.save(&path).ok()?;
            Some(path)
        })
        .collect()
}
