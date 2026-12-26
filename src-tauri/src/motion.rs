//! Native equivalents of navigation.ts, connection-motion.ts and connection-renderer.ts.
//! Ribbon choreography adapted from psyonline's Her / OS1 loader (CodePen, MIT).
use gpui::{Hsla, PathBuilder, Pixels, Point, Window, canvas, point, prelude::*, px};
use std::{
    cell::Cell,
    f32::consts::{PI, TAU},
    rc::Rc,
    sync::OnceLock,
    time::Instant,
};

#[derive(Clone, Default)]
pub(super) struct WheelScroll(Rc<WheelState>);

#[derive(Default)]
struct WheelState {
    glide: Cell<Option<ScrollGlide>>,
    scheduled: Cell<bool>,
}

#[derive(Clone, Copy)]
struct ScrollGlide {
    from: Pixels,
    to: Pixels,
    applied: Pixels,
    started: Instant,
}

impl WheelScroll {
    pub fn bind(
        &self,
        handle: &gpui::ScrollHandle,
        motion: bool,
        view: gpui::EntityId,
    ) -> impl Fn(&gpui::ScrollEvent, &mut Window, &mut gpui::App) + 'static {
        let scroll = self.clone();
        let handle = handle.clone();
        move |event, window, cx| {
            if !motion || event.source != gpui::ScrollSource::Pointer || event.delta.precise() {
                // Native trackpad and touchscreen input already carries momentum.
                scroll.0.glide.set(None);
                return;
            }
            let movement = event.delta.pixel_delta(window.line_height());
            let delta = if event.modifiers.shift {
                movement.x
            } else {
                movement.y
            };
            if delta == px(0.) {
                return;
            }
            let position = handle.offset().y;
            let previous = scroll.0.glide.get();
            let target = previous
                .filter(|glide| (glide.applied - position).abs() <= px(0.1))
                .map_or(position, |glide| glide.to);
            let destination = (target + delta).clamp(-handle.max_offset().y, px(0.));
            cx.stop_propagation();
            if destination == target {
                return;
            }
            scroll.0.glide.set(Some(ScrollGlide {
                from: position,
                to: destination,
                applied: position,
                started: Instant::now(),
            }));
            if !scroll.0.scheduled.get() {
                scroll.next_frame(window, handle.clone(), view);
            }
        }
    }

    fn next_frame(&self, window: &Window, handle: gpui::ScrollHandle, view: gpui::EntityId) {
        let scroll = self.clone();
        scroll.0.scheduled.set(true);
        window.on_next_frame(move |window, cx| {
            scroll.0.scheduled.set(false);
            let Some(mut glide) = scroll.0.glide.get() else {
                return;
            };
            let position = handle.offset();
            if (position.y - glide.applied).abs() > px(0.1) {
                // Thumb drag, list reveal or keyboard navigation has taken over.
                scroll.0.glide.set(None);
                return;
            }
            let progress = unit(ms(glide.started) / 145.);
            glide.applied = (glide.from + (glide.to - glide.from) * soft(progress))
                .clamp(-handle.max_offset().y, px(0.));
            handle.set_offset(point(position.x, glide.applied));
            cx.notify(view);
            if progress < 1. && glide.applied != glide.to {
                scroll.0.glide.set(Some(glide));
                scroll.next_frame(window, handle, view);
            } else {
                scroll.0.glide.set(None);
            }
        });
    }
}

pub fn ms(start: Instant) -> f32 {
    start.elapsed().as_secs_f32() * 1000.
}
pub fn unit(x: f32) -> f32 {
    x.clamp(0., 1.)
}
fn smooth(x: f32) -> f32 {
    let x = unit(x);
    x * x * (3. - 2. * x)
}
pub fn ease(x: f32, a: f32, b: f32, c: f32, d: f32) -> f32 {
    if !(0.0..1.).contains(&x) || x == 0. {
        return unit(x);
    }
    let bezier = |t: f32, p: f32, q: f32| {
        3. * (1. - t).powi(2) * t * p + 3. * (1. - t) * t * t * q + t * t * t
    };
    let (mut l, mut r) = (0., 1.);
    for _ in 0..14 {
        let t = (l + r) * 0.5;
        if bezier(t, a, c) < x { l = t } else { r = t }
    }
    bezier((l + r) * 0.5, b, d)
}
pub fn soft(t: f32) -> f32 {
    ease(t, 0.22, 1., 0.36, 1.)
}
pub fn symmetric(t: f32) -> f32 {
    ease(t, 0.42, 0., 0.58, 1.)
}
pub fn enabled() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut active = 1i32;
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut active as *mut i32).cast(),
            0,
        );
    }
    active != 0
}

