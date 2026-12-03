//! Vector icons, painted with the egui painter (no icon font, no emoji:
//! the default egui fonts carry none of the glyphs the old UI used, which
//! is why the first build showed blank or boxed buttons on Windows). Every
//! icon is drawn in a 24 x 24 box and scaled to the target rectangle.

use egui::{Color32, Painter, Pos2, Rect, Rounding, Shape, Stroke};

/// Every icon the UI uses. The set is a shared vocabulary: a few glyphs
/// (arrow keys, the mouse, window controls) are kept for screens that
/// do not show them in this build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Icon {
    Android,
    Apk,
    ArrowDown,
    ArrowUp,
    Back,
    Check,
    ChevronLeft,
    ChevronRight,
    Close,
    Cpu,
    Cursor,
    Download,
    Eye,
    File,
    Folder,
    Fullscreen,
    FullscreenExit,
    Gamepad,
    HardDrive,
    Home,
    Info,
    Keyboard,
    Minimize,
    Monitor,
    Mouse,
    Pause,
    Play,
    Plus,
    Power,
    Recents,
    Restart,
    Rotate,
    Save,
    Screenshot,
    Settings,
    Shake,
    Sliders,
    Smartphone,
    Trash,
    VolumeDown,
    VolumeMute,
    VolumeUp,
    Warning,
    Wifi,
    Joystick,
    Keycap,
}

