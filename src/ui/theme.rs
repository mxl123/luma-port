use eframe::egui::*;

#[derive(Clone, Copy)]
pub struct Palette {
    pub canvas: Color32,
    pub panel: Color32,
    pub text: Color32,
    pub secondary: Color32,
    pub line: Color32,
    pub control: Color32,
    pub track: Color32,
    pub selected: Color32,
    pub accent: Color32,
    pub online: Color32,
    pub error: Color32,
}

const LIGHT: Palette = Palette {
    canvas: Color32::from_rgb(236, 236, 238),
    panel: Color32::from_rgb(243, 243, 245),
    text: Color32::from_rgb(27, 28, 31),
    secondary: Color32::from_rgb(94, 96, 104),
    line: Color32::from_black_alpha(29),
    control: Color32::from_rgb(254, 254, 255),
    track: Color32::from_rgb(227, 227, 230),
    selected: Color32::WHITE,
    accent: Color32::from_rgb(38, 39, 43),
    online: Color32::from_rgb(12, 135, 84),
    error: Color32::from_rgb(177, 39, 34),
};

pub const DARK: Palette = Palette {
    canvas: Color32::from_rgb(28, 29, 33),
    panel: Color32::from_rgb(36, 37, 42),
    text: Color32::from_rgb(241, 241, 244),
    secondary: Color32::from_rgb(187, 188, 198),
    line: Color32::from_rgba_premultiplied(36, 36, 36, 36),
    control: Color32::from_rgb(49, 50, 57),
    track: Color32::from_rgb(24, 25, 29),
    selected: Color32::from_rgb(63, 64, 72),
    accent: Color32::from_rgb(233, 233, 239),
    online: Color32::from_rgb(94, 212, 155),
    error: Color32::from_rgb(255, 136, 129),
};

pub const ROW_HEIGHT: f32 = 32.;
pub const SIGNAL: Color32 = Color32::from_rgb(255, 90, 31);
pub const RED: Color32 = Color32::from_rgb(207, 49, 42);

pub fn palette(dark: bool) -> Palette {
    if dark {
        DARK
    } else {
        LIGHT
    }
}

pub fn colors(ui: &Ui) -> Palette {
    palette(ui.visuals().dark_mode)
}

fn system_fonts(use_system: bool) -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let mut load = |name: &str, path: &str, index: u32| {
        if !use_system {
            return false;
        }
        let Ok(data) = std::fs::read(path) else {
            return false;
        };
        // Font collections can contain fewer faces on older systems.
        if index > 0
            && (data.get(..4) != Some(b"ttcf")
                || data
                    .get(8..12)
                    .is_none_or(|count| count <= index.to_be_bytes().as_slice()))
        {
            return false;
        }
        let mut face = FontData::from_owned(data);
        face.index = index;
        // Hiragino's glyphs sit above the system Latin baseline in egui.
        if path.ends_with("Hiragino Sans GB.ttc") {
            face.tweak.y_offset_factor = 0.24;
        }
        fonts.font_data.insert(name.into(), face.into());
        true
    };
    // All shipped strings keep the same glyphs and metrics on both platforms.
    // System fonts cover device names, paths and other user-provided text.
    let cjk = if cfg!(windows) {
        load("cjk", r"C:\Windows\Fonts\msyh.ttc", 0)
            || load("cjk", r"C:\Windows\Fonts\simhei.ttf", 0)
            || load("cjk", r"C:\Windows\Fonts\simsun.ttc", 0)
    } else {
        load("cjk", "/System/Library/Fonts/Hiragino Sans GB.ttc", 0)
            || load("cjk", "/System/Library/Fonts/PingFang.ttc", 0)
            || load("cjk", "/System/Library/Fonts/STHeiti Light.ttc", 1)
    };
    for (name, bytes) in [
        (
            "regular",
            include_bytes!("../../assets/LumaPortUI-Regular.ttf").as_slice(),
        ),
        (
            "heading",
            include_bytes!("../../assets/LumaPortUI-Medium.ttf").as_slice(),
        ),
        (
            "title",
            include_bytes!("../../assets/LumaPortUI-Bold.ttf").as_slice(),
        ),
        (
            "digits",
            include_bytes!("../../assets/LumaPortMono-Regular.ttf").as_slice(),
        ),
    ] {
        fonts
            .font_data
            .insert(name.into(), FontData::from_static(bytes).into());
    }
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        let face = fonts.families.entry(family.clone()).or_default();
        if family == FontFamily::Proportional {
            face.insert(0, "regular".into());
        } else {
            face.push("regular".into());
        }
        if cjk {
            face.push("cjk".into());
        }
    }
    for name in ["heading", "title", "digits"] {
        let mut face = fonts.families[&FontFamily::Proportional].clone();
        face.insert(0, name.into());
        fonts.families.insert(FontFamily::Name(name.into()), face);
    }
    fonts
}