fn stroke(window: &mut Window, points: &[Point<Pixels>], width: f32, color: Hsla) {
    let mut path =
        PathBuilder::stroke(px(width)).with_style(gpui::PathStyle::Stroke(gpui::StrokeOptions {
            line_width: width,
            line_cap: gpui::LineCap::Round,
            line_join: gpui::LineJoin::Round,
            ..Default::default()
        }));
    path.move_to(points[0]);
    for &p in &points[1..] {
        path.line_to(p)
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color)
    }
}

pub fn navigation(progress: f32, color: Hsla) -> impl IntoElement + gpui::Styled {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let turn = PI / 4. * smooth(progress / 0.55);
            let fold = PI / 2. * smooth((progress - 0.2) / 0.8);
            let tips = [
                -PI / 2. + turn,
                PI + turn + fold,
                turn,
                PI / 2. + turn - fold,
            ]
            .map(|t| (t.cos(), t.sin()));
            let (mut l, mut r, mut top, mut bottom) = (0f32, 0f32, 0f32, 0f32);
            for (x, y) in tips {
                l = l.min(x);
                r = r.max(x);
                top = top.min(y);
                bottom = bottom.max(y)
            }
            let radius = (28. / 3.) / (bottom - top);
            let map = |(x, y): (f32, f32)| {
                bounds.center()
                    + point(
                        px((x - (l + r) / 2.) * radius),
                        px((y - (top + bottom) / 2.) * radius),
                    )
            };
            for pair in tips.chunks(2) {
                stroke(
                    window,
                    &[map(pair[0]), map((0., 0.)), map(pair[1])],
                    1.6,
                    color,
                )
            }
        },
    )
    .size(px(16.))
}

#[derive(Clone, Copy)]
pub(super) enum WindowGlyph {
    Minimize,
    Close,
    More,
}

pub(super) fn window_glyph(glyph: WindowGlyph, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let center = bounds.center();
            let offset = |x, y| center + point(px(x), px(y));
            // Use the parent button's center directly. A fixed-size SVG sprite
            // snaps independently and can sit half a physical pixel northwest.
            match glyph {
                WindowGlyph::Minimize => {
                    stroke(window, &[offset(-4.667, 0.), offset(4.667, 0.)], 1.6, color)
                }
                WindowGlyph::Close => {
                    stroke(window, &[offset(-4., -4.), offset(4., 4.)], 1.6, color);
                    stroke(window, &[offset(-4., 4.), offset(4., -4.)], 1.6, color);
                }
                WindowGlyph::More => {
                    for x in [-4., 0., 4.] {
                        let mut dot = PathBuilder::fill();
                        for i in 0..24 {
                            let (y, dx) = (TAU * i as f32 / 24.).sin_cos();
                            let vertex = offset(x + dx * 1.25, y * 1.25);
                            if i == 0 {
                                dot.move_to(vertex);
                            } else {
                                dot.line_to(vertex);
                            }
                        }
                        dot.close();
                        if let Ok(dot) = dot.build() {
                            window.paint_path(dot, color);
                        }
                    }
                }
            }
        },
    )
    .absolute()
    .inset_0()
}

#[derive(Clone, Copy)]
struct V(f32, f32, f32);
impl V {
    fn dot(self, b: Self) -> f32 {
        self.0 * b.0 + self.1 * b.1 + self.2 * b.2
    }
    fn add(self, b: Self, t: f32) -> Self {
        V(self.0 + t * b.0, self.1 + t * b.1, self.2 + t * b.2)
    }
    fn normalized(self) -> Self {
        let m = self.dot(self).sqrt();
        V(self.0 / m, self.1 / m, self.2 / m)
    }
}

