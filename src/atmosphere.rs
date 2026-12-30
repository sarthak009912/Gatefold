// GPUI's RenderImage consumes BGRA bytes.
use crate::{controls::motion, model::TransitionState, theme::*};
use ::image::{Frame, Rgba, RgbaImage, imageops};
use gpui_kit::*;
use std::{sync::Arc, time::Instant};

fn pool(x: f32, y: f32, cx: f32, cy: f32, sx: f32, sy: f32) -> f32 {
    (-0.5 * (((x - cx) / sx).powi(2) + ((y - cy) / sy).powi(2))).exp()
}

pub fn decode_bgra(bytes: &[u8]) -> Option<RgbaImage> {
    let mut img = ::image::load_from_memory(bytes).ok()?.to_rgba8();
    let limit = if img.width() > img.height() {
        960.
    } else {
        544.
    };
    if img.width() as f32 > limit || img.height() as f32 > limit {
        let scale = limit / img.width().max(img.height()) as f32;
        img = imageops::thumbnail(
            &img,
            (img.width() as f32 * scale).round().max(1.) as u32,
            (img.height() as f32 * scale).round().max(1.) as u32,
        );
    }
    for p in img.pixels_mut() {
        p.0.swap(0, 2);
    }
    Some(img)
}

pub fn dominant_accent(bgra: &RgbaImage) -> Hsla {
    let small = imageops::thumbnail(bgra, 28, 20);
    // Pick a hue family first so complementary colours do not average to grey.
    let mut bins = [0f32; 12];
    let bucket = |r: u8, g: u8, b: u8| {
        let c = Hsla::from(rgb((r as u32) << 16 | (g as u32) << 8 | b as u32));
        (
            (c.h * 12.).round() as usize % 12,
            c.s * (1. - (c.l - 0.5).abs() * 1.8),
        )
    };
    for p in small.pixels() {
        let [b, g, r, _] = p.0;
        let (i, w) = bucket(r, g, b);
        bins[i] += w * w;
    }
    let best = (0..12)
        .max_by(|&a, &b| bins[a].total_cmp(&bins[b]))
        .unwrap();
    if bins[best] < 1. {
        return default_accent();
    }
    let mut r_sum = 0f64;
    let mut g_sum = 0f64;
    let mut b_sum = 0f64;
    let mut w_sum = 0f64;
    for p in small.pixels() {
        let [b, g, r, _] = p.0;
        let (i, _) = bucket(r, g, b);
        if !matches!(i.abs_diff(best), 0 | 1 | 11) {
            continue;
        }
        let max = r.max(g).max(b) as f64;
        let min = r.min(g).min(b) as f64;
        let sat = if max > 0. { (max - min) / max } else { 0. };
        let lum = max / 255.;
        let w = 0.05 + sat * 2.5 * (1. - (lum - 0.6).abs());
        r_sum += r as f64 * w;
        g_sum += g as f64 * w;
        b_sum += b as f64 * w;
        w_sum += w;
    }
    if w_sum <= 0. {
        return default_accent();
    }
    accent_from_rgb([
        (r_sum / w_sum).clamp(0., 255.) as u8,
        (g_sum / w_sum).clamp(0., 255.) as u8,
        (b_sum / w_sum).clamp(0., 255.) as u8,
    ])
}

pub fn reflect(print: &RgbaImage, accent: Hsla) -> RgbaImage {
    let blur = imageops::blur(&imageops::thumbnail(print, 48, 32), 7.);
    let field = imageops::resize(&blur, 192, 120, imageops::FilterType::Triangle);
    let color = gpui_kit::Rgba::from(accent);
    let tint = [color.b, color.g, color.r];
    RgbaImage::from_fn(192, 120, |i, j| {
        let x = i as f32 / 191.;
        let y = j as f32 / 119.;
        let strength = 0.07
            + 0.76 * pool(x, y, 0.68, 0.08, 0.42, 0.34)
            + 0.25 * pool(x, y, 0.23, 0.36, 0.21, 0.37);
        let sample = field[(i, j)].0;
        let mut out = [255; 4];
        for k in 0..3 {
            out[k] =
                ([18., 12., 10.][k] + strength * (tint[k] * 112. + sample[k] as f32 * 0.17)) as u8;
        }
        Rgba(out)
    })
}