pub fn setup(ctx: &Context) {
    let system = true;
    #[cfg(debug_assertions)]
    let system = system
        && !(std::env::var_os("LUMAPORT_LAYOUT_TEST").is_some()
            && std::env::var_os("LUMAPORT_TEST_FONTS").is_some());
    ctx.set_fonts(system_fonts(system));
    ctx.set_theme(ThemePreference::System);
    for theme in [Theme::Light, Theme::Dark] {
        ctx.style_mut_of(theme, |style| {
            let v = &mut style.visuals;
            let c = palette(v.dark_mode);
            v.disabled_alpha = 0.64;
            v.override_text_color = Some(c.text);
            v.weak_text_color = Some(c.secondary);
            v.panel_fill = c.panel;
            v.window_fill = c.panel;
            v.extreme_bg_color = c.control;
            v.hyperlink_color = c.accent;
            v.error_fg_color = c.error;
            v.selection.bg_fill = c.track.lerp_to_gamma(c.accent, 0.19);
            v.selection.stroke = Stroke::new(1_f32, c.accent);
            v.widgets.noninteractive.bg_stroke = Stroke::new(1_f32, c.line);
            for (widget, fill, stroke) in [
                (
                    &mut v.widgets.inactive,
                    c.control,
                    Stroke::new(1_f32, c.line),
                ),
                (&mut v.widgets.hovered, c.track, Stroke::new(1_f32, c.line)),
                (&mut v.widgets.active, c.track, Stroke::new(1_f32, c.accent)),
                (&mut v.widgets.open, c.track, Stroke::new(1_f32, c.accent)),
            ] {
                widget.bg_fill = fill;
                widget.weak_bg_fill = fill;
                widget.bg_stroke = stroke;
                widget.fg_stroke = Stroke::new(1.4_f32, c.text);
                widget.corner_radius = 7.into();
                widget.expansion = 0.;
            }
            style.spacing.item_spacing = vec2(8., 8.);
            style.animation_time = 0.1;
            style.spacing.button_padding = vec2(10., 5.);
            style.spacing.interact_size.y = ROW_HEIGHT;
            for text in [TextStyle::Body, TextStyle::Button] {
                style.text_styles.insert(text, FontId::proportional(13.));
            }
            style.text_styles.insert(TextStyle::Heading, heading(15.));
        });
    }
}

pub fn heading(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("heading".into()))
}

pub fn digits(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("digits".into()))
}

pub fn spaced(
    p: &Painter,
    text: &str,
    font_id: FontId,
    extra_letter_spacing: f32,
    color: Color32,
) -> std::sync::Arc<Galley> {
    let mut job = text::LayoutJob::default();
    job.append(
        text,
        0.,
        TextFormat {
            font_id,
            extra_letter_spacing,
            color,
            ..Default::default()
        },
    );
    p.layout_job(job)
}

