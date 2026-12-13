//! Skia backend: draws a `Scene::build` frame onto any Skia canvas (a Freya `canvas`, a GPU or raster surface).
//! No depth test: the core's back-to-front order is exact.

use plusrenderer::build::{Buffers, GLOW};
pub use skia_safe as skia;
use skia_safe::{
    vertices::VertexMode, BlendMode, Canvas, Color, FilterMode, Image, Matrix, MipmapMode, Paint,
    Point, SamplingOptions, TileMode, Vertices,
};

/// Below this many squared texels a polygon's UVs can't pin its homography.
const MIN_UV_AREA: f32 = 1e-12;

/// `textures[slot]` is that slot's image. Runs without one are skipped.
pub fn draw(canvas: &Canvas, buffers: &Buffers, textures: &[Option<Image>]) {
    draw_with_glow(canvas, buffers, textures, &[]);
}

/// As `draw`, and `glows[slot]` is that slot's glow image, sized like the still even for a sheet,
/// drawn additively and unlit over its polygons wherever the scene marked them with
/// `Scene::set_glow`. `Plus` adds the glow's alpha too, so draw onto an opaque backdrop: on a
/// clear one, glow texels over a cape's clear texels fill those pixels in.
pub fn draw_with_glow(
    canvas: &Canvas,
    buffers: &Buffers,
    textures: &[Option<Image>],
    glows: &[Option<Image>],
) {
    let sampling = SamplingOptions::new(FilterMode::Nearest, MipmapMode::None);
    let (mut points, mut texs, mut colors, mut indices) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());

    for run in &buffers.runs {
        let glowing = run.texture & GLOW != 0;
        let images = if glowing { glows } else { textures };
        let Some(Some(image)) = images.get((run.texture & !GLOW) as usize) else {
            continue;
        };
        // UVs are 0..1. Scale the shader so they index the whole image.
        let to_uv = Matrix::scale((1.0 / image.width() as f32, 1.0 / image.height() as f32));
        let run_indices = &buffers.indices[run.start as usize..(run.start + run.count) as usize];

        // The core fans each polygon from its first vertex, so a shared first index is one
        // planar polygon. Skia maps UVs affinely per triangle, which slides the texture
        // whenever the core cuts a face differently, so each polygon gets its exact
        // perspective map instead.
        for poly in run_indices.as_chunks::<3>().0.chunk_by(|a, b| a[0] == b[0]) {
            let flat = poly.as_flattened();
            let (Some(&lo), Some(&hi)) = (flat.iter().min(), flat.iter().max()) else {
                continue;
            };
            let (lo, hi) = (lo as usize, hi as usize + 1);
            let at = |v: &[f32], i: usize| Point::new(v[i * 2], v[i * 2 + 1]);

            points.clear();
            points.extend((lo..hi).map(|i| at(&buffers.positions, i)));
            colors.clear();
            colors.extend(buffers.colors[lo..hi].iter().map(|&c| Color::new(c)));
            indices.clear();
            indices.extend(flat.iter().map(|&i| i - lo as u16));

            texs.clear();
            let local = match uv_to_screen(buffers, poly) {
                // Sampled at the screen position itself, through the projective map.
                Some(h) => {
                    texs.extend_from_slice(&points);
                    Matrix::concat(&h, &to_uv)
                }
                None => {
                    texs.extend((lo..hi).map(|i| at(&buffers.uvs, i)));
                    to_uv
                }
            };
            let Some(shader) =
                image.to_shader((TileMode::Clamp, TileMode::Clamp), sampling, &local)
            else {
                continue;
            };
            let vertices = Vertices::new_copy(
                VertexMode::Triangles,
                &points,
                &texs,
                &colors,
                Some(&indices),
            );
            let mut paint = Paint::default();
            paint.set_shader(shader);
            if glowing {
                paint.set_blend_mode(BlendMode::Plus);
            }
            // Texel times the baked light, as the WebGL shader does.
            canvas.draw_vertices(&vertices, BlendMode::Modulate, &paint);
        }
    }
}

