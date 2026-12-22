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
    canvas: Color32::from_rgb(245, 246, 248),
    panel: Color32::WHITE,
    text: Color32::from_rgb(29, 29, 31),
    secondary: Color32::from_rgb(100, 101, 108),
    line: Color32::from_black_alpha(28),
    control: Color32::from_rgb(242, 242, 245),
    track: Color32::from_rgb(235, 235, 239),
    selected: Color32::WHITE,
    accent: Color32::from_rgb(0, 101, 218),
    online: Color32::from_rgb(35, 175, 89),
    error: Color32::from_rgb(198, 45, 40),
};

pub const DARK: Palette = Palette {
    canvas: Color32::from_rgb(24, 24, 26),
    panel: Color32::from_rgb(34, 34, 37),
    text: Color32::from_rgb(245, 245, 247),
    secondary: Color32::from_rgb(174, 174, 182),
    line: Color32::from_rgba_premultiplied(34, 34, 34, 34),
    control: Color32::from_rgb(53, 53, 57),
    track: Color32::from_rgb(48, 48, 52),
    selected: Color32::from_rgb(88, 88, 94),
    accent: Color32::from_rgb(92, 170, 255),
    online: Color32::from_rgb(48, 209, 88),
    error: Color32::from_rgb(255, 112, 106),
};

pub const INSET: i8 = 20;
pub const ROW_HEIGHT: f32 = 30.;
pub const BLUE: Color32 = Color32::from_rgb(0, 110, 232);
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

fn system_fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let mut load = |name: &str, path: &str, index: u32| {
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
    let (latin, bold, cjk, cjk_bold) = if cfg!(windows) {
        (
            load("system", r"C:\Windows\Fonts\segoeui.ttf", 0),
            load("semibold", r"C:\Windows\Fonts\seguisb.ttf", 0),
            load("cjk", r"C:\Windows\Fonts\msyh.ttc", 0)
                || load("cjk", r"C:\Windows\Fonts\simhei.ttf", 0),
            load("cjk-bold", r"C:\Windows\Fonts\msyhbd.ttc", 0),
        )
    } else {
        (
            load("system", "/System/Library/Fonts/SFNS.ttf", 0),
            load("semibold", "/System/Library/Fonts/HelveticaNeue.ttc", 1),
            load("cjk", "/System/Library/Fonts/Hiragino Sans GB.ttc", 0)
                || load("cjk", "/System/Library/Fonts/PingFang.ttc", 0)
                || load("cjk", "/System/Library/Fonts/STHeiti Light.ttc", 1)
                || load("cjk", "/System/Library/Fonts/Supplemental/Songti.ttc", 0),
            load("cjk-bold", "/System/Library/Fonts/Hiragino Sans GB.ttc", 2),
        )
    };
    if cjk {
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push("cjk".into());
        }
    }
    let body = fonts.families.entry(FontFamily::Proportional).or_default();
    if latin {
        body.insert(0, "system".into());
    }
    let mut heading = body.clone();
    if cjk_bold {
        heading.insert(0, "cjk-bold".into());
    }
    if bold {
        heading.insert(0, "semibold".into());
    }
    fonts
        .families
        .insert(FontFamily::Name("heading".into()), heading);
    fonts
}

pub fn setup(ctx: &Context) {
    ctx.set_fonts(system_fonts());
    ctx.set_theme(ThemePreference::System);
    for theme in [Theme::Light, Theme::Dark] {
        ctx.style_mut_of(theme, |style| {
            let v = &mut style.visuals;
            let c = palette(v.dark_mode);
            v.override_text_color = Some(c.text);
            v.weak_text_color = Some(c.secondary);
            v.panel_fill = c.panel;
            v.window_fill = c.panel;
            v.extreme_bg_color = c.control;
            v.hyperlink_color = c.accent;
            v.error_fg_color = c.error;
            v.selection.bg_fill = c.accent.gamma_multiply(0.22);
            v.selection.stroke = Stroke::new(1_f32, c.accent);
            v.widgets.noninteractive.bg_stroke = Stroke::new(1_f32, c.line);
            for (widget, fill, stroke) in [
                (&mut v.widgets.inactive, c.control, Stroke::NONE),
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
            style.spacing.item_spacing = vec2(8., 10.);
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

pub fn primary(ui: &mut Ui, label: &str) -> Response {
    let button = if ui.is_enabled() {
        Button::new(RichText::new(label).color(Color32::WHITE)).fill(BLUE)
    } else {
        Button::new(label)
    };
    ui.vertical_centered(|ui| ui.add(button.min_size(vec2(ui.available_width(), 34.))))
        .inner
}

pub fn note(ui: &mut Ui, label: impl Into<String>) {
    ui.label(RichText::new(label).color(colors(ui).secondary).size(12.));
}

pub fn rule(ui: &mut Ui) {
    ui.add_space(7.);
    ui.separator();
    ui.add_space(7.);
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
    ui.painter().rect_filled(track, 8, c.track);
    let inner = track.shrink(2.);
    let w = inner.width() / choices.len() as f32;
    let mut clicked = None;
    for (i, &(value, text)) in choices.iter().enumerate() {
        let rect = Rect::from_min_size(inner.min + vec2(i as f32 * w, 0.), vec2(w, inner.height()));
        let selected = current == value;
        let response = ui.interact(rect, group.id.with(i), Sense::click());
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
            ui.painter().add(shadow.as_shape(rect, 6));
            ui.painter().rect_filled(rect, 6, c.selected);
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
            FontId::proportional(13.),
            c.text,
        );
        if response.clicked() && !selected {
            clicked = Some(value);
        }
    }
    clicked
}

pub fn refresh(ui: &mut Ui) -> Response {
    let response = ui.add(Button::new("").min_size(Vec2::splat(30.)));
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), "刷新串口"));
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
    response.on_hover_text("刷新串口")
}
