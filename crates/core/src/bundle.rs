//! Picks which files of an uploaded bundle mean what, by name, as PolyPlus `DiskAssetReader` does.

use crate::container::guarded_json;
use crate::controller::{self, Controller};
use crate::issues::Report;
use crate::molang::{Interner, Rules};
use std::collections::HashSet;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Parts {
    pub geometry: Option<usize>,
    /// A cosmetic's animation, or an emote when there is no geometry.
    pub animation: Option<usize>,
    pub texture: Option<usize>,
    pub sheet: Option<usize>,
    pub glow: Option<usize>,
    pub controllers: Vec<usize>,
}

/// First of each kind in path order, skipping macOS `._` forks. A `textures/` PNG wins.
pub fn parts(names: &[&str]) -> Parts {
    let (order, lower) = in_order(names);
    let first = |test: &dyn Fn(&str) -> bool| order.iter().copied().find(|&i| test(&lower[i]));

    Parts {
        geometry: first(&|n| n.ends_with(".geo.json") && !n.ends_with("player.geo.json")),
        animation: first(&|n| {
            n.ends_with(".json")
                && !n.ends_with(".geo.json")
                && !n.ends_with(".emote.json")
                && !is_controller_file(n)
                && file_name(n) != "pet.json"
        }),
        texture: first(&|n| n.starts_with("textures/") && n.ends_with(".png"))
            .or_else(|| first(&|n| n.ends_with(".png"))),
        sheet: first(&|n| n.ends_with(".sheet")),
        glow: None,
        controllers: order
            .iter()
            .copied()
            .filter(|&i| is_controller_file(&lower[i]))
            .collect(),
    }
}

pub fn cape_parts(names: &[&str]) -> Parts {
    let (order, lower) = in_order(names);
    let glow_stem = |i: usize| {
        let file = file_name(&lower[i]);
        ["_glow.png", ".glow.png", "_emissive.png", ".emissive.png"]
            .iter()
            .find_map(|suffix| file.strip_suffix(suffix))
    };
    let stem = |i: usize| {
        let file = file_name(&lower[i]);
        file.rsplit_once('.').map_or(file, |(stem, _)| stem)
    };
    let pngs: Vec<usize> = order
        .iter()
        .copied()
        .filter(|&i| {
            lower[i].ends_with(".png") && !lower[i].ends_with(".idx.png") && glow_stem(i).is_none()
        })
        .collect();
    let texture = pngs
        .iter()
        .copied()
        .find(|&i| file_name(&lower[i]) == "cape.png")
        .or(pngs.first().copied());
    let glow = texture.and_then(|texture| {
        let glows: Vec<(usize, &str)> = order
            .iter()
            .filter_map(|&i| Some((i, glow_stem(i)?)))
            .collect();
        let stems: HashSet<&str> = order.iter().map(|&i| stem(i)).collect();
        glows
            .iter()
            .find(|(_, glow)| *glow == stem(texture))
            .or_else(|| glows.iter().find(|(_, glow)| !stems.contains(glow)))
            .map(|&(i, _)| i)
    });
    Parts {
        texture,
        glow,
        ..parts(names)
    }
}

fn in_order(names: &[&str]) -> (Vec<usize>, Vec<String>) {
    let mut order: Vec<usize> = (0..names.len())
        .filter(|&i| !file_name(names[i]).starts_with("._"))
        .collect();
    order.sort_by_key(|&i| names[i]);
    (
        order,
        names.iter().map(|n| n.to_ascii_lowercase()).collect(),
    )
}

pub fn add_cape_glow(base: &mut [u8], glow: &[u8]) -> bool {
    if glow.is_empty() || !glow.len().is_multiple_of(4) || !base.len().is_multiple_of(glow.len()) {
        return false;
    }
    for frame in base.chunks_exact_mut(glow.len()) {
        for (pixel, glow) in frame.chunks_exact_mut(4).zip(glow.chunks_exact(4)) {
            if pixel[3] == 0 {
                pixel.copy_from_slice(glow);
                continue;
            }
            let alpha = u16::from(glow[3]);
            for channel in 0..3 {
                let added = u16::from(pixel[channel]) + u16::from(glow[channel]) * alpha / 255;
                pixel[channel] = added.min(255) as u8;
            }
            pixel[3] = pixel[3].max(glow[3]);
        }
    }
    true
}

fn is_controller_file(lower: &str) -> bool {
    lower.ends_with(".animation_controllers.json")
        || (lower.ends_with(".json") && lower.rsplit('/').nth(1) == Some("animation_controllers"))
}