/// Paint `icon` inside `rect` with `color`.
pub fn paint(p: &Painter, icon: Icon, rect: Rect, color: Color32) {
    let side = rect.width().min(rect.height());
    let pen = Pen {
        p,
        s: side / 24.0,
        o: rect.center() - egui::vec2(side, side) / 2.0,
        color,
        w: (side / 24.0 * 1.8).max(1.0),
    };
    match icon {
        Icon::Back => {
            pen.line(&[(14.5, 5.0), (7.5, 12.0), (14.5, 19.0)]);
        }
        Icon::Home => {
            pen.line(&[(3.5, 11.5), (12.0, 4.5), (20.5, 11.5)]);
            pen.line(&[(6.0, 10.5), (6.0, 19.5), (18.0, 19.5), (18.0, 10.5)]);
            pen.rect(10.3, 14.5, 13.7, 19.5, 0.6, true);
        }
        Icon::Recents => {
            pen.rect(4.5, 4.5, 19.5, 19.5, 2.0, false);
            pen.line(&[(4.5, 13.5), (19.5, 13.5)]);
        }
        Icon::VolumeUp => {
            pen.speaker();
            pen.line(&[(16.5, 9.0), (16.5, 15.0)]);
            pen.line(&[(13.5, 12.0), (19.5, 12.0)]);
        }
        Icon::VolumeDown => {
            pen.speaker();
            pen.line(&[(14.0, 12.0), (19.5, 12.0)]);
        }
        Icon::VolumeMute => {
            pen.speaker();
            pen.line(&[(15.0, 9.5), (20.0, 14.5)]);
            pen.line(&[(20.0, 9.5), (15.0, 14.5)]);
        }
        Icon::Shake => {
            pen.rect(8.5, 3.0, 15.5, 21.0, 2.0, false);
            pen.line(&[(11.0, 18.3), (13.0, 18.3)]);
            pen.line(&[(5.5, 7.5), (3.0, 12.0), (5.5, 16.5)]);
            pen.line(&[(18.5, 7.5), (21.0, 12.0), (18.5, 16.5)]);
        }
        Icon::Rotate | Icon::Restart => {
            pen.arc_arrow(12.0, 12.0, 7.3, 20.0, 270.0);
        }
        Icon::Screenshot => {
            pen.rect(3.0, 7.5, 21.0, 19.5, 2.0, false);
            pen.rect(8.0, 4.5, 13.0, 8.0, 0.8, true);
            pen.circle(12.0, 13.5, 3.6, false);
        }
        Icon::Fullscreen => {
            pen.line(&[(4.0, 9.0), (4.0, 4.0), (9.0, 4.0)]);
            pen.line(&[(15.0, 4.0), (20.0, 4.0), (20.0, 9.0)]);
            pen.line(&[(20.0, 15.0), (20.0, 20.0), (15.0, 20.0)]);
            pen.line(&[(9.0, 20.0), (4.0, 20.0), (4.0, 15.0)]);
        }
        Icon::FullscreenExit | Icon::Minimize => {
            pen.line(&[(9.0, 4.0), (9.0, 9.0), (4.0, 9.0)]);
            pen.line(&[(15.0, 4.0), (15.0, 9.0), (20.0, 9.0)]);
            pen.line(&[(20.0, 15.0), (15.0, 15.0), (15.0, 20.0)]);
            pen.line(&[(4.0, 15.0), (9.0, 15.0), (9.0, 20.0)]);
        }
        Icon::Keyboard => {
            pen.rect(2.5, 6.0, 21.5, 18.5, 2.0, false);
            for x in [5.5, 8.0, 10.5, 13.0, 15.5, 18.0] {
                pen.rect(x - 0.7, 8.7, x + 0.7, 10.1, 0.0, true);
            }
            for x in [6.5, 9.0, 11.5, 14.0, 16.5] {
                pen.rect(x - 0.7, 11.6, x + 0.7, 13.0, 0.0, true);
            }
            pen.rect(8.0, 15.3, 16.0, 16.7, 0.0, true);
        }
        Icon::Settings => {
            for i in 0..8 {
                let a = (i as f32 + 0.5) * std::f32::consts::FRAC_PI_8 * 2.0;
                let (c, s) = (a.cos(), a.sin());
                pen.line_w(
                    &[
                        (12.0 + 6.6 * c, 12.0 + 6.6 * s),
                        (12.0 + 10.4 * c, 12.0 + 10.4 * s),
                    ],
                    3.0,
                );
            }
            pen.circle(12.0, 12.0, 7.0, false);
            pen.circle(12.0, 12.0, 3.0, false);
        }
        Icon::Play => pen.poly(&[(8.0, 5.0), (19.0, 12.0), (8.0, 19.0)], true),
        Icon::Pause => {
            pen.rect(7.0, 5.0, 10.3, 19.0, 1.0, true);
            pen.rect(13.7, 5.0, 17.0, 19.0, 1.0, true);
        }
        Icon::Power => {
            pen.arc(12.0, 12.5, 7.5, -55.0, 235.0);
            pen.line(&[(12.0, 3.5), (12.0, 11.5)]);
        }
        Icon::Folder => {
            pen.line(&[
                (3.0, 19.0),
                (3.0, 6.0),
                (9.5, 6.0),
                (11.5, 8.5),
                (21.0, 8.5),
                (21.0, 19.0),
                (3.0, 19.0),
            ]);
        }
        Icon::Trash => {
            pen.line(&[(4.0, 7.0), (20.0, 7.0)]);
            pen.line(&[(9.5, 7.0), (9.5, 4.5), (14.5, 4.5), (14.5, 7.0)]);
            pen.line(&[(6.0, 7.0), (7.0, 20.0), (17.0, 20.0), (18.0, 7.0)]);
            pen.line(&[(10.0, 10.5), (10.0, 16.5)]);
            pen.line(&[(14.0, 10.5), (14.0, 16.5)]);
        }
        Icon::Close => {
            pen.line(&[(6.0, 6.0), (18.0, 18.0)]);
            pen.line(&[(18.0, 6.0), (6.0, 18.0)]);
        }
        Icon::Plus => {
            pen.line(&[(12.0, 5.0), (12.0, 19.0)]);
            pen.line(&[(5.0, 12.0), (19.0, 12.0)]);
        }
        Icon::Check => pen.line(&[(5.0, 12.5), (10.0, 17.5), (19.0, 6.5)]),
        Icon::Warning => {
            pen.poly(&[(12.0, 4.0), (21.0, 20.0), (3.0, 20.0)], false);
            pen.line(&[(12.0, 10.0), (12.0, 14.5)]);
            pen.rect(11.3, 16.6, 12.7, 18.0, 0.0, true);
        }
        Icon::Info => {
            pen.circle(12.0, 12.0, 8.5, false);
            pen.rect(11.3, 7.3, 12.7, 8.7, 0.0, true);
            pen.line(&[(12.0, 11.5), (12.0, 16.5)]);
        }
        Icon::ChevronLeft => pen.line(&[(14.5, 5.0), (7.5, 12.0), (14.5, 19.0)]),
        Icon::ChevronRight => pen.line(&[(9.5, 5.0), (16.5, 12.0), (9.5, 19.0)]),
        Icon::ArrowUp => pen.line(&[(5.0, 14.5), (12.0, 7.5), (19.0, 14.5)]),
        Icon::ArrowDown => pen.line(&[(5.0, 9.5), (12.0, 16.5), (19.0, 9.5)]),
        Icon::Gamepad => {
            pen.rect(2.5, 7.0, 21.5, 18.0, 5.0, false);
            pen.line(&[(5.5, 12.5), (10.5, 12.5)]);
            pen.line(&[(8.0, 10.0), (8.0, 15.0)]);
            pen.circle(16.0, 11.0, 1.2, true);
            pen.circle(18.5, 14.0, 1.2, true);
        }
        Icon::Cursor => pen.poly(
            &[
                (6.0, 4.0),
                (6.0, 18.0),
                (10.0, 14.5),
                (12.5, 19.5),
                (14.5, 18.5),
                (12.0, 13.5),
                (17.0, 13.5),
            ],
            true,
        ),
        Icon::Cpu => {
            pen.rect(6.5, 6.5, 17.5, 17.5, 1.5, false);
            pen.rect(10.0, 10.0, 14.0, 14.0, 0.5, true);
            for k in [9.0, 12.0, 15.0] {
                pen.line(&[(k, 3.5), (k, 6.5)]);
                pen.line(&[(k, 17.5), (k, 20.5)]);
                pen.line(&[(3.5, k), (6.5, k)]);
                pen.line(&[(17.5, k), (20.5, k)]);
            }
        }
        Icon::Monitor => {
            pen.rect(3.0, 4.5, 21.0, 16.0, 1.5, false);
            pen.line(&[(12.0, 16.0), (12.0, 20.0)]);
            pen.line(&[(8.0, 20.0), (16.0, 20.0)]);
        }
        Icon::HardDrive => {
            pen.rect(3.0, 5.0, 21.0, 19.0, 2.5, false);
            pen.line(&[(3.0, 13.5), (21.0, 13.5)]);
            pen.circle(17.0, 16.3, 1.1, true);
        }
        Icon::Wifi => {
            pen.arc(12.0, 18.0, 3.5, 225.0, 315.0);
            pen.arc(12.0, 18.0, 7.0, 225.0, 315.0);
            pen.arc(12.0, 18.0, 10.5, 225.0, 315.0);
            pen.circle(12.0, 18.0, 1.3, true);
        }
        Icon::Sliders => {
            pen.line(&[(4.0, 7.0), (20.0, 7.0)]);
            pen.line(&[(4.0, 12.0), (20.0, 12.0)]);
            pen.line(&[(4.0, 17.0), (20.0, 17.0)]);
            pen.rect(13.5, 4.5, 17.5, 9.5, 1.2, true);
            pen.rect(6.5, 9.5, 10.5, 14.5, 1.2, true);
            pen.rect(15.5, 14.5, 19.5, 19.5, 1.2, true);
        }
        Icon::Keycap => {
            pen.rect(3.0, 6.0, 21.0, 18.0, 3.0, false);
            pen.rect(8.0, 11.3, 16.0, 12.7, 0.0, true);
        }
        Icon::Joystick => {
            pen.line(&[(4.0, 20.0), (20.0, 20.0)]);
            pen.arc(12.0, 20.0, 6.0, 180.0, 360.0);
            pen.line(&[(12.0, 14.0), (12.0, 8.0)]);
            pen.circle(12.0, 6.0, 3.0, true);
        }
        Icon::Download => {
            pen.line(&[(12.0, 4.0), (12.0, 15.0)]);
            pen.line(&[(7.0, 10.5), (12.0, 15.5), (17.0, 10.5)]);
            pen.line(&[(4.0, 17.0), (4.0, 20.0), (20.0, 20.0), (20.0, 17.0)]);
        }
        Icon::Save => {
            pen.rect(4.5, 4.5, 19.5, 19.5, 1.5, false);
            pen.rect(8.0, 4.5, 15.5, 9.5, 0.0, true);
            pen.rect(7.5, 13.0, 16.5, 19.5, 0.0, false);
        }
        Icon::File => {
            pen.line(&[
                (6.0, 3.0),
                (14.0, 3.0),
                (19.0, 8.0),
                (19.0, 21.0),
                (6.0, 21.0),
                (6.0, 3.0),
            ]);
            pen.line(&[(14.0, 3.0), (14.0, 8.0), (19.0, 8.0)]);
        }
        Icon::Apk => {
            pen.line(&[
                (6.0, 3.0),
                (14.0, 3.0),
                (19.0, 8.0),
                (19.0, 21.0),
                (6.0, 21.0),
                (6.0, 3.0),
            ]);
            pen.line(&[(14.0, 3.0), (14.0, 8.0), (19.0, 8.0)]);
            pen.line(&[(9.0, 14.0), (16.0, 14.0)]);
            pen.line(&[(9.0, 17.5), (16.0, 17.5)]);
        }
        Icon::Mouse => {
            pen.rect(7.0, 4.0, 17.0, 20.0, 5.0, false);
            pen.line(&[(12.0, 6.5), (12.0, 10.5)]);
        }
        Icon::Smartphone | Icon::Android => {
            pen.rect(6.5, 3.0, 17.5, 21.0, 2.5, false);
            pen.circle(12.0, 18.3, 0.9, true);
        }
        Icon::Eye => {
            let pts: Vec<(f32, f32)> = (0..=24)
                .map(|i| {
                    let t = i as f32 / 24.0;
                    let x = 3.0 + 18.0 * t;
                    let y = 12.0 - 6.5 * (1.0 - (2.0 * t - 1.0).powi(2)).sqrt();
                    (x, y)
                })
                .collect();
            let low: Vec<(f32, f32)> = pts.iter().rev().map(|(x, y)| (*x, 24.0 - *y)).collect();
            pen.line(&pts);
            pen.line(&low);
            pen.circle(12.0, 12.0, 2.8, false);
        }
    }
}

