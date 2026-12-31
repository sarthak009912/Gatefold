use crate::{model::TransitionState, theme::*};
use gpui_kit::*;
use std::time::Instant;

#[derive(Clone, Copy)]
pub enum Icon {
    PrevPage,
    NextPage,
    Search,
    Settings,
    Shuffle,
    Repeat,
    RepeatOne,
    Queue,
    Lyrics,
    Add,
    Clock,
    Room,
    Heart,
    Saved,
    Motion,
    Reduced,
    Back,
    Play,
    Pause,
    Next,
    Volume,
    Quiet,
    Mute,
    Min,
    Max,
    Restore,
    Close,
    Home,
    Expand,
    ChevronDown,
    ChevronUp,
    PlayNext,
    Refresh,
    Sidebar,
    Compass,
    Radio,
    Library,
    Artist,
    Trend,
    Plus,
    Trash,
    Left,
    Right,
}
pub fn icon(symbol: Icon, color: Hsla, side: f32) -> impl IntoElement {
    use Icon::*;
    let body = match symbol {
        PrevPage => r#"<path d="m15 5-7 7 7 7"/>"#,
        NextPage => r#"<path d="m9 5 7 7-7 7"/>"#,
        Search => r#"<circle cx="10" cy="10" r="6.5"/><path d="m15 15 6 6"/>"#,
        Settings => {
            r#"<path d="M3 6h7m4 0h7M3 12h11m4 0h3M3 18h3m4 0h11"/><circle cx="12" cy="6" r="2"/><circle cx="16" cy="12" r="2"/><circle cx="8" cy="18" r="2"/>"#
        }
        Shuffle => {
            r#"<path d="M3 6h2c5 0 9 12 14 12h2m-3-3 3 3-3 3M3 18h2q2 0 5-4m4-5q3-3 5-3h2m-3-3 3 3-3 3"/>"#
        }
        Repeat | RepeatOne => {
            if matches!(symbol, RepeatOne) {
                r#"<path d="M3 10V8q0-3 3-3h12l-3-3m6 12v2q0 3-3 3H6l3 3m1-12 2-1v6"/>"#
            } else {
                r#"<path d="M3 11V9q0-3 3-3h14l-3-3m3 3-3 3m4 4v2q0 3-3 3H4l3 3m-3-3 3-3"/>"#
            }
        }
        Queue => {
            r#"<path d="M3 5h18M3 11h9M3 17h9"/><path fill="currentColor" d="m16 11 6 4-6 4z"/>"#
        }
        Lyrics => {
            r#"<rect x="9" y="2" width="6" height="13" rx="3"/><path d="M5 11a7 7 0 0 0 14 0m-7 7v4m-3 0h6"/>"#
        }
        Add => r#"<path d="M3 5h16M3 11h8M3 17h8m6-6v10m-5-5h10"/>"#,
        Clock => r#"<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>"#,
        Room => {
            r#"<circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="2"/><path d="M6 12a6 6 0 0 1 6-6m6 6a6 6 0 0 1-6 6"/>"#
        }
        Heart => {
            r#"<path d="M12 20S2 14 2 8.5A5.5 5.5 0 0 1 12 5.4 5.5 5.5 0 0 1 22 8.5C22 14 12 20 12 20Z"/>"#
        }
        Saved => {
            r#"<path fill="currentColor" d="M12 20S2 14 2 8.5A5.5 5.5 0 0 1 12 5.4 5.5 5.5 0 0 1 22 8.5C22 14 12 20 12 20Z"/>"#
        }
        Motion => r#"<path d="M2 9h5m-3 6h3m4-10 10 7-10 7z"/>"#,
        Reduced => r#"<path d="M2 9h5m-3 6h3m5-9v12m6-12v12"/>"#,
        Back => {
            r#"<path fill="currentColor" d="M18 5 8 12l10 7z"/><path stroke-width="2.5" d="M5 5v14"/>"#
        }
        Next => {
            r#"<path fill="currentColor" d="m6 5 10 7-10 7z"/><path stroke-width="2.5" d="M19 5v14"/>"#
        }
        Play => r#"<path fill="currentColor" d="M7 4.5 19 12 7 19.5z"/>"#,
        Pause => r#"<path stroke-width="4" d="M8 6v12m8-12v12"/>"#,
        Volume => r#"<path d="M3 9h4l5-4v14l-5-4H3zM16 9q3 3 0 6m3-9q6 6 0 12"/>"#,
        Quiet => r#"<path d="M3 9h4l5-4v14l-5-4H3zM16 9q3 3 0 6"/>"#,
        Mute => r#"<path d="M3 9h4l5-4v14l-5-4H3zM16 10l5 5m0-5-5 5"/>"#,
        Min => r#"<path d="M5 12h14"/>"#,
        Max => r#"<rect x="5" y="5" width="14" height="14"/>"#,
        Restore => r#"<path d="M8 8V5h11v11h-3"/><rect x="5" y="8" width="11" height="11"/>"#,
        Close => r#"<path d="M5 5l14 14M5 19 19 5"/>"#,
        Home => {
            r#"<path d="M3 10.5 12 3l9 7.5V20a1 1 0 0 1-1 1h-5.5v-6.5h-5V21H4a1 1 0 0 1-1-1z"/>"#
        }
        Expand => r#"<path d="M15 3h6v6M9 21H3v-6M21 3l-7 7M3 21l7-7"/>"#,
        ChevronUp => r#"<path d="m6 15 6-6 6 6"/>"#,
        PlayNext => {
            r#"<path d="M3 5h18M3 11h9M3 17h9"/><path d="m16 11 6 4-6 4z" fill="currentColor"/>"#
        }
        ChevronDown => r#"<path d="m6 9 6 6 6-6"/>"#,
        Sidebar => r#"<rect x="3" y="4" width="18" height="16" rx="3"/><path d="M9 4v16"/>"#,
        Compass => r#"<circle cx="12" cy="12" r="10"/><path d="m16.5 7.5-3 6-6 3 3-6z"/>"#,
        Radio => {
            r#"<circle cx="12" cy="12" r="2"/><path d="M7 7a7 7 0 0 0 0 10M17 7a7 7 0 0 1 0 10M4 4a11 11 0 0 0 0 16M20 4a11 11 0 0 1 0 16"/>"#
        }
        Library => r#"<path d="M3 4v16m4-16v16m4-16v16M15 5l5 15"/>"#,
        Artist => r#"<circle cx="12" cy="7" r="4.5"/><path d="M3 21v-2q0-5 9-5t9 5v2"/>"#,
        Trend => r#"<path d="M2 18l7-7 4 4 9-10m-7 0h7v7"/>"#,
        Trash => r#"<path d="M3 6h18M9 6V3h6v3M5 6l1 15h12l1-15M10 10v7m4-7v7"/>"#,
        Plus => r#"<path d="M4 12h16M12 4v16"/>"#,
        Left => r#"<path d="M21 12H3m8-8-8 8 8 8"/>"#,
        Right => r#"<path d="M3 12h18m-8-8 8 8-8 8"/>"#,
        Refresh => r#"<path d="M21 12a9 9 0 1 1-2.64-6.36M21 3v6h-6"/>"#,
    };
    let data = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round">{body}</svg>"#
    );
    svg()
        .data(data.as_bytes())
        .size(px(side))
        .flex_shrink_0()
        .text_color(color)
}

