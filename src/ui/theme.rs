use eframe::egui::*;
pub const WHITE: Color32 = Color32::WHITE;
pub const CANVAS: Color32 = Color32::from_rgb(239, 243, 247);
pub const INK: Color32 = Color32::from_rgb(20, 44, 61);
pub const MUTED: Color32 = Color32::from_rgb(91, 114, 131);
pub const BORDER: Color32 = Color32::from_rgb(222, 230, 236);
pub const PALE: Color32 = Color32::from_rgb(240, 244, 247);
pub const MINT: Color32 = Color32::from_rgb(111, 231, 206);
pub const TEAL: Color32 = Color32::from_rgb(0, 115, 108);
pub const SEA: Color32 = Color32::from_rgb(222, 246, 240);
pub const RED: Color32 = Color32::from_rgb(170, 54, 47);
pub const RED_PALE: Color32 = Color32::from_rgb(255, 236, 232);
pub const AMBER: Color32 = Color32::from_rgb(255, 192, 104);

pub fn setup(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    let candidates = if cfg!(windows) {
        vec![r"C:\Windows\Fonts\msyh.ttc", r"C:\Windows\Fonts\simhei.ttf"]
    } else {
        vec![
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/STHeiti Light.ttc",
            "/System/Library/Fonts/Supplemental/Songti.ttc",
        ]
    };
    if let Some(data) = candidates.into_iter().find_map(|f| std::fs::read(f).ok()) {
        fonts
            .font_data
            .insert("cjk".into(), FontData::from_owned(data).into());
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push("cjk".into());
        }
    }
    ctx.set_fonts(fonts);
    let mut v = Visuals::light();
    v.override_text_color = Some(INK);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1_f32, BORDER);
    v.widgets.inactive.bg_fill = PALE;
    v.widgets.inactive.bg_stroke = Stroke::new(1_f32, BORDER);
    v.widgets.hovered.bg_fill = SEA;
    v.widgets.hovered.bg_stroke = Stroke::new(1_f32, TEAL);
    v.widgets.active.bg_stroke = Stroke::new(1_f32, TEAL);
    v.selection.bg_fill = Color32::from_rgb(143, 223, 207);
    v.selection.stroke = Stroke::new(1_f32, TEAL);
    v.panel_fill = WHITE;
    v.extreme_bg_color = Color32::from_rgb(249, 251, 253);
    v.window_fill = WHITE;
    v.widgets.inactive.corner_radius = 7.into();
    v.widgets.hovered.corner_radius = 7.into();
    v.widgets.active.corner_radius = 7.into();
    ctx.set_theme(Theme::Light);
    ctx.set_visuals_of(Theme::Light, v);
    ctx.style_mut_of(Theme::Light, |s| {
        s.spacing.item_spacing = vec2(8., 8.);
        s.spacing.button_padding = vec2(10., 5.);
        s.spacing.interact_size.y = 30.;
        s.text_styles
            .insert(TextStyle::Body, FontId::proportional(14.));
        s.text_styles
            .insert(TextStyle::Button, FontId::proportional(14.));
        s.text_styles
            .insert(TextStyle::Heading, FontId::proportional(19.));
    });
}
pub fn btn(
    ui: &mut Ui,
    label: &str,
    width: f32,
    height: f32,
    bg: Color32,
    fg: Color32,
) -> Response {
    ui.add(
        Button::new(RichText::new(label).size(14.).color(fg))
            .min_size(vec2(width, height))
            .fill(bg)
            .corner_radius(8)
            .stroke(Stroke::NONE),
    )
    .on_hover_cursor(CursorIcon::PointingHand)
}
pub fn primary(ui: &mut Ui, label: &str) -> Response {
    ui.vertical_centered(|ui| btn(ui, label, ui.available_width(), 39., TEAL, WHITE))
        .inner
}
pub fn quiet(ui: &mut Ui, label: &str) -> Response {
    btn(ui, label, 0., 32., PALE, INK)
}
pub fn note(ui: &mut Ui, label: impl Into<String>) {
    ui.label(RichText::new(label).color(MUTED).size(13.));
}
pub fn title(ui: &mut Ui, label: &str) {
    ui.label(RichText::new(label).strong().size(18.).color(INK));
}
pub fn rule(ui: &mut Ui) {
    ui.add_space(3.);
    ui.separator();
    ui.add_space(3.);
}
pub fn field(ui: &mut Ui, txt: &mut String, hint: &str, pass: bool) {
    ui.add(
        TextEdit::singleline(txt)
            .password(pass)
            .hint_text(hint)
            .desired_width(f32::INFINITY)
            .margin(Margin::symmetric(10, 8)),
    );
}
pub fn dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(9., 14.), Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.8, color);
}
pub fn pill(ui: &mut Ui, label: &str, on: bool) {
    Frame::new()
        .fill(if on { SEA } else { PALE })
        .corner_radius(12)
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.label(
                RichText::new(label)
                    .color(if on { TEAL } else { MUTED })
                    .size(12.),
            );
        });
}
pub fn band(ui: &mut Ui, run: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(Color32::from_rgb(245, 248, 250))
        .corner_radius(10)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            run(ui);
        });
}