/// The window and taskbar icon, drawn in code so no asset file has to
/// ship with the binary: a rounded dark tile carrying the cyan play
/// glyph. Edges are supersampled so the icon stays clean when Windows
/// scales it down to 16 or 32 pixels.
pub fn app_icon(size: u32) -> egui::IconData {
    let s = size as f32;
    let radius = s * 0.22;
    let tri = [(0.35, 0.25), (0.35, 0.75), (0.81, 0.50)];
    let samples = 4;
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let mut sum = [0.0f32; 4];
            for sy in 0..samples {
                for sx in 0..samples {
                    let px = x as f32 + (sx as f32 + 0.5) / samples as f32;
                    let py = y as f32 + (sy as f32 + 0.5) / samples as f32;
                    let c = icon_sample(px, py, s, radius, &tri);
                    for k in 0..4 {
                        sum[k] += c[k];
                    }
                }
            }
            let n = (samples * samples) as f32;
            let a = sum[3] / n;
            // premultiplied back to straight alpha for the OS
            let straight = |c: f32| {
                if a > 0.0 {
                    ((c / n) * 255.0 / a).round().clamp(0.0, 255.0) as u8
                } else {
                    0
                }
            };
            rgba.extend_from_slice(&[
                straight(sum[0]),
                straight(sum[1]),
                straight(sum[2]),
                (a * 255.0).round() as u8,
            ]);
        }
    }
    egui::IconData {
        width: size,
        height: size,
        rgba,
    }
}

