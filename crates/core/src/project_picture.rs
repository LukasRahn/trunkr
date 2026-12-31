//! The picture a project goes by in the sidebar: where a logo may lie in its folder ([`find`]),
//! which SVG is drawn ([`plain_svg`]), what a logo lies on ([`ground_of`]), and the tile with a
//! letter of a project that has none ([`tile`]). The app reads the files and draws.

use std::path::Path;

use crate::chrome::Rgba;
use crate::contrast::relative_luminance;
use crate::palette::Rgb;

/// How large the picture is drawn, in px.
pub const SIDE: f32 = 22.0;
/// The most a file with a logo has, and how wide and tall the logo is at most.
pub const MAX_BYTES: u64 = 512 * 1024;
pub const MAX_SIDE: u32 = 1024;
/// A logo this much wider than tall, or taller than wide, is a word: nobody can read it so small.
pub const MAX_ASPECT: f32 = 1.6;
/// Kept in place of a file's name where the user wants no logo: the project has its letter.
pub const JUST_A_LETTER: &str = "letter";

/// The names a logo goes by, the ones made to be read when small first.
const NAMES: [&str; 4] = ["favicon", "icon", "logo", "app-icon"];
const ENDS: [&str; 6] = ["svg", "png", "ico", "webp", "jpg", "jpeg"];
/// The folders of a project where one is looked for, `""` its own. No other is opened.
const FOLDERS: [&str; 27] = [
    "",
    "public",
    "static",
    "assets",
    "src/app",
    "app",
    ".github",
    "public/icons",
    "public/images",
    "public/img",
    "static/icons",
    "static/images",
    "static/img",
    "assets/icons",
    "assets/images",
    "assets/img",
    "src/assets",
    "src/assets/icons",
    "src/assets/images",
    "resources",
    "resources/icons",
    "src-tauri/icons",
    "icons",
    "images",
    "img",
    "build",
    "assets/brand",
];

/// The logo in the project folder `root`: the first file at one of the known places that `read` can
/// read, [`MAX_BYTES`] of it at most, and `draw` can draw. No folder that is a link is gone into, so
/// `read` alone has to refuse a file that is one.
pub fn find<T>(
    root: &Path,
    read: impl Fn(&Path, u64) -> Option<Vec<u8>>,
    draw: impl Fn(&[u8]) -> Option<T>,
) -> Option<T> {
    let is_plain = |folder: &&str| {
        let mut at = root.to_path_buf();
        folder.split('/').filter(|part| !part.is_empty()).all(|part| {
            at.push(part);
            // A junction is a link here too.
            at.symlink_metadata().is_ok_and(|meta| meta.is_dir() && !meta.is_symlink())
        })
    };
    let folders: Vec<&str> = FOLDERS.into_iter().filter(is_plain).collect();
    let places = NAMES.into_iter().flat_map(|name| {
        folders.iter().flat_map(move |folder| {
            ENDS.into_iter().map(move |end| root.join(folder).join(format!("{name}.{end}")))
        })
    });
    let is_file = |file: &std::path::PathBuf| file.symlink_metadata().is_ok_and(|m| m.is_file());
    places.filter(is_file).find_map(|file| draw(&read(&file, MAX_BYTES)?))
}

/// The SVG in `bytes`, where it draws nothing but itself: every reference in it leads to a part of
/// it, it makes up no names of its own (which could spell one out), and it has no text, for whose
/// fonts all of the system's would be read. `None`: any other, or no SVG.
pub fn plain_svg(bytes: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(bytes).ok()?;
    let to_itself = |after: &str| {
        let value = after.trim_start().strip_prefix('=').map(str::trim_start);
        value.is_some_and(|value| value.starts_with("\"#") || value.starts_with("'#"))
    };
    let plain = text.contains("<svg")
        && !["<!ENTITY", "<text", ":text"].iter().any(|no| text.contains(no))
        && text.split("href").skip(1).all(to_itself);
    plain.then_some(text)
}