pub fn prominent(ui: &mut Ui, label: &str, size: Vec2) -> Response {
    if !ui.is_enabled() {
        return ui.add(Button::new(label).min_size(size));
    }
    let c = colors(ui);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
    let pressed = response.is_pointer_button_down_on();
    let animate = ui.style().animation_time > 0.;
    let hover = response.hovered() || pressed;
    let amount = if animate {
        ui.ctx()
            .animate_bool_with_time(response.id.with("hover"), hover, 0.15)
    } else {
        f32::from(hover)
    };
    let over = if ui.visuals().dark_mode {
        Color32::WHITE
    } else {
        Color32::from_rgb(17, 18, 20)
    };
    let fill = c.accent.lerp_to_gamma(over, amount);
    let rect = rect.translate(vec2(0., f32::from(pressed && animate)));
    let radius = if size.y > 40. { 12 } else { 8 };
    let p = ui.painter();
    if !pressed && size.y > 40. {
        let shadow = Shadow {
            offset: [0, 8],
            blur: 18,
            spread: 0,
            color: Color32::from_black_alpha(110),
        };
        p.add(shadow.as_shape(rect.shrink(8.), radius - 8));
    }
    p.rect_filled(rect, radius, fill);
    if response.has_focus() {
        p.rect_stroke(
            rect.expand(3.),
            radius + 1,
            Stroke::new(1.5_f32, c.text),
            StrokeKind::Outside,
        );
    }
    let text = spaced(
        p,
        label,
        heading(14.),
        if size.y > 40. { 1.12 } else { 0.36 },
        c.panel,
    );
    p.galley(rect.center() - text.size() * 0.5, text, c.panel);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

pub fn primary(ui: &mut Ui, label: &str) -> Response {
    prominent(ui, label, vec2(ui.available_width(), 36.))
}

pub fn note(ui: &mut Ui, label: impl Into<String>) {
    ui.label(RichText::new(label).color(colors(ui).secondary).size(12.));
}

pub fn note_width(ui: &Ui, label: &str) -> f32 {
    ui.painter()
        .layout_no_wrap(
            label.to_owned(),
            FontId::proportional(12.),
            colors(ui).secondary,
        )
        .size()
        .x
        .ceil()
}

pub fn rule(ui: &mut Ui) {
    ui.add_space(4.);
    ui.separator();
    ui.add_space(4.);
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
    let (rect, _) = ui.allocate_exact_size(vec2(7., 14.), Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.5, color);
}

/// Keep all segments the same width, including when labels use different scripts.
pub fn segments<T: Copy + PartialEq>(
    ui: &mut Ui,
    width: f32,
    current: T,
    choices: &[(T, &str)],
) -> Option<T> {
    let c = colors(ui);
    let (track, group) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::hover());
    ui.painter().rect_filled(track, 10, c.track);
    let inner = track.shrink(3.);
    let w = inner.width() / choices.len() as f32;
    let mut clicked = None;
    for (i, &(value, text)) in choices.iter().enumerate() {
        let rect = Rect::from_min_size(inner.min + vec2(i as f32 * w, 0.), vec2(w, inner.height()));
        let selected = current == value;
        let response = ui
            .interact(rect, group.id.with(i), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), selected, text)
        });
        if selected {
            let shadow = Shadow {
                offset: [0, 1],
                blur: 3,
                spread: 0,
                color: Color32::from_black_alpha(33),
            };
            ui.painter().add(shadow.as_shape(rect, 7));
            ui.painter().rect_filled(rect, 7, c.selected);
        } else if response.hovered() {
            ui.painter().rect_filled(rect, 6, c.control);
        }
        if response.has_focus() {
            ui.painter()
                .rect_stroke(rect, 6, Stroke::new(1.5_f32, c.accent), StrokeKind::Outside);
        }
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            text,
            if selected {
                heading(13.)
            } else {
                FontId::proportional(13.)
            },
            if selected { c.accent } else { c.secondary },
        );
        if response.clicked() && !selected {
            clicked = Some(value);
        }
    }
    clicked
}

pub fn refresh(ui: &mut Ui, t: &super::Labels) -> Response {
    let response = ui.add(Button::new("").min_size(Vec2::splat(32.)));
    response
        .widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), t.refresh_ports));
    let center = response.rect.center();
    let stroke = Stroke::new(1.5_f32, colors(ui).text);
    let arc = (0..=36)
        .map(|i| center + Vec2::angled(0.4 + i as f32 * 0.14) * 6.5)
        .collect();
    ui.painter().add(Shape::line(arc, stroke));
    let tip = center + vec2(4.5, -4.5);
    ui.painter().add(Shape::line(
        vec![tip - vec2(4.5, 0.), tip, tip - vec2(0., 4.5)],
        stroke,
    ));
    response.on_hover_text(t.refresh_ports)
}

