//! Rasterize the shared artwork offline and keep its textures across UI frames.
use super::*;

pub(super) struct Artwork {
    mark: TextureHandle,
    handset: TextureHandle,
}

impl Artwork {
    pub(super) fn new(ctx: &Context) -> Self {
        let load = |name, bytes| {
            let png = eframe::icon_data::from_png_bytes(bytes).expect("bundled artwork");
            let image = ColorImage::from_rgba_unmultiplied(
                [png.width as usize, png.height as usize],
                &png.rgba,
            );
            ctx.load_texture(name, image, TextureOptions::LINEAR)
        };
        Self {
            mark: load("mark", include_bytes!("../../assets/brand/toolbar.png")),
            handset: load("handset", include_bytes!("../../assets/brand/handset.png")),
        }
    }

    const UV: Rect = Rect::from_min_max(Pos2::ZERO, pos2(1., 1.));

    pub(super) fn brand(&self, p: &Painter, rect: Rect) {
        p.image(self.mark.id(), rect, Self::UV, Color32::WHITE);
    }

    pub(super) fn pairing(
        &self,
        p: &Painter,
        center: Pos2,
        scale: f32,
        active: bool,
        showing_code: bool,
        progress: motion::Progress,
    ) {
        let rect = Rect::from_center_size(center, vec2(216., 320.) * scale);
        let tint = if active {
            Color32::WHITE
        } else {
            Color32::from_white_alpha(115)
        };
        p.image(self.handset.id(), rect, Self::UV, tint);
        if active {
            let target = center - vec2(0., 13.) * scale;
            if showing_code {
                for (n, digit) in progress.digits.into_iter().enumerate() {
                    p.circle_filled(
                        target + vec2((n as f32 - 1.5) * 11., 0.) * scale,
                        2.5 * scale,
                        Color32::WHITE.gamma_multiply(digit),
                    );
                }
            } else {
                let pos = target
                    + vec2(1., 1.) * scale
                    + vec2(-30., 46.) * ((1. - progress.seek) * scale);
                pointer(p, pos, 0.86 * scale, progress.pointer_opacity);
            }
        }
    }
}

pub(super) fn pointer(p: &Painter, pos: Pos2, scale: f32, opacity: f32) {
    let points = [
        pos,
        pos + vec2(13., 5.4) * scale,
        pos + vec2(7., 7.) * scale,
        pos + vec2(4.5, 14.) * scale,
    ];
    let mut mesh = Mesh::default();
    for point in points {
        mesh.colored_vertex(point, SIGNAL.gamma_multiply(opacity));
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    p.add(mesh);
}

pub(super) fn cursor(p: &Painter, pos: Pos2) {
    // The tip is the projected point. Dual edges keep it legible over any screen.
    let path = [
        pos,
        pos + vec2(15., 6.2),
        pos + vec2(8., 8.),
        pos + vec2(5.2, 16.),
        pos,
    ];
    for stroke in [
        Stroke::new(3_f32, Color32::from_black_alpha(172)),
        Stroke::new(1.5_f32, Color32::WHITE),
    ] {
        p.add(Shape::line(path.to_vec(), stroke));
    }
    pointer(p, pos, 1.15, 1.);
}