fn curve(p: f32) -> V {
    let q = p.fract() * 4.;
    let s = q.fract();
    let mut t = s * 0.25 - (-0.037 * (1. - s) * s + s * s * 0.25);
    if q as i32 % 2 == 0 {
        t = -t;
    }
    V(
        30. * (TAU * p).sin(),
        5.6 * (TAU * 3. * p).cos(),
        5.6 * (TAU * 2. * (p - t)).sin(),
    )
}

// Cache the two edges of the original two-sided tube. Parallel transport
// maintains the twisting, edge-on silhouette as it turns toward the camera.
fn ribbon() -> &'static [[V; 2]] {
    static EDGES: OnceLock<Vec<[V; 2]>> = OnceLock::new();
    EDGES.get_or_init(|| {
        let mut normal = V(0., -1., 0.);
        (0..=200)
            .map(|i| {
                let p = i as f32 / 200.;
                let center = curve(p);
                let tangent = curve(p + 0.0001)
                    .add(curve((p + 0.9999).fract()), -1.)
                    .normalized();
                normal = normal.add(tangent, -normal.dot(tangent)).normalized();
                [center.add(normal, 1.1), center.add(normal, -1.1)]
            })
            .collect()
    })
}

fn turn(u: f32) -> f32 {
    let t = u.min(1. - (0.015f32).sqrt());
    let seconds = t * 4.;
    let q = unit(seconds / 0.3);
    let integral = if t < 0.5 {
        2. / 3. * t.powi(3)
    } else {
        -2. / 3. * t.powi(3) + 2. * t * t - t + 1. / 6.
    };
    let entry = |x: f32| x - x.powi(3) + 0.5 * x.powi(4);
    2.1 * seconds
        + 0.63 * entry(q)
        + 240. * integral
        + 60.3 * (1. - t) * 4. * entry((u - t) / (1. - t))
}

const RIBBON_WIDTH: f32 = 140.;
const RIBBON_HEIGHT: f32 = 48.;

#[derive(Default)]
pub struct RibbonFrame(Rc<std::cell::RefCell<RibbonBuffers>>);

#[derive(Default)]
struct RibbonBuffers {
    image: Option<std::sync::Arc<gpui::RenderImage>>,
    depth: Vec<f32>,
}

impl RibbonFrame {
    pub fn clear(&self, window: &mut gpui::Window) {
        let mut buffers = self.0.borrow_mut();
        Self::drop_image(&mut buffers, window);
        buffers.depth = Vec::new();
    }

    fn drop_image(buffers: &mut RibbonBuffers, window: &mut Window) {
        if let Some(image) = buffers.image.take() {
            let _ = window.drop_image(image);
        }
    }

    pub fn element(
        &self,
        idle: f32,
        elapsed: f32,
        failed: bool,
        colors: [Hsla; 2],
    ) -> impl IntoElement + use<> {
        indicator(Self(self.0.clone()), idle, elapsed, failed, colors)
    }
}

#[derive(Clone, Copy)]
struct Projected {
    x: f32,
    y: f32,
    inverse_depth: f32,
}

fn raster_triangle(depth: &mut [f32], stride: usize, [a, b, c]: [Projected; 3]) {
    let edge = |a: Projected, b: Projected, x: f32, y: f32| {
        (b.x - a.x) * (y - a.y) - (b.y - a.y) * (x - a.x)
    };
    let area = edge(a, b, c.x, c.y);
    if area.abs() < 0.0001 {
        return;
    }
    let columns = a.x.min(b.x).min(c.x).floor().max(0.) as usize
        ..(a.x.max(b.x).max(c.x).ceil() as usize).min(stride);
    let rows = a.y.min(b.y).min(c.y).floor().max(0.) as usize
        ..(a.y.max(b.y).max(c.y).ceil() as usize).min(depth.len() / stride);
    for row in rows {
        for col in columns.clone() {
            let x = col as f32 + 0.5;
            let y = row as f32 + 0.5;
            let wa = edge(b, c, x, y) / area;
            let wb = edge(c, a, x, y) / area;
            let wc = 1. - wa - wb;
            if wa >= -0.00001 && wb >= -0.00001 && wc >= -0.00001 {
                let z = wa * a.inverse_depth + wb * b.inverse_depth + wc * c.inverse_depth;
                let index = row * stride + col;
                depth[index] = depth[index].max(z);
            }
        }
    }
}