#[derive(Clone, Copy)]
pub enum Icon {
    Mirror,
    Board,
    Terminal,
    Pointer,
    Keyboard,
    Capture,
    Shield,
    Home,
    Panel,
    Stop,
    Settings,
    Sliders,
    Clock,
    Focus,
}

impl Icon {
    pub fn paint(self, p: &Painter, center: Pos2, size: f32, color: Color32) {
        let k = size / 20.;
        let pos = |x: f32, y: f32| center + vec2(x - 10., y - 10.) * k;
        let pen = Stroke::new(1.5_f32 * k, color);
        let line = |a: f32, b: f32, c: f32, d: f32| {
            p.line_segment([pos(a, b), pos(c, d)], pen);
        };
        let poly = |pts: &[(f32, f32)]| {
            p.add(Shape::line(
                pts.iter().map(|&(x, y)| pos(x, y)).collect(),
                pen,
            ));
        };
        let rect = |x, y, w: f32, h: f32, r: f32| {
            p.rect_stroke(
                Rect::from_min_size(pos(x, y), vec2(w, h) * k),
                r * k,
                pen,
                StrokeKind::Middle,
            );
        };
        match self {
            Self::Mirror => {
                rect(2., 3., 16., 11., 2.);
                line(6., 17., 14., 17.);
            }
            Self::Capture => {
                for (x, y) in [(1., 1.), (-1., 1.), (1., -1.), (-1., -1.)] {
                    poly(&[
                        (10. + 3. * x, 10. + 7. * y),
                        (10. + 7. * x, 10. + 7. * y),
                        (10. + 7. * x, 10. + 3. * y),
                    ]);
                }
                p.circle_filled(center, 2. * k, color);
            }
            Self::Keyboard => {
                rect(1.0, 4., 18., 12., 2.);
                for row in [7., 10.] {
                    for x in [4.5, 8.2, 11.9, 15.6] {
                        line(x, row, x + 0.15, row);
                    }
                }
                line(6.6, 13.1, 13.4, 13.1);
            }
            Self::Board => {
                rect(5., 5., 10., 10., 1.5);
                p.rect_filled(
                    Rect::from_center_size(center, Vec2::splat(k * 4.)),
                    0,
                    color,
                );
                for a in [7., 13.] {
                    line(a, 2., a, 5.);
                    line(a, 15., a, 18.);
                    line(2., a, 5., a);
                    line(15., a, 18., a);
                }
            }
            Self::Terminal => {
                rect(1.5, 3., 17., 14., 2.5);
                poly(&[(5., 7.), (8., 10.), (5., 13.)]);
                line(10., 13., 14., 13.);
            }
            Self::Pointer => {
                poly(&[
                    (2.5, 2.),
                    (17.5, 8.),
                    (11.5, 10.),
                    (17., 16.),
                    (14.8, 18.),
                    (9.5, 12.),
                    (7.5, 17.),
                    (2.5, 2.),
                ]);
            }
            Self::Shield => {
                poly(&[
                    (10., 1.5),
                    (17., 4.5),
                    (16., 12.),
                    (14., 15.),
                    (10., 18.),
                    (6., 15.),
                    (4., 12.),
                    (3., 4.5),
                    (10., 1.5),
                ]);
                poly(&[(7., 9.5), (9.4, 12.), (13., 7.5)]);
            }
            Self::Home => {
                poly(&[(1.5, 9.), (10., 2.), (18.5, 9.)]);
                poly(&[
                    (4., 7.5),
                    (4., 17.),
                    (8., 17.),
                    (8., 12.),
                    (12., 12.),
                    (12., 17.),
                    (16., 17.),
                    (16., 7.5),
                ]);
            }
            Self::Panel => {
                rect(1., 3., 18., 14., 2.5);
                line(12.5, 3., 12.5, 17.);
            }
            Self::Stop => rect(5.5, 5.5, 9., 9., 1.),
            Self::Settings => {
                p.circle_stroke(center, 2.7 * k, pen);
                for n in 0..8 {
                    let axis = Vec2::angled(n as f32 * std::f32::consts::FRAC_PI_4) * k;
                    p.line_segment([center + axis * 5.7, center + axis * 8.4], pen);
                }
            }
            Self::Sliders => {
                for (x, y) in [(7., 6.), (13., 14.)] {
                    line(2., y, x - 2.5, y);
                    line(x + 2.5, y, 18., y);
                    p.circle_stroke(pos(x, y), 2.4 * k, pen);
                }
            }
            Self::Clock => {
                p.circle_stroke(center, 7.7 * k, pen);
                poly(&[(10., 5.), (10., 10.), (13.5, 12.)]);
            }
            Self::Focus => {
                p.circle_stroke(center, 6.4 * k, pen);
                p.circle_filled(center, 1.8 * k, color);
                for d in [Vec2::X, Vec2::Y, -Vec2::X, -Vec2::Y] {
                    p.line_segment([center + d * 5.6 * k, center + d * 9. * k], pen);
                }
            }
        }
    }
}