/// One subsample of the icon, premultiplied, 0..=1.
fn icon_sample(px: f32, py: f32, s: f32, radius: f32, tri: &[(f32, f32); 3]) -> [f32; 4] {
    let cx = px.clamp(radius, s - radius);
    let cy = py.clamp(radius, s - radius);
    if (px - cx) * (px - cx) + (py - cy) * (py - cy) > radius * radius {
        return [0.0; 4];
    }
    let t = py / s;
    // tile: dark blue-grey fading darker towards the bottom
    let mut rgb = [
        0x17 as f32 + (0x0B as f32 - 0x17 as f32) * t,
        0x21 as f32 + (0x0D as f32 - 0x21 as f32) * t,
        0x38 as f32 + (0x16 as f32 - 0x38 as f32) * t,
    ];
    if in_triangle((px / s, py / s), tri) {
        // glyph: light cyan at the top, deeper cyan at the bottom
        rgb = [
            0x66 as f32 + (0x00 as f32 - 0x66 as f32) * t,
            0xEA as f32 + (0xB4 as f32 - 0xEA as f32) * t,
            0xFF as f32 + (0xE6 as f32 - 0xFF as f32) * t,
        ];
    }
    [rgb[0] / 255.0, rgb[1] / 255.0, rgb[2] / 255.0, 1.0]
}