/// The SVG in `bytes` with nothing left in it that leads out of it: whoever draws it opens the file,
/// or the share, that an `<image>` in it names. Such a picture stays blank, a link leads nowhere.
/// `None`: no SVG, or one that makes up names of its own, which could spell a reference out.
pub fn svg_alone(bytes: &[u8]) -> Option<String> {
    const INSIDE: [&str; 6] = [
        "#",
        "data:image/png",
        "data:image/jpeg",
        "data:image/jpg",
        "data:image/gif",
        "data:image/webp",
    ];
    let text = std::str::from_utf8(bytes).ok()?;
    if !text.contains("<svg") || text.contains("<!ENTITY") {
        return None;
    }
    let stays = |after: &str| {
        let value = after.trim_start().strip_prefix('=').map(str::trim_start);
        let value = value.and_then(|value| value.strip_prefix(['"', '\'']));
        value.is_some_and(|value| INSIDE.iter().any(|to| value.starts_with(to)))
    };
    let mut parts = text.split("href");
    let mut alone = parts.next()?.to_owned();
    for part in parts {
        alone.push_str(if stays(part) { "href" } else { "gone" });
        alone.push_str(part);
    }
    Some(alone)
}

/// What a picture lies on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ground {
    /// It fills its place itself.
    Own,
    White,
    /// A white logo is seen only here.
    Dark,
}

impl Ground {
    pub const DARK: Rgba = Rgba::hex(0x1f2228);
}

/// What the square picture of the pixels `rgba` lies on: a logo that is only its lines was drawn for
/// some ground, and the theme's own may be the one it cannot be seen on.
pub fn ground_of(rgba: &[u8]) -> Ground {
    let (mut covered, mut light, mut all) = (0.0, 0.0, 0.0);
    for pixel in rgba.as_chunks::<4>().0 {
        let alpha = f64::from(pixel[3]) / 255.0;
        all += 1.0;
        covered += alpha;
        light += alpha * relative_luminance(Rgb { r: pixel[0], g: pixel[1], b: pixel[2] });
    }
    match () {
        // The corners of an app's icon are round.
        _ if covered >= 0.9 * all => Ground::Own,
        // Less than 2:1 on white.
        _ if light > 0.475 * covered => Ground::Dark,
        _ => Ground::White,
    }
}