/// The projective map from UV to screen of a planar polygon: `(x*d, y*d, d)` is affine in UV,
/// so three vertices with their view depths pin it. Uses the fan triangle with the widest UVs.
fn uv_to_screen(b: &Buffers, poly: &[[u16; 3]]) -> Option<Matrix> {
    let uv = |i: u16| (b.uvs[i as usize * 2], b.uvs[i as usize * 2 + 1]);
    let area = |&[i, j, k]: &[u16; 3]| {
        let ((u0, v0), (u1, v1), (u2, v2)) = (uv(i), uv(j), uv(k));
        ((u1 - u0) * (v2 - v0) - (u2 - u0) * (v1 - v0)).abs()
    };
    let tri = poly.iter().max_by(|a, b| area(a).total_cmp(&area(b)))?;
    if area(tri) < MIN_UV_AREA {
        return None;
    }
    let [i, j, k] = tri.map(usize::from);
    let (t, d, p) = (&b.uvs, &b.depths, &b.positions);
    #[rustfmt::skip]
    let uvs = Matrix::new_all(
        t[i * 2], t[j * 2], t[k * 2],
        t[i * 2 + 1], t[j * 2 + 1], t[k * 2 + 1],
        1.0, 1.0, 1.0,
    );
    #[rustfmt::skip]
    let screen = Matrix::new_all(
        p[i * 2] * d[i], p[j * 2] * d[j], p[k * 2] * d[k],
        p[i * 2 + 1] * d[i], p[j * 2 + 1] * d[j], p[k * 2 + 1] * d[k],
        d[i], d[j], d[k],
    );
    Some(Matrix::concat(&screen, &uvs.invert()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use plusrenderer::{Arms, Camera, Scene};
    use skia_safe::{surfaces, ImageInfo};

    #[test]
    fn draws_the_player_with_its_skin_shaded() {
        let skin = include_bytes!("../../../packages/demo/public/skin.png");
        let skin = Image::from_encoded(skia_safe::Data::new_copy(skin)).expect("skin decodes");
        let mut scene = Scene::default();
        scene.load_player(0, Arms::Wide);
        scene.pose(0.0);
        let buffers = scene.build(
            &Camera::orbit(0.0, 8.0, 70.0, [0.0, 18.0, 0.0]),
            [128.0, 128.0],
        );

        let mut surface = surfaces::raster_n32_premul((128, 128)).unwrap();
        draw(surface.canvas(), buffers, &[Some(skin)]);
        let mut pixels = vec![0u8; 128 * 128 * 4];
        let info = ImageInfo::new_n32_premul((128, 128), None);
        assert!(surface.read_pixels(&info, &mut pixels, 128 * 4, (0, 0)));

        let opaque = pixels.chunks(4).filter(|p| p[3] == 255).count();
        assert!(
            opaque > 128 * 128 / 20,
            "the player covers the middle, got {opaque} px"
        );
        assert_eq!(pixels[3], 0, "corners stay clear");
    }

    #[test]
    fn every_polygon_maps_its_uvs_exactly_onto_its_screen_corners() {
        let mut scene = Scene::default();
        scene.load_player(0, Arms::Wide);
        scene.pose(0.0);
        let b = scene.build(
            &Camera::orbit(35.0, 25.0, 30.0, [0.0, 18.0, 0.0]),
            [256.0, 256.0],
        );
        let mut mapped = 0;
        for poly in b.indices.as_chunks::<3>().0.chunk_by(|a, c| a[0] == c[0]) {
            let Some(h) = uv_to_screen(b, poly) else {
                continue;
            };
            for &i in poly.as_flattened() {
                let i = i as usize;
                let at = h.map_point((b.uvs[i * 2], b.uvs[i * 2 + 1]));
                let want = Point::new(b.positions[i * 2], b.positions[i * 2 + 1]);
                assert!((at - want).length() < 0.05, "{at:?} vs {want:?}");
            }
            mapped += 1;
        }
        assert!(mapped > 20, "most faces take the exact path, got {mapped}");
    }

    #[test]
    fn a_glow_image_adds_light_over_its_slot() {
        let fill = |color: Color| {
            let mut surface = surfaces::raster_n32_premul((64, 32)).unwrap();
            surface.canvas().clear(color);
            surface.image_snapshot()
        };
        let mut scene = Scene::default();
        scene.load_cape(0, 1, 0.1);
        scene.pose(0.0);
        let camera = Camera::orbit(180.0, 0.0, 50.0, [0.0, 16.0, 0.0]);
        let green = |scene: &mut Scene| {
            let buffers = scene.build(&camera, [64.0, 64.0]);
            let mut surface = surfaces::raster_n32_premul((64, 64)).unwrap();
            let base = [Some(fill(Color::BLACK))];
            draw_with_glow(surface.canvas(), buffers, &base, &[Some(fill(Color::GREEN))]);
            let mut pixel = [0u8; 4];
            let info = ImageInfo::new_n32_premul((1, 1), None);
            assert!(surface.read_pixels(&info, &mut pixel, 4, (32, 32)));
            pixel[1]
        };
        assert_eq!(green(&mut scene), 0);
        scene.set_glow(0, true);
        assert_eq!(green(&mut scene), 255);
    }
}
