use serde::Deserialize;

use super::*;

const PNG_SIG: &[u8] = b"\x89PNG\r\n\x1a\n";

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut c = (data.len() as u32).to_be_bytes().to_vec();
    c.extend_from_slice(kind);
    c.extend_from_slice(data);
    c.extend_from_slice(&[0; 4]);
    c
}

fn png(w: u32, h: u32) -> Vec<u8> {
    let mut ihdr = w.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    [PNG_SIG, &chunk(b"IHDR", &ihdr), &chunk(b"IDAT", b"x")].concat()
}

fn webp(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut b = b"RIFF\0\0\0\0WEBP".to_vec();
    b.extend_from_slice(kind);
    b.extend_from_slice(&(data.len() as u32).to_le_bytes());
    b.extend_from_slice(data);
    b
}

fn vp8(w: u16, h: u16) -> Vec<u8> {
    let mut d = vec![0, 0, 0, 0x9d, 0x01, 0x2a];
    d.extend_from_slice(&w.to_le_bytes());
    d.extend_from_slice(&h.to_le_bytes());
    webp(b"VP8 ", &d)
}

fn vp8l(w: u32, h: u32) -> Vec<u8> {
    let mut d = vec![0x2f];
    d.extend_from_slice(&((w - 1) | ((h - 1) << 14)).to_le_bytes());
    webp(b"VP8L", &d)
}

fn vp8x(flags: u8, w: u32, h: u32) -> Vec<u8> {
    let mut d = vec![flags, 0, 0, 0];
    d.extend_from_slice(&(w - 1).to_le_bytes()[..3]);
    d.extend_from_slice(&(h - 1).to_le_bytes()[..3]);
    webp(b"VP8X", &d)
}

fn why(kind: BrandImage, bytes: &[u8]) -> String {
    let e = check_brand_image(kind, bytes).unwrap_err();
    assert_eq!(e.errors.len(), 1);
    assert_eq!(e.errors[0].field, kind.as_str());
    e.errors[0].message.clone()
}

#[test]
fn names_and_colours_are_checked() {
    let named = |n: &str| {
        InstallBranding {
            product_name: Some(n.into()),
            ..Default::default()
        }
        .normalized()
    };
    assert_eq!(
        named("  Harborline ").unwrap().product_name.unwrap(),
        "Harborline"
    );
    assert!(named(&"é".repeat(60)).is_ok());
    for bad in [&"é".repeat(61), "", "   ", "two\nlines", "tab\there"] {
        assert!(named(bad).is_err(), "{bad:?}");
    }
    let coloured = |c: &str| {
        InstallBranding {
            primary_color: Some(c.into()),
            ..Default::default()
        }
        .normalized()
    };
    assert_eq!(
        coloured("#ABCDEF").unwrap().primary_color.unwrap(),
        "#abcdef"
    );
    for bad in ["red", "#abc", "#abcdeg", "abcdef0", "#é1234"] {
        assert!(coloured(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn settings_read_and_write_as_json() {
    let b: InstallBranding = serde_json::from_str("{}").unwrap();
    assert_eq!(b, InstallBranding::default());
    assert_eq!(b.theme, BrandTheme::Choice);
    let b: InstallBranding = serde_json::from_str(r#"{"theme":"dark"}"#).unwrap();
    assert_eq!(b.theme, BrandTheme::Dark);
    assert!(serde_json::from_str::<InstallBranding>(r#"{"accent":1}"#).is_err());
}

#[test]
fn every_image_header_is_read() {
    let want = |bytes: &[u8], ct| {
        let i = check_brand_image(BrandImage::Logo, bytes).unwrap();
        assert_eq!((i.content_type, i.width, i.height), (ct, 640, 200));
    };
    want(&png(640, 200), "image/png");
    want(&vp8(640, 200), "image/webp");
    want(&vp8l(640, 200), "image/webp");
    want(&vp8x(0, 640, 200), "image/webp");
}

#[test]
fn sizes_are_limited() {
    use BrandImage::{Icon, Logo, Picture};
    for (kind, small, large) in [(Logo, 32, 2048), (Icon, 32, 512), (Picture, 300, 2400)] {
        for ok in [small, large] {
            assert!(
                check_brand_image(kind, &png(ok, ok)).is_ok(),
                "{kind:?} {ok}"
            );
        }
        for bad in [small - 1, large + 1] {
            assert!(
                why(kind, &png(bad, bad)).contains("pixels"),
                "{kind:?} {bad}"
            );
        }
        let mut b = png(small, small);
        b.resize(kind.max_bytes(), 0);
        assert!(check_brand_image(kind, &b).is_ok());
        b.push(0);
        assert!(why(kind, &b).contains("at most"), "{kind:?}");
    }
    assert_eq!(Logo.max_bytes(), 256 * 1024);
    assert_eq!(Icon.max_bytes(), 64 * 1024);
    assert_eq!(Picture.max_bytes(), 1024 * 1024);
    assert_eq!(
        why(Icon, &png(640, 200)),
        "The browser icon must be square. This one is 640 by 200."
    );
}

#[test]
fn unsafe_or_broken_images_are_refused() {
    let p = BrandImage::Picture;
    assert!(why(p, b"\xff\xd8\xff\xe0 jpeg").contains("PNG or WebP"));
    assert!(why(p, b"<svg xmlns='http://www.w3.org/2000/svg'/>").contains("PNG or WebP"));
    assert!(why(p, b"").contains("PNG or WebP"));
    for whole in [
        png(640, 400),
        vp8(640, 400),
        vp8l(640, 400),
        vp8x(0, 640, 400),
    ] {
        // Every cut before the size is complete is refused, never a panic.
        for n in 0..24 {
            assert!(check_brand_image(p, &whole[..n]).is_err(), "{n}");
        }
    }
    assert!(why(p, &vp8x(0x02, 640, 400)).contains("animated"));
    let mut apng = png(640, 400);
    let at = PNG_SIG.len() + 25;
    apng.splice(at..at, chunk(b"acTL", &[0; 8]));
    assert!(why(p, &apng).contains("animated"));
}

#[test]
fn palette_matches_the_shared_examples() {
    #[derive(Deserialize)]
    struct Example {
        color: String,
        dark: bool,
        primary: String,
        on_primary: String,
        link: String,
        tint: String,
    }
    let all: Vec<Example> = serde_json::from_str(include_str!("../brand_colors.json")).unwrap();
    assert_eq!(all.len(), 12);
    for e in all {
        let p = palette(&e.color, e.dark);
        assert_eq!(
            (p.primary, p.on_primary, p.link, p.tint),
            (e.primary, e.on_primary, e.link, e.tint),
            "{} dark={}",
            e.color,
            e.dark
        );
    }
}

#[test]
fn palette_is_readable() {
    for step in 0..512u32 {
        let c = format!(
            "#{:02x}{:02x}{:02x}",
            (step & 7) * 36,
            (step >> 3 & 7) * 36,
            (step >> 6) * 36
        );
        for (dark, page) in [(false, "#fcfaf6"), (true, "#171815")] {
            let p = palette(&c, dark);
            assert!(contrast(&p.primary, &p.on_primary) >= 4.5, "{c} {dark}");
            assert!(contrast(&p.link, page) >= 4.5, "{c} {dark}");
            assert!(contrast(&p.link, &p.tint) >= 4.5, "{c} {dark}");
            if dark {
                assert!(contrast(&p.primary, page) >= 3.0, "{c}");
            }
        }
    }
}