pub fn motion<const D: usize>(
    state: &mut TransitionState<D>,
    window: &mut Window,
    cx: &App,
) -> [f32; D] {
    if cx.reduce_motion() {
        state.finish();
    }
    let (value, running) = state.sample(Instant::now());
    if running {
        window.request_animation_frame();
    }
    value
}

pub fn lift(
    id: impl Into<ElementId>,
    window: &mut Window,
    cx: &mut App,
) -> (f32, Entity<TransitionState>) {
    let state = window.use_keyed_state(id, cx, |_, _| TransitionState::new([0.]));
    let value = state.update(cx, |state, cx| motion(state, window, cx)[0]);
    (value, state)
}
pub fn hover(state: Entity<TransitionState>) -> impl Fn(&bool, &mut Window, &mut App) {
    move |over, _, cx| {
        state.update(cx, |state, cx| {
            state.aim([if *over { 1. } else { 0. }], Instant::now(), HOVER_MS);
            cx.notify();
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Plain,
    Selected,
    Primary,
    Cream,
    Close,
    Disabled,
}

pub fn button(
    id: &'static str,
    label: &'static str,
    symbol: Icon,
    kind: Kind,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let t = cx.theme();
    let (v, state) = lift(id, window, cx);
    let (fill, ink) = match kind {
        Kind::Primary | Kind::Cream => (t.accent_primary.blend(t.text.opacity(v)), t.surface),
        Kind::Selected => (t.accent_primary.opacity(0.10 + v * 0.06), t.accent_primary),
        Kind::Close => (t.close_hover.opacity(v), t.text),
        _ => (t.text.opacity(v * 0.07), t.text.blend(t.white.opacity(v))),
    };
    let primary = matches!(kind, Kind::Primary | Kind::Cream);
    let edge = t.text.opacity(if primary { 0. } else { v * HOVER });
    let caption = matches!(symbol, Icon::Min | Icon::Max | Icon::Restore | Icon::Close);
    let radius = if kind == Kind::Cream || matches!(id, "save" | "shuffle" | "add") {
        20.
    } else if matches!(
        id,
        "hero-prev" | "hero-next" | "home-hero-add" | "home-hero-play"
    ) {
        24.
    } else if kind == Kind::Primary {
        24.
    } else if caption {
        0.
    } else if matches!(id, "room" | "discover" | "saved" | "motion") {
        12.
    } else {
        CONTROL_RADIUS
    };
    let control = div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .tooltip(move |_, cx| cx.new(|_| Hint(label)).into())
        .accessibility_id(id)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .size(px(if kind == Kind::Primary { 48. } else { 40. }))
        .bg(fill)
        .rounded(px(radius))
        .border_2()
        .border_color(edge.opacity(0.))
        .child(icon(
            symbol,
            ink,
            if kind == Kind::Primary {
                24.
            } else if caption {
                16.
            } else {
                20.
            },
        ));
    if kind == Kind::Disabled {
        return control.aria_disabled(true).opacity(DISABLED);
    }
    control
        .focusable()
        .tab_stop(true)
        .cursor_pointer()
        .on_hover(hover(state))
        .relative()
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px((radius - 2.).max(0.)))
                .border_1()
                .border_color(edge),
        )
        .active(move |s| {
            s.bg(if primary {
                t.secondary
            } else {
                t.floating_overlay
            })
            .border_color(t.text.opacity(CONTROL))
        })
        .focus_visible(move |s| s.border_color(if primary { t.surface } else { t.accent_primary }))
        .on_key_down(|e, _, cx| {
            if e.keystroke.key == "space" {
                cx.stop_propagation()
            }
        })
}
struct WheelState {
    ease: TransitionState,
    goal: f32,
    running: bool,
}

// Animate discrete wheel notches. High-resolution touchpad events already
// carry momentum from the OS and should follow the fingers directly.
pub fn smooth_scroll<K: Into<ElementId>>(
    key: K,
    handle: ScrollHandle,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<K> {
    let state = window.use_keyed_state(key, cx, |_, _| WheelState {
        ease: TransitionState::new([0.]),
        goal: 0.,
        running: false,
    });
    state.update(cx, |s, cx| {
        if s.running {
            let [y] = motion(&mut s.ease, window, cx);
            handle.set_offset(point(px(0.), px(y)));
            s.running = (y - s.goal).abs() > 0.05;
        }
    });
    canvas(
        move |bounds, w, _| w.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hit, w, _| {
            w.on_mouse_event(move |e: &ScrollEvent, phase, w, cx| {
                if !phase.capture()
                    || !hit.should_handle_scroll(w)
                    || !handle.bounds().contains(&e.position)
                    || cx.reduce_motion()
                {
                    return;
                }
                let delta = match e.delta {
                    ScrollDelta::Pixels(_) => {
                        state.update(cx, |s, _| s.running = false);
                        return;
                    }
                    ScrollDelta::Lines(lines) => lines.y * 32.,
                    ScrollDelta::Pages(pages) => pages.y * f32::from(handle.bounds().size.height),
                };
                let max = f32::from(handle.max_offset().y);
                if max <= 0. || delta == 0. {
                    return;
                }
                state.update(cx, |s, cx| {
                    let current = f32::from(handle.offset().y);
                    let from = if s.running && (s.goal - current) * delta > 0. {
                        s.goal
                    } else {
                        current
                    };
                    s.goal = (from + delta).clamp(-max, 0.);
                    s.ease.reset([current], [s.goal], Instant::now(), 190);
                    s.running = true;
                    cx.notify();
                });
                cx.stop_propagation();
            });
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

pub fn scroll_area(
    id: &'static str,
    window: &mut Window,
    cx: &mut App,
) -> (ScrollHandle, impl IntoElement + use<>) {
    let handle = window
        .use_keyed_state(id, cx, |_, _| ScrollHandle::new())
        .read(cx)
        .clone();
    let movement = smooth_scroll(
        SharedString::from(format!("wheel-{id}")),
        handle.clone(),
        window,
        cx,
    );
    (handle, movement)
}

struct Hint(&'static str);
impl Render for Hint {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        type_line(13., 20., t.text)
            .bg(t.surface)
            .px(px(10.))
            .py(px(5.))
            .rounded(px(6.))
            .child(self.0)
    }
}

fn row_action(id: &'static str, label: &'static str, symbol: Icon, t: Theme) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .tooltip(move |_, cx| cx.new(|_| Hint(label)).into())
        .focusable()
        .tab_stop(true)
        .size(px(28.))
        .flex_shrink_0()
        .rounded(px(14.))
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .hover(move |s| s.bg(t.white.opacity(0.17)))
        .focus_visible(move |s| s.bg(t.accent_primary.opacity(0.32)))
        .child(icon(symbol, t.text, 16.))
}

pub fn song_actions(
    t: Theme,
    enqueue: impl Fn(bool, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    let mut bar = div().flex().items_center().flex_shrink_0();
    for (id, label, symbol, next) in [
        ("play-next", "Play next", Icon::PlayNext, true),
        ("enqueue", "Add to queue", Icon::Plus, false),
    ] {
        let enqueue = enqueue.clone();
        bar = bar.child(row_action(id, label, symbol, t).on_click(move |_, w, cx| {
            cx.stop_propagation();
            enqueue(next, w, cx);
        }));
    }
    bar
}

pub fn queue_actions(
    i: usize,
    len: usize,
    t: Theme,
    edit: impl Fn(crate::model::QueueEdit, &mut App) + Clone + 'static,
) -> Div {
    use crate::model::QueueEdit::*;
    let mut bar = div().flex().items_center().flex_shrink_0();
    for (id, label, symbol, action, enabled) in [
        ("first", "Play next", Icon::PlayNext, First, i > 1),
        ("up", "Move up", Icon::ChevronUp, Up, i > 0),
        ("down", "Move down", Icon::ChevronDown, Down, i + 1 < len),
        ("remove", "Remove from queue", Icon::Close, Remove, true),
    ] {
        let edit = edit.clone();
        if enabled {
            bar = bar.child(row_action(id, label, symbol, t).on_click(move |_, _, cx| {
                cx.stop_propagation();
                edit(action, cx);
            }));
        } else {
            bar = bar.child(div().w(px(28.)));
        }
    }
    bar
}