pub fn symbol(ui: &mut Ui, icon: Icon, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(18.), Sense::hover());
    icon.paint(ui.painter(), rect.center(), 18., color);
}

pub fn icon_button(ui: &mut Ui, icon: Icon, tooltip: &str) -> Response {
    let response = ui.add(
        Button::new("")
            .min_size(Vec2::splat(32.))
            .frame_when_inactive(false),
    );
    icon.paint(ui.painter(), response.rect.center(), 19., colors(ui).text);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), tooltip));
    response
        .on_hover_text(tooltip)
        .on_hover_cursor(CursorIcon::PointingHand)
}

pub fn section(ui: &mut Ui, icon: Icon, title: &str, detail: &str, ready: bool) {
    let c = colors(ui);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 7.;
        symbol(ui, icon, c.accent);
        ui.heading(title);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if !detail.is_empty() {
                note(ui, detail);
            }
            if ready {
                dot(ui, c.online);
            }
        });
    });
}

pub fn toolbar_button(ui: &mut Ui, label: &str, width: f32, icon: Icon) -> Response {
    let c = colors(ui);
    let id = ui.make_persistent_id(label);
    let btn = Button::new((
        Atom::custom(id, Vec2::splat(16.)),
        RichText::new(label)
            .extra_letter_spacing(0.26)
            .color(c.secondary),
    ))
    .min_size(vec2(width, 32.))
    .frame_when_inactive(false)
    .atom_ui(ui);
    if let Some(rect) = btn.rect(id) {
        icon.paint(ui.painter(), rect.center(), 16., c.secondary);
    }
    btn.response.on_hover_cursor(CursorIcon::PointingHand)
}

pub fn action_button(ui: &mut Ui, label: &str, width: f32, icon: Icon) -> Response {
    let id = ui.make_persistent_id(label);
    let btn = Button::new((Atom::custom(id, Vec2::splat(16.)), label))
        .min_size(vec2(width, 32.))
        .atom_ui(ui);
    if let Some(rect) = btn.rect(id) {
        icon.paint(ui.painter(), rect.center(), 16., colors(ui).text);
    }
    btn.response
}

#[test]
fn both_languages_are_readable_without_system_fonts() {
    let ctx = Context::default();
    ctx.set_fonts(system_fonts(false));
    let glyphs: std::collections::BTreeSet<_> = [
        include_str!("../i18n/labels.rs"),
        include_str!("../i18n/msg.rs"),
        "English 简体中文",
    ]
    .into_iter()
    .flat_map(str::chars)
    .filter(|ch| !ch.is_whitespace())
    .collect();
    let _ = ctx.run(Default::default(), |ctx| {
        for font in [FontId::proportional(13.), heading(14.)] {
            ctx.fonts_mut(|f| {
                for &ch in &glyphs {
                    assert!(f.has_glyph(&font, ch), "missing {ch}");
                }
            });
        }
    });
}