fn in_triangle(p: (f32, f32), tri: &[(f32, f32); 3]) -> bool {
    let edge = |a: (f32, f32), b: (f32, f32)| (p.0 - b.0) * (a.1 - b.1) - (a.0 - b.0) * (p.1 - b.1);
    let (d0, d1, d2) = (
        edge(tri[0], tri[1]),
        edge(tri[1], tri[2]),
        edge(tri[2], tri[0]),
    );
    let has_neg = d0 < 0.0 || d1 < 0.0 || d2 < 0.0;
    let has_pos = d0 > 0.0 || d1 > 0.0 || d2 > 0.0;
    !(has_neg && has_pos)
}

/// A pen bound to a 24 x 24 coordinate box.
struct Pen<'a> {
    p: &'a Painter,
    /// Scale from icon units to points.
    s: f32,
    /// Top-left of the icon box.
    o: Pos2,
    color: Color32,
    w: f32,
}

impl Pen<'_> {
    fn pt(&self, x: f32, y: f32) -> Pos2 {
        egui::pos2(self.o.x + x * self.s, self.o.y + y * self.s)
    }

    fn pts(&self, list: &[(f32, f32)]) -> Vec<Pos2> {
        list.iter().map(|(x, y)| self.pt(*x, *y)).collect()
    }

    fn line(&self, list: &[(f32, f32)]) {
        self.line_w(list, 0.0);
    }

    /// A stroked polyline; `width` replaces the default width in icon units when > 0.
    fn line_w(&self, list: &[(f32, f32)], width: f32) {
        let w = if width > 0.0 { width * self.s } else { self.w };
        self.p
            .add(Shape::line(self.pts(list), Stroke::new(w, self.color)));
    }

    fn poly(&self, list: &[(f32, f32)], filled: bool) {
        let pts = self.pts(list);
        if filled {
            self.p
                .add(Shape::convex_polygon(pts, self.color, Stroke::NONE));
        } else {
            self.p
                .add(Shape::closed_line(pts, Stroke::new(self.w, self.color)));
        }
    }

    fn circle(&self, cx: f32, cy: f32, r: f32, filled: bool) {
        if filled {
            self.p
                .circle_filled(self.pt(cx, cy), r * self.s, self.color);
        } else {
            self.p
                .circle_stroke(self.pt(cx, cy), r * self.s, Stroke::new(self.w, self.color));
        }
    }

    fn rect(&self, x0: f32, y0: f32, x1: f32, y1: f32, rounding: f32, filled: bool) {
        let r = Rect::from_min_max(self.pt(x0, y0), self.pt(x1, y1));
        let rounding = Rounding::same(rounding * self.s);
        if filled {
            self.p.rect_filled(r, rounding, self.color);
        } else {
            self.p
                .rect_stroke(r, rounding, Stroke::new(self.w, self.color));
        }
    }

    /// Speaker body of the volume icons.
    fn speaker(&self) {
        self.poly(
            &[
                (4.0, 9.5),
                (8.0, 9.5),
                (13.0, 5.0),
                (13.0, 19.0),
                (8.0, 14.5),
                (4.0, 14.5),
            ],
            true,
        );
    }

    /// Stroked arc around (cx, cy); angles in degrees, 0 = right, growing clockwise.
    fn arc(&self, cx: f32, cy: f32, r: f32, start: f32, end: f32) {
        let n = 28;
        let pts: Vec<Pos2> = (0..=n)
            .map(|i| {
                let a = (start + (end - start) * i as f32 / n as f32).to_radians();
                self.pt(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect();
        self.p
            .add(Shape::line(pts, Stroke::new(self.w, self.color)));
    }

    /// An arc with an arrowhead on its end (the rotate / restart glyph).
    fn arc_arrow(&self, cx: f32, cy: f32, r: f32, start: f32, end: f32) {
        self.arc(cx, cy, r, start, end);
        let a = end.to_radians();
        let ex = cx + r * a.cos();
        let ey = cy + r * a.sin();
        // clockwise motion: tangent at the end, normal pointing outward
        let (tx, ty) = (-a.sin(), a.cos());
        let (nx, ny) = (a.cos(), a.sin());
        let tip = (ex + tx * 5.5, ey + ty * 5.5);
        let b1 = (ex + nx * 3.4, ey + ny * 3.4);
        let b2 = (ex - nx * 3.4, ey - ny * 3.4);
        self.poly(&[b1, tip, b2], true);
    }
}