pub fn render_image(pixels: RgbaImage) -> Arc<RenderImage> {
    Arc::new(RenderImage::new([Frame::new(pixels)]))
}

// Convert normalized weights to source-over opacities. The bottom picture
// stays opaque through a dissolve, even if the arrows are clicked rapidly.
pub struct Dissolve<T> {
    layers: Vec<(T, f32)>,
    fade: TransitionState,
}

impl<T> Dissolve<T> {
    pub fn new() -> Self {
        Self {
            layers: vec![],
            fade: TransitionState::new([1.]),
        }
    }
    pub fn target(&self) -> Option<&T> {
        self.layers.last().map(|(item, _)| item)
    }
    pub fn push(&mut self, item: T) {
        let now = Instant::now();
        let f = self.fade.sample(now).0[0];
        if let Some(((_, w), rest)) = self.layers.split_last_mut() {
            *w = f;
            for (_, w) in rest {
                *w *= 1. - f;
            }
            self.layers.retain(|(_, w)| *w > 0.002);
        }
        self.fade.reset(
            [if self.layers.is_empty() { 1. } else { 0. }],
            [1.],
            now,
            WASH_MS,
        );
        self.layers.push((item, 1.));
    }
    pub fn sample(&mut self, w: &mut Window, cx: &App) -> Vec<(&T, f32, f32)> {
        let [f] = motion(&mut self.fade, w, cx);
        if f >= 1. && self.layers.len() > 1 {
            self.layers.drain(..self.layers.len() - 1);
        }
        let mut sum = 0.;
        self.layers
            .iter()
            .enumerate()
            .map(|(i, (layer, base))| {
                let weight = if i + 1 == self.layers.len() {
                    f
                } else {
                    base * (1. - f)
                };
                sum += weight;
                (layer, weight / sum.max(0.0001), weight)
            })
            .collect()
    }
}
pub struct Atmosphere(Dissolve<Arc<RenderImage>>);
impl Atmosphere {
    pub fn new() -> Self {
        Self(Dissolve::new())
    }
    pub fn set_glow(&mut self, glow: Arc<RenderImage>) {
        if self.0.target().is_none_or(|prev| !Arc::ptr_eq(prev, &glow)) {
            self.0.push(glow);
        }
    }
}
impl Render for Atmosphere {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut field = div().relative().size_full();
        for (image, alpha, _) in self.0.sample(w, cx) {
            field = field.child(
                img(image.clone())
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(ObjectFit::Fill)
                    .opacity(alpha),
            );
        }
        field
    }
}

// The fullscreen material is made from the playing artwork on the existing
// image workers. No desktop or underlying Home pixels are sampled.
pub fn frost(print: &RgbaImage) -> Arc<RenderImage> {
    let small = imageops::thumbnail(print, 56, 40);
    let soft = imageops::blur(&small, 5.);
    let mut field = imageops::resize(&soft, 192, 128, imageops::FilterType::Triangle);
    for (x, y, p) in field.enumerate_pixels_mut() {
        let u = x as f32 / 191.;
        let v = y as f32 / 127.;
        let mean = p.0[..3].iter().map(|c| *c as f32).sum::<f32>() / 3.;
        let light = 0.21
            + 0.38 * pool(u, v, 0.27, 0.27, 0.36, 0.36)
            + 0.19 * pool(u, v, 0.95, 0.6, 0.25, 0.36);
        for c in &mut p.0[..3] {
            *c = (11. + (mean + (*c as f32 - mean) * 1.78).clamp(0., 210.) * light) as u8;
        }
        p[3] = 255;
    }
    render_image(field)
}
