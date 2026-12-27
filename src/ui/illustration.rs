//! Resolution-independent pairing illustration in the application's colors.
use super::*;

pub(super) fn brand(p: &Painter, center: Pos2) {
    let base = Rect::from_center_size(center, Vec2::splat(26.));
    p.rect_filled(base, 7, Color32::from_rgb(13, 51, 70));
    for (offset, color) in [
        (vec2(2.8, 1.9), Color32::from_rgb(237, 249, 251)),
        (vec2(-3.1, -1.8), Color32::from_rgb(109, 231, 211)),
    ] {
        p.rect_stroke(
            Rect::from_center_size(center + offset, vec2(8.5, 14.)),
            3.5,
            Stroke::new(2_f32, color),
            StrokeKind::Middle,
        );
    }
    p.circle_filled(
        center + vec2(3.8, 3.8),
        1.7,
        Color32::from_rgb(255, 188, 99),
    );
}

pub(super) fn pairing(ui: &Ui, center: Pos2, active: bool) {
    let p = ui.painter();
    let c = colors(ui);
    let dark = ui.visuals().dark_mode;
    let ink = if dark {
        Color32::from_rgb(130, 181, 197)
    } else {
        Color32::from_rgb(27, 69, 85)
    };
    let teal = if active { c.accent } else { c.secondary };
    let mint = if dark {
        Color32::from_rgb(81, 208, 190)
    } else {
        Color32::from_rgb(35, 180, 161)
    };
    let paper = c.canvas.lerp_to_gamma(c.panel, 0.55);
    let tint = |n| c.canvas.lerp_to_gamma(teal, n);
    let pt = |x, y| center + vec2(x, y);
    let rect = |x, y, w, h| Rect::from_center_size(pt(x, y), vec2(w, h));
    let border = |w: f32, col| Stroke::new(w, col);
    // A single shared baseline anchors the two devices.
    p.add(Shape::ellipse_filled(
        pt(1., 56.),
        vec2(113., 5.),
        ink.gamma_multiply(0.09),
    ));
    let foot = rect(-14., 41., 30., 22.);
    p.rect_filled(foot, 2, ink);
    p.rect_filled(rect(-14., 52., 62., 5.), 2.5, ink);
    let screen = rect(-14., -13., 162., 99.);
    p.rect_filled(screen, 11, ink);
    p.rect_filled(screen.shrink(4.), 7, paper);
    // Two offset rounded frames echo the app icon and Screen Mirroring.
    let back = rect(-26., -19., 43., 30.);
    let front = rect(-12., -8., 43., 30.);
    p.rect_stroke(back, 6, border(3.8, mint), StrokeKind::Middle);
    p.rect_filled(front.expand(3.), 8, paper);
    p.rect(front, 6, tint(0.07), border(3.8, teal), StrokeKind::Middle);
    let phone = rect(67., 10., 49., 94.);
    p.rect_filled(phone.expand(3.), 12, c.canvas);
    p.rect_filled(phone, 10, ink);
    p.rect_filled(phone.shrink(3.5), 7, tint(0.14));
    p.rect_filled(rect(67., -27.5, 15., 3.8), 2, ink);
    p.rect_filled(rect(67., 48., 16., 2.2), 2, ink);
    if active {
        p.circle_filled(pt(67., 11.), 11.5, teal);
        p.add(Shape::line(
            vec![pt(62., 11.), pt(65.5, 14.5), pt(72., 7.5)],
            border(2., paper),
        ));
        let orange = Color32::from_rgb(242, 156, 55);
        for (r, a) in [(11., 1.), (18., 0.72), (25., 0.43)] {
            let points = (0..=18)
                .map(|n| pt(87., -33.) + Vec2::angled(-1.42 + n as f32 * 0.069) * r)
                .collect();
            p.add(Shape::line(points, border(3., orange.gamma_multiply(a))));
        }
    } else {
        Icon::Power.paint(p, pt(67., 10.), 21., teal);
    }
}
