use crate::{
    audio::AudioState,
    controls::{hover, lift},
    model::timestamp,
    theme::*,
};
use gpui_kit::*;
use std::{cell::Cell, rc::Rc, sync::Arc, sync::atomic::Ordering};

pub enum ScrubberEvent {
    Seek(f32),
    Finished,
}

pub struct PlaybackScrubber {
    audio: Arc<AudioState>,
    accent: Hsla,
    preview: Option<f32>,
    dragging: bool,
    drag_pos: f32,
    bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl EventEmitter<ScrubberEvent> for PlaybackScrubber {}

impl PlaybackScrubber {
    pub fn new(audio: Arc<AudioState>) -> Self {
        Self {
            audio,
            accent: default_accent(),
            preview: None,
            dragging: false,
            drag_pos: 0.,
            bounds: Rc::default(),
        }
    }

    pub fn set_accent(&mut self, accent: Hsla) {
        self.accent = accent;
    }

    fn duration(&self) -> f32 {
        (self.audio.duration_ms.load(Ordering::Acquire) as f32 / 1000.).max(0.)
    }

    fn position(&self) -> f32 {
        if self.dragging {
            self.drag_pos
        } else {
            self.audio.pos_ms.load(Ordering::Acquire) as f32 / 1000.
        }
    }

    fn seconds(&self, x: Pixels) -> f32 {
        let b = self.bounds.get();
        let dur = self.duration();
        if dur <= 0. {
            return 0.;
        }
        ((x - b.origin.x) / b.size.width.max(px(1.))).clamp(0., 1.) * dur
    }

    fn drag(&mut self, x: Pixels, end: bool, cx: &mut Context<Self>) {
        if self.duration() <= 0. {
            self.dragging = false;
            self.preview = None;
            return;
        }
        let pos = self.seconds(x);
        self.drag_pos = pos;
        self.dragging = !end;
        self.preview = (!end).then_some(pos);
        if end {
            cx.emit(ScrubberEvent::Seek(pos));
        }
        cx.notify();
    }

    fn key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let dur = self.duration();
        if dur <= 0. {
            return;
        }
        let step = if e.keystroke.modifiers.shift { 1. } else { 5. };
        let cur = self.position();
        let pos = match e.keystroke.key.as_str() {
            "left" => (cur - step).clamp(0., dur),
            "right" => (cur + step).clamp(0., dur),
            "home" => 0.,
            "end" => dur,
            _ => return,
        };
        self.preview = None;
        cx.emit(ScrubberEvent::Seek(pos));
        cx.stop_propagation();
        cx.notify();
    }
}

impl Render for PlaybackScrubber {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let accent = self.accent;
        let playing = self.audio.playing.load(Ordering::Acquire);
        let loading = self.audio.loading.load(Ordering::Acquire);
        if self.audio.take_finished() {
            cx.emit(ScrubberEvent::Finished);
        }
        if playing || loading {
            window.request_animation_frame();
        }
        let total = self.duration();
        let pos = self.position().clamp(0., total.max(0.));
        let ratio = if total > 0. {
            (pos / total).clamp(0., 1.)
        } else {
            0.
        };
        let peaks = self.audio.peaks();
        let has_peaks = peaks.iter().any(|&v| v > 0.);
        let (v, state) = lift("wave-hover", window, cx);
        let cached_bounds = self.bounds.clone();
        let preview = self.preview;
        let dragging = self.dragging;
        let movement = cx.listener(|this, e: &MouseMoveEvent, _, cx| {
            if this.dragging {
                this.drag(e.position.x, !e.dragging(), cx);
            } else {
                let next = this
                    .bounds
                    .get()
                    .contains(&e.position)
                    .then(|| this.seconds(e.position.x));
                if this.preview != next {
                    this.preview = next;
                    cx.notify();
                }
            }
        });
        let bars = canvas(
            move |b, _, _| cached_bounds.set(b),
            move |b, _, window, _| {
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                    if phase.capture() {
                        movement(e, w, cx);
                    }
                });
                let width = f32::from(b.size.width);
                let pitch = if width > 340. { 5. } else { 4. };
                let count = (width / pitch).floor().max(1.) as usize;
                let center = b.center().y;
                let needle = b.origin.x + px((width - 2.).max(0.) * ratio + 1.);
                for i in 0..count {
                    let x = b.origin.x + px(i as f32 * pitch + 1.);
                    let amp = if has_peaks {
                        peaks[i * peaks.len() / count]
                    } else {
                        // Neutral idle envelope until the audio worker publishes real peaks.
                        let n = i as f32;
                        0.13 + (n * 1.31).sin().abs() * (0.16 + 0.33 * (n * 0.12).sin().powi(4))
                    };
                    let h = px((amp * (12. + 2. * v)).round().max(1.));
                    let ink = if x < needle {
                        pastel(accent)
                    } else if preview
                        .is_some_and(|p| total > 0. && (i as f32 / count as f32) < p / total)
                    {
                        pastel(accent).opacity(0.62)
                    } else {
                        t.white.opacity(0.28 + v * 0.21)
                    };
                    window.paint_quad(
                        fill(
                            Bounds::new(point(x, center - h), size(px(pitch - 2.), h * 2.)),
                            ink,
                        )
                        .corner_radii(px(1.)),
                    );
                }
                if let Some(p) = preview
                    && total > 0.
                {
                    let x = b.origin.x + px((width - 1.) * p / total);
                    window.paint_quad(fill(
                        Bounds::new(point(x, center - px(18.)), size(px(1.), px(36.))),
                        t.text.opacity(0.6),
                    ));
                }
                if total > 0. {
                    let h = px(if dragging { 14. } else { 12. });
                    window.paint_quad(
                        fill(
                            Bounds::new(point(needle - px(1.), center - h), size(px(2.), h * 2.)),
                            t.white,
                        )
                        .corner_radii(px(1.)),
                    );
                }
            },
        )
        .size_full();
        let wave = div()
            .id("wave")
            .role(Role::Slider)
            .aria_label("Seek in track")
            .accessibility_id("seek")
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(total as f64)
            .aria_numeric_value(pos.floor() as f64)
            .aria_numeric_value_step(5.)
            .focusable()
            .tab_stop(true)
            .flex_1()
            .min_w(px(0.))
            .h(px(30.))
            .px(px(4.))
            .overflow_hidden()
            .rounded(px(CONTROL_RADIUS))
            .border_2()
            .border_color(t.text.opacity(v * DIVIDER))
            .bg(t.recessed.opacity(v * 0.55))
            .focus_visible(move |s| s.border_color(t.accent_primary))
            .active(move |s| s.bg(t.recessed))
            .cursor_pointer()
            .on_hover(hover(state))
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    this.drag(e.position.x, false, cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, e: &MouseUpEvent, _, cx| {
                    if this.dragging {
                        this.drag(e.position.x, true, cx);
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, e: &MouseUpEvent, _, cx| {
                    if this.dragging {
                        this.drag(e.position.x, true, cx);
                    }
                }),
            )
            .child(bars);
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .font(numbers())
            .child(wave)
            .child(
                div()
                    .flex()
                    .justify_between()
                    .px(px(6.))
                    .child(
                        type_line(
                            12.,
                            16.,
                            if preview.is_some() {
                                pastel(accent)
                            } else {
                                t.text
                            },
                        )
                        .child(timestamp(
                            preview.unwrap_or(pos),
                            preview.is_some() && total > 0.,
                        )),
                    )
                    .child(type_line(12., 16., t.secondary).child(if total > 0. {
                        timestamp(total, false)
                    } else {
                        "–:––".to_string()
                    })),
            )
    }
}