fn raster_ribbon(
    depth: &mut Vec<f32>,
    scale: f32,
    rotation: f32,
    progress: f32,
    cover: f32,
    color: Hsla,
) -> image::RgbaImage {
    let width = (RIBBON_WIDTH * scale).round() as usize;
    let height = (RIBBON_HEIGHT * scale).round() as usize;
    let samples = 2;
    let stride = width * samples;
    depth.resize(stride * height * samples, 0.);
    depth.fill(0.);
    let (sx, cx) = rotation.sin_cos();
    let (sy, cy) = (-PI / 2. * progress).sin_cos();
    let camera_depth = 48. + 15. * progress;
    let project = |V(x, y, z): V| {
        let (y, z) = (y * cx - z * sx, y * sx + z * cx);
        let (x, z) = (x * cy + z * sy, z * cy - x * sy);
        let inverse_depth = 1. / (camera_depth - z);
        let k = 24. * inverse_depth / 14f32.to_radians().tan();
        Projected {
            x: (0.5 + x * k / RIBBON_WIDTH) * stride as f32,
            y: (0.5 - y * k / RIBBON_HEIGHT) * (height * samples) as f32,
            inverse_depth,
        }
    };
    let mut previous = ribbon()[0].map(project);
    let mut min_y = previous[0].y.min(previous[1].y);
    let mut max_y = previous[0].y.max(previous[1].y);
    for edge in &ribbon()[1..] {
        let next = edge.map(project);
        min_y = min_y.min(next[0].y.min(next[1].y));
        max_y = max_y.max(next[0].y.max(next[1].y));
        raster_triangle(depth, stride, [previous[0], previous[1], next[0]]);
        raster_triangle(depth, stride, [next[0], previous[1], next[1]]);
        previous = next;
    }

    let cover_depth = 1. / (camera_depth + 31. * sy);
    let cover = (cover * scale * samples as f32).powi(2);
    let center_x = stride as f32 / 2.;
    let center_y = (height * samples) as f32 / 2.;
    let rgba: gpui::Rgba = color.into();
    let channel = |value: f32| (255. * unit(value)).round() as u8;
    // GPUI's image atlas uses BGRA. Keep straight color and resolve coverage in alpha.
    let [blue, green, red] = [channel(rgba.b), channel(rgba.g), channel(rgba.r)];
    let mut image = image::RgbaImage::from_pixel(
        width as u32,
        height as u32,
        image::Rgba([blue, green, red, 0]),
    );
    let first_row = (min_y.floor().max(0.) as usize / samples).min(height);
    let last_row = (max_y.ceil().max(0.) as usize)
        .div_ceil(samples)
        .min(height);
    let coverage = rgba.a / (samples * samples) as f32;
    for y in first_row..last_row {
        for x in 0..width {
            let mut alpha = 0.;
            for j in 0..samples {
                let row = y * samples + j;
                for i in 0..samples {
                    let col = x * samples + i;
                    let z = depth[row * stride + col];
                    if z == 0. {
                        continue;
                    }
                    let masked = cover > 0.
                        && z < cover_depth
                        && (col as f32 + 0.5 - center_x).powi(2)
                            + (row as f32 + 0.5 - center_y).powi(2)
                            < cover;
                    if !masked {
                        alpha += 0.16 + 0.84 * smooth((camera_depth - z.recip() + 6.) / 12.);
                    }
                }
            }
            if alpha > 0. {
                image.put_pixel(
                    x as u32,
                    y as u32,
                    image::Rgba([blue, green, red, channel(alpha * coverage)]),
                );
            }
        }
    }
    image
}