pub fn controllers(
    files: &[(&str, &[u8])],
    interner: &mut Interner,
    rules: Rules,
    report: &mut Report,
) -> Vec<Controller> {
    let mut out = Vec::new();
    for (name, bytes) in files {
        if let Some(root) = guarded_json(bytes, name, report) {
            out.extend(controller::parse(name, &root, interner, rules, report));
        }
    }
    out
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Count of `frame`-sized frames stacked in `image`, at least `min`, else 1. The client's sheet rule.
pub(crate) fn vertical_frames(frame: [u32; 2], image: [u32; 2], min: u32) -> u32 {
    let [w, h] = frame;
    if h > 0 && image[0] == w && image[1].is_multiple_of(h) && image[1] / h >= min {
        image[1] / h
    } else {
        1
    }
}

/// Frame count and seconds per frame. The pace may be named as `cape.120ms.sheet` (50..=5000 ms).
pub fn cape_sheet(still: [u32; 2], sheet: [u32; 2], sheet_name: &str) -> (u32, f32) {
    let frames = vertical_frames(still, sheet, 2);
    let ms = sheet_name
        .to_ascii_lowercase()
        .strip_suffix("ms.sheet")
        .and_then(|rest| rest.rsplit('.').next()?.parse::<u32>().ok())
        .filter(|ms| (50..=5000).contains(ms))
        .unwrap_or(100);

    (frames, ms as f32 / 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_follow_the_clients_picks() {
        let names = [
            "__MACOSX/._wings.geo.json",
            "wings.geo.json",
            "player.geo.json",
            "wings.emote.json",
            "wings.animation.json",
            "wings.png",
            "textures/wings_alt.png",
            "cape.sheet",
        ];
        let p = parts(&names);
        assert_eq!(p.geometry, Some(1));
        assert_eq!(p.animation, Some(4));
        assert_eq!(p.texture, Some(6), "textures/ wins");
        assert_eq!(p.sheet, Some(7));
        assert_eq!(parts(&["a.png", "b.png"][..]).texture, Some(0));
    }

    #[test]
    fn parts_pick_no_glow() {
        let p = parts(&["a_glow.png", "cape.png"]);
        assert_eq!((p.texture, p.glow), (Some(0), None));
        let p = parts(&["cape.png", "textures/skin.png"]);
        assert_eq!(p.texture, Some(1), "a textures/ png still wins");
    }

    #[test]
    fn capes_pick_the_texture_and_glow_the_client_does() {
        fn pick<'a>(names: &[&'a str]) -> (Option<&'a str>, Option<&'a str>) {
            let p = cape_parts(names);
            (p.texture.map(|i| names[i]), p.glow.map(|i| names[i]))
        }
        for name in [
            "cape_glow.png",
            "cape.glow.png",
            "Cape_Emissive.png",
            "cape.emissive.png",
            "art_glow.png",
        ] {
            assert_eq!(pick(&["cape.png", name]), (Some("cape.png"), Some(name)));
        }
        assert_eq!(
            pick(&[
                "a.png",
                "textures/Cape.png",
                "zz_glow.png",
                "cape.emissive.png"
            ]),
            (Some("textures/Cape.png"), Some("cape.emissive.png")),
            "cape.png first, then its own glow"
        );
        assert_eq!(
            pick(&["textures/aa.idx.png", "textures/b_glow.png", "z.png"]),
            (Some("z.png"), Some("textures/b_glow.png")),
            "no textures/ preference, helpers skipped"
        );
        assert_eq!(
            pick(&["cape.png", "hat.png", "hat_glow.png"]).1,
            None,
            "another png's glow"
        );
        assert_eq!(
            pick(&["cape.png", "art.sheet", "art_glow.png"]).1,
            None,
            "any file's stem counts"
        );
        assert_eq!(pick(&["cape.png", "__MACOSX/._cape_glow.png"]).1, None);
        assert_eq!(pick(&["halo_glow.png"]), (None, None));
        let p = cape_parts(&["cape_glow.png", "cape.png", "metadata.json", "cape.sheet"]);
        assert_eq!(
            (p.texture, p.glow, p.animation, p.sheet),
            (Some(1), Some(0), Some(2), Some(3))
        );
    }

    #[test]
    fn glow_is_added_as_the_cape_layer_adds_it() {
        let mut base = [100, 0, 250, 255, 9, 9, 9, 0];
        assert!(add_cape_glow(
            &mut base,
            &[200, 50, 20, 128, 200, 50, 20, 128]
        ));
        assert_eq!(base, [200, 25, 255, 255, 200, 50, 20, 128]);

        let mut sheet = [0, 0, 0, 255].repeat(3);
        assert!(add_cape_glow(&mut sheet, &[0, 255, 0, 255]));
        assert_eq!(sheet, [0, 255, 0, 255].repeat(3), "every frame glows");

        let mut odd = [0; 12];
        assert!(!add_cape_glow(&mut odd, &[0; 8]));
        assert!(!add_cape_glow(&mut odd, &[]));
        assert_eq!(odd, [0; 12]);
    }

    #[test]
    fn cape_sheets_stack_still_sized_frames() {
        assert_eq!(cape_sheet([128, 64], [128, 1024], "cape.sheet"), (16, 0.1));
        assert_eq!(
            cape_sheet([128, 64], [128, 1024], "cape.40ms.sheet").1,
            0.1,
            "too fast"
        );
        assert_eq!(
            cape_sheet([128, 64], [128, 1024], "Cape.250MS.sheet").1,
            0.25
        );
        assert_eq!(
            cape_sheet([128, 64], [128, 100], "cape.sheet").0,
            1,
            "not whole frames"
        );
        assert_eq!(
            cape_sheet([128, 64], [64, 1024], "cape.sheet").0,
            1,
            "wrong width"
        );
    }
}