/// The ground and the letter of a project without a logo: one of a few calm colours, always the same
/// for the same `name`. It is so dark that a white letter reads on it, in every theme.
pub fn tile(name: &str) -> (Rgba, String) {
    const GROUNDS: [u32; 8] =
        [0x5d6f8a, 0xab4f72, 0x4a7a3b, 0x2b7b78, 0x3d6fb5, 0x92682a, 0x7a5fb8, 0xa65a3f];
    let ground = GROUNDS[crate::chrome::pick(name, GROUNDS.len())];
    let letter = name.chars().find(|c| c.is_alphanumeric()).unwrap_or('?');
    (Rgba::hex(ground), letter.to_uppercase().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contrast::contrast_ratio;
    use crate::palette::ThemeId;
    use std::fs;

    fn found(root: &Path) -> Option<String> {
        let read =
            |file: &Path, max: u64| fs::read(file).ok().filter(|bytes| bytes.len() as u64 <= max);
        find(root, read, |bytes| {
            let text = std::str::from_utf8(bytes).ok()?;
            text.starts_with("good").then(|| text.to_owned())
        })
    }

    fn put(root: &Path, file: &str, text: &str) {
        let file = root.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    /// A small picture made for it goes before a large logo, wherever it lies; what cannot be drawn
    /// or is too large is passed over, and nothing but the known places is looked at.
    #[test]
    fn an_svg_reaches_nothing_beside_itself() {
        let drawn = |body: &str| svg_alone(format!("<svg>{body}</svg>").as_bytes());
        for out in [
            "<image href='//host/share/a.png'/>",
            r#"<image xlink:href = "C:\\a.png"/>"#,
            "<image href='data:image/svg+xml;base64,AA'/>",
            "<image href='&#x5c;&#x5c;host'/>",
            "<a href=\"https://a.example\"/>",
        ] {
            let alone = drawn(out).unwrap();
            assert!(!alone.contains("href"), "{alone}");
        }
        for own in ["<use href='#a'/>", r#"<image xlink:href="data:image/png;base64,AA"/>"#] {
            assert!(drawn(own).unwrap().contains(own), "{own}");
        }
        assert_eq!(svg_alone(b"<!DOCTYPE svg [<!ENTITY a 'b'>]><svg/>"), None);
        assert_eq!(svg_alone(b"plain words"), None);
    }

    #[test]
    fn a_logo_is_found_at_the_known_places_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        put(root, "marketing/logo.png", "good, but nobody asked there");
        put(root, "assets/banner.png", "good, but no logo");
        assert_eq!(found(root), None);
        put(root, "logo.png", "good logo");
        assert_eq!(found(root).as_deref(), Some("good logo"));
        put(root, "src-tauri/icons/icon.png", "good icon");
        assert_eq!(found(root).as_deref(), Some("good icon"));
        put(root, "public/favicon.ico", "good favicon");
        put(root, "public/favicon.svg", "broken");
        assert_eq!(found(root).as_deref(), Some("good favicon"));
        put(root, "public/favicon.png", &format!("good{}", " ".repeat(MAX_BYTES as usize)));
        assert_eq!(found(root).as_deref(), Some("good favicon"), "one too large is not read");
    }

    /// No folder that leads out of the project is gone into.
    #[test]
    fn a_linked_folder_is_not_gone_into() {
        let (dir, away) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        put(away.path(), "favicon.png", "good, but somewhere else");
        let link = dir.path().join("public");
        #[cfg(unix)]
        std::os::unix::fs::symlink(away.path(), &link).unwrap();
        // A junction, which needs no rights of its own.
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .args([&link, away.path()])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(link.join("favicon.png").is_file());
        assert_eq!(found(dir.path()), None);
    }

    #[test]
    fn an_svg_loads_nothing_from_outside_itself() {
        let svg = |inside: &str| format!("<svg xmlns:x=\"http://www.w3.org\">{inside}</svg>");
        for good in [
            "<path d=\"M0 0\"/>",
            "<use href=\"#a\"/>",
            "<use x:href = '#a'/><path fill=\"url(#b)\"/>",
        ] {
            assert!(plain_svg(svg(good).as_bytes()).is_some(), "{good}");
        }
        for bad in [
            "<image href=\"C:/Users/me/secret.png\"/>",
            "<image x:href='\\\\server\\share\\a.png'/>",
            "<image x:href=\"file:///etc/logo.svg\"/>",
            "<use href=\"#a\"/><image\nhref\n=\n\"../a.png\"/>",
            "<image href=\"&#x43;:/a.png\"/>",
            "<image href=\"data:image/png;base64,AAAA\"/>",
            "<text>Shop</text>",
            "<x:text>Shop</x:text>",
        ] {
            assert!(plain_svg(svg(bad).as_bytes()).is_none(), "{bad}");
        }
        let named = "<!DOCTYPE svg [<!ENTITY a \"b\">]><svg/>";
        assert!(plain_svg(named.as_bytes()).is_none());
        assert!(plain_svg(b"\x1f\x8b<svg/>").is_none(), "packed: nobody looked into it");
        assert!(plain_svg(b"<html/>").is_none());
    }

    #[test]
    fn a_logo_lies_where_it_can_be_seen() {
        let picture = |colour: [u8; 4], covered: usize| -> Vec<u8> {
            (0..100).flat_map(|n| if n < covered { colour } else { [0; 4] }).collect()
        };
        assert_eq!(ground_of(&picture([10, 20, 30, 255], 95)), Ground::Own);
        assert_eq!(ground_of(&picture([217, 42, 18, 255], 30)), Ground::White);
        assert_eq!(ground_of(&picture([0, 0, 0, 255], 30)), Ground::White);
        assert_eq!(ground_of(&picture([255, 255, 255, 255], 30)), Ground::Dark);
        assert_eq!(ground_of(&[]), Ground::Own);
    }

    #[test]
    fn a_projects_letter_reads_in_every_theme() {
        assert_eq!(tile("box office"), tile("box office"));
        assert_eq!([" shop", "42", "…", "élan"].map(|n| tile(n).1), ["S", "4", "?", "É"]);
        let light = |c: Rgba| relative_luminance(Rgb { r: c.r, g: c.g, b: c.b });
        let mut grounds: Vec<Rgba> = (0..200).map(|n| tile(&format!("p{n}")).0).collect();
        grounds.sort_by_key(|c| (c.r, c.g, c.b));
        grounds.dedup();
        assert_eq!(grounds.len(), 8, "all of them are used");
        for ground in grounds {
            assert!(contrast_ratio(1.0, light(ground)) >= 4.5, "white on {ground:?}");
            for theme in ThemeId::ALL {
                let below = light(theme.chrome().box_ground());
                assert!(contrast_ratio(light(ground), below) >= 1.6, "{ground:?} in {theme:?}");
            }
        }
    }
}