fn indicator(
    frame: RibbonFrame,
    idle: f32,
    elapsed: f32,
    failed: bool,
    [ink, red]: [Hsla; 2],
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let center = bounds.center();
            let u = unit(elapsed / 4000.);
            let accel = if u < 0.5 {
                2. * u * u
            } else {
                1. - 2. * (1. - u).powi(2)
            };
            let progress = unit((accel - 0.35) / 0.65);
            let merge = smooth((accel - 0.97) / 0.03);
            let color = if failed {
                ink.blend(red.opacity(merge))
            } else {
                ink
            };
            let radius = 14.987204 * (0.9 + 0.1 * merge);
            if u < 1. {
                let rotation = idle * 0.0042 + turn(u);
                let cover = (radius - 0.9 + 1.8 * merge + 1.25 * smooth((merge - 0.99) / 0.01))
                    * smooth((accel - 0.9) / 0.08);
                let mut buffers = frame.0.borrow_mut();
                RibbonFrame::drop_image(&mut buffers, window);
                let pixels = raster_ribbon(
                    &mut buffers.depth,
                    window.scale_factor().clamp(1., 3.),
                    rotation,
                    progress,
                    cover,
                    color,
                );
                let image =
                    std::sync::Arc::new(gpui::RenderImage::new([image::Frame::new(pixels)]));
                if window
                    .paint_image(bounds, bounds, Default::default(), image.clone(), 0, false)
                    .is_ok()
                {
                    buffers.image = Some(image);
                }
            } else {
                frame.clear(window);
            }
            if accel > 0.94 {
                let mut ring = PathBuilder::stroke(px(1.8));
                for i in 0..=96 {
                    let (s, c) = (TAU * i as f32 / 96.).sin_cos();
                    let p = center + point(px(radius * c), px(radius * s));
                    if i == 0 {
                        ring.move_to(p)
                    } else {
                        ring.line_to(p)
                    }
                }
                if let Ok(path) = ring.build() {
                    window.paint_path(path, color.opacity(smooth((accel - 0.94) / 0.03)))
                }
            }
            if elapsed > 4080. {
                let p = |x, y| center + point(px(x), px(y));
                let amount = symmetric((elapsed - 4080.) / 500.);
                if failed {
                    for (dir, t) in [(1., amount), (-1., symmetric((elapsed - 4120.) / 500.))] {
                        if t > 0. {
                            stroke(
                                window,
                                &[p(-5. * dir, -5.), p((10. * t - 5.) * dir, 10. * t - 5.)],
                                1.8,
                                color,
                            )
                        }
                    }
                } else {
                    let length = 16. * amount;
                    if length <= 5. {
                        stroke(window, &[p(-8., 0.), p(-8. + length, length)], 1.6, color)
                    } else {
                        stroke(
                            window,
                            &[p(-8., 0.), p(-3., 5.), p(length - 8., 10. - length)],
                            1.6,
                            color,
                        )
                    }
                }
            }
        },
    )
    .w(px(RIBBON_WIDTH))
    .h(px(RIBBON_HEIGHT))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn raster_resolves_edges_and_interpolates_depth() {
        let mut depth = Vec::new();
        let mut draw = |rotation| raster_ribbon(&mut depth, 1.75, rotation, 0., 0., gpui::white());
        let frame = draw(0.4);
        assert_eq!(frame.dimensions(), (245, 84));
        let mut levels = [false; 256];
        for pixel in frame.pixels() {
            levels[usize::from(pixel.0[3])] = true;
        }
        assert!(levels[0]);
        assert!(levels.iter().filter(|seen| **seen).count() > 100);
        assert_ne!(frame, draw(0.5));
        assert_eq!(frame, draw(0.4));
    }

    #[test]
    fn completion_and_easing_have_stable_endpoints() {
        assert_eq!(turn(0.), 0.);
        assert!((turn(1.) - turn(0.99999)).abs() < 0.001);
        assert!(turn(0.8) > turn(0.7));
        assert_eq!(soft(1.), 1.);
        assert!(ribbon().iter().flatten().all(|v| v.dot(*v).is_finite()));
    }
}
