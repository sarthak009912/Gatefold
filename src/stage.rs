use crate::{controls::*, model::*, theme::*};
use gpui_kit::*;
use std::{collections::HashMap, sync::Arc, time::Instant};

pub fn thumb(
    covers: &HashMap<String, Arc<RenderImage>>,
    url: &str,
    side: f32,
    r: f32,
    t: Theme,
) -> Div {
    let mut holder = div()
        .size(px(side))
        .rounded(px(r))
        .overflow_hidden()
        .flex_shrink_0()
        .bg(t.surface);
    if !url.is_empty()
        && let Some(img_data) = covers.get(url)
    {
        holder = holder.child(
            img(img_data.clone())
                .size_full()
                .object_fit(ObjectFit::Cover)
                .rounded(px(r)),
        );
    }
    holder
}

pub fn track_text(track: &Track, color: Hsla, t: Theme) -> Div {
    div()
        .flex_1()
        .min_w(px(0.))
        .child(
            type_line(14., 20., color)
                .font_weight(FontWeight::SEMIBOLD)
                .truncate()
                .child(track.title.clone()),
        )
        .child(
            type_line(12., 16., t.secondary)
                .truncate()
                .child(track.artist.clone()),
        )
}

struct Meter(Instant, Hsla);
impl Render for Meter {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let phase = if cx.reduce_motion() {
            0.
        } else {
            w.request_animation_frame();
            self.0.elapsed().as_secs_f32() * 8.
        };
        let mut bars = div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(2.));
        for k in 0..4 {
            bars = bars.child(
                div()
                    .w(px(2.))
                    .h(px(11. + (phase + 2. * k as f32).sin() * 6.))
                    .rounded(px(1.))
                    .shadow(vec![shadow(self.1.opacity(0.95), 0., 3., 1.)])
                    .bg(t.white),
            );
        }
        bars
    }
}

#[derive(Clone)]
pub enum StageAction {
    Save(Track),
    Play(Track),
    PlayFromQueue(usize),
    QueueAdd(Track, bool),
    EditQueue(usize, QueueEdit),
    OpenCard(BrowseCard),
    PlayCurrent,
    Shuffle,
    Add,
    RefreshRadio,
    ToggleAutoplay,
    OpenFullscreen,
    HeroStep(isize),
    HeroJump(usize),
    Retry,
    NewPlaylist,
    OpenPlaylist(String),
    AddSongs,
    DeletePlaylist,
    RemoveSong(String),
}

#[derive(Clone)]
pub struct StageState {
    pub current: Option<Track>,
    pub channel: Channel,
    pub tracks: Vec<Track>,
    pub trending: Vec<Track>,
    pub ranked: bool,
    pub personal: Vec<Track>,
    pub recent: Vec<Track>,
    pub home_loading: bool,
    pub home_offline: bool,
    pub hero_index: usize,
    pub hero_accent: Hsla,
    pub shelves: Vec<Shelf>,
    pub saved: Vec<Track>,
    pub playlists: Vec<Playlist>,
    pub queue_label: String,
    pub radio_loading: bool,
    pub autoplay_radio: bool,
    pub loading_list: bool,
    pub list_error: Option<String>,
    pub playing: bool,
    pub stream_loading: bool,
    pub format_label: String,
    pub stream_error: Option<String>,
    pub accent: Hsla,
    pub shuffled: bool,
    pub expanded: bool,
    pub drawer: bool,
}

impl Default for StageState {
    fn default() -> Self {
        Self {
            current: None,
            channel: Channel::Home,
            tracks: Vec::new(),
            trending: Vec::new(),
            ranked: false,
            personal: vec![],
            recent: vec![],
            home_loading: false,
            home_offline: false,
            hero_index: 0,
            hero_accent: default_accent(),
            shelves: Vec::new(),
            saved: Vec::new(),
            playlists: vec![],
            queue_label: String::new(),
            radio_loading: false,
            autoplay_radio: true,
            loading_list: false,
            list_error: None,
            playing: false,
            stream_loading: false,
            format_label: String::new(),
            stream_error: None,
            accent: default_accent(),
            shuffled: false,
            expanded: true,
            drawer: false,
        }
    }
}

struct Slide {
    title: String,
    artist: String,
    url: String,
    image: Option<Arc<RenderImage>>,
    accent: Hsla,
}
enum Tile {
    Song(Track),
    Card(BrowseCard),
}
fn section(name: &str, size: f32, t: Theme) -> Div {
    type_line(size, size + 8., t.text)
        .font_weight(FontWeight::BOLD)
        .mt(px(12.))
        .mb(px(8.))
        .truncate()
        .child(name.to_owned())
}
pub struct Stage {
    pub covers: Arc<HashMap<String, Arc<RenderImage>>>,
    scene: StageState,
    meter: Entity<Meter>,
    scroll: UniformListScrollHandle,
    feed: ScrollHandle,
    prev_cover: Option<Arc<RenderImage>>,
    curr_cover: Option<Arc<RenderImage>>,
    art: TransitionState<1>,
    slides: crate::atmosphere::Dissolve<Slide>,
}

impl EventEmitter<StageAction> for Stage {}

impl Stage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            covers: Arc::new(HashMap::new()),
            scene: StageState::default(),
            meter: cx.new(|_| Meter(Instant::now(), default_accent())),
            scroll: UniformListScrollHandle::new(),
            feed: ScrollHandle::new(),
            prev_cover: None,
            curr_cover: None,
            art: TransitionState::new([1.]),
            slides: crate::atmosphere::Dissolve::new(),
        }
    }

    pub fn select(&mut self, scene: StageState, cx: &mut Context<Self>) {
        let display_track = if matches!(scene.channel, Channel::Collection { .. }) {
            scene.tracks.first()
        } else {
            scene.current.as_ref()
        };
        let next_cover = display_track
            .and_then(|t| self.covers.get(&t.thumbnail_url))
            .cloned();
        let cover_changed = match (&self.curr_cover, &next_cover) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
        if cover_changed {
            self.prev_cover = self.curr_cover.take();
            self.curr_cover = next_cover;
            self.art.reset([0.], [1.], Instant::now(), SLEEVE_MS);
        }

        if let Some(tr) = scene.trending.get(scene.hero_index) {
            let image = self.covers.get(&tr.thumbnail_url).cloned();
            if self.slides.target().is_none_or(|old| {
                old.url != tr.thumbnail_url
                    || old.title != tr.title
                    || old.artist != tr.artist
                    || old.image.is_some() != image.is_some()
            }) {
                self.slides.push(Slide {
                    title: tr.title.clone(),
                    artist: tr.artist.clone(),
                    url: tr.thumbnail_url.clone(),
                    image,
                    accent: scene.hero_accent,
                });
            }
        }
        if self.scene.accent != scene.accent {
            let accent = scene.accent;
            self.meter.update(cx, |m, cx| {
                m.1 = accent;
                cx.notify();
            });
        }
        let track_changed = self.scene.current.as_ref().map(|t| &t.video_id)
            != scene.current.as_ref().map(|t| &t.video_id);
        if (track_changed || self.scene.channel != scene.channel) && scene.channel != Channel::Room
        {
            if let Some(cur) = &scene.current
                && let Some(i) = scene.tracks.iter().position(|t| t.video_id == cur.video_id)
            {
                self.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
            } else {
                self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            }
        }
        if self.scene.channel != scene.channel {
            self.feed = ScrollHandle::new();
        }
        self.scene = scene;
    }

    fn is_saved(&self, video_id: &str) -> bool {
        self.scene.saved.iter().any(|t| t.video_id == video_id)
    }

    fn sleeve(&self, side: f32, alpha: f32, t: Theme) -> Div {
        let ink = self.scene.accent;
        let mut print = div()
            .shadow(vec![
                shadow(t.black.opacity(0.46), 8., 12., 0.),
                shadow(ink.opacity(0.55), 8., 28., 1.),
            ])
            .relative()
            .size(px(side))
            .flex_shrink_0()
            .bg(t.surface)
            .rounded(px(PRINT_RADIUS))
            .overflow_hidden();
        if let Some(prev) = &self.prev_cover
            && alpha < 1.
        {
            print = print.child(
                img(prev.clone())
                    .id("hero-prev")
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .rounded(px(PRINT_RADIUS))
                    .opacity(1. - alpha),
            );
        }
        if let Some(curr) = &self.curr_cover {
            print = print.child(
                img(curr.clone())
                    .id("hero-curr")
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .rounded(px(PRINT_RADIUS))
                    .opacity(alpha),
            );
        } else {
            print = print.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(Icon::Room, t.muted.opacity(0.35), side * 0.28)),
            );
        }
        print
            .child(t.sheen(PRINT_RADIUS))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(12.))
                    .right(px(12.))
                    .h(px(1.))
                    .bg(t.white.opacity(0.52)),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(PRINT_RADIUS))
                    .border_1()
                    .border_color(t.text.opacity(CONTROL)),
            )
    }

    fn hero_carousel(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = cx.theme();
        let count = self.scene.trending.len();
        let idx = self.scene.hero_index;
        let mut banner = div()
            .id("home-hero")
            .relative()
            .w_full()
            .h(px(height))
            .rounded(px(16.))
            .overflow_hidden()
            .bg(t.base);
        let Some(track) = self.scene.trending.get(idx).cloned() else {
            return banner.flex().items_center().justify_center().child(
                type_line(18., 24., t.secondary).child(if self.scene.home_loading {
                    "Loading music…"
                } else {
                    "Music library unavailable"
                }),
            );
        };
        let accent = pastel(self.scene.hero_accent);
        let pad = (width * 0.048).clamp(18., 72.);
        let scale = (height / 268.).clamp(0.72, 1.23);
        let measure = width * 0.555 - pad;
        let current = self
            .scene
            .current
            .as_ref()
            .is_some_and(|c| c.video_id == track.video_id);
        let active = current && self.scene.playing;
        let layers = self.slides.sample(window, cx);
        for (slide, alpha, _) in &layers {
            let mut shade = slide.accent;
            shade.l = 0.19;
            shade.s = (shade.s * 1.2).min(0.82);
            let mut backdrop = div()
                .absolute()
                .inset_0()
                .rounded(px(16.))
                .overflow_hidden()
                .bg(shade);
            if let Some(art) = &slide.image {
                let dims = art.size(0);
                let aspect = dims.width.0 as f32 / dims.height.0.max(1) as f32;
                let art_w = (height * aspect).clamp(
                    width * if aspect < 1.25 { 0.30 } else { 0.49 },
                    width * 0.68,
                );
                backdrop = backdrop.child(
                    div()
                        .absolute()
                        .right_0()
                        .h_full()
                        .w(px(art_w))
                        .overflow_hidden()
                        .rounded_r(px(16.))
                        .child(
                            img(art.clone())
                                .size_full()
                                .object_fit(ObjectFit::Cover)
                                .rounded_r(px(16.)),
                        )
                        .child(div().absolute().inset_0().bg(linear_gradient(
                            90.,
                            linear_color_stop(shade, 0.),
                            linear_color_stop(shade.opacity(0.), 0.38),
                        ))),
                );
            }
            backdrop = backdrop.child(div().absolute().inset_0().rounded(px(16.)).bg(
                linear_gradient(
                    180.,
                    linear_color_stop(t.black.opacity(0.), 0.58),
                    linear_color_stop(t.black.opacity(0.37), 1.),
                ),
            ));
            backdrop = backdrop.child(div().absolute().inset_0().rounded(px(16.)).bg(
                linear_gradient(
                    90.,
                    linear_color_stop(t.window_chrome.opacity(0.88), 0.),
                    linear_color_stop(t.window_chrome.opacity(0.), 0.72),
                ),
            ));
            banner = banner.child(backdrop.opacity(*alpha));
        }
        let mut words = div()
            .absolute()
            .left(px(pad))
            .top(px(height * 0.105))
            .w(px(measure))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(icon(Icon::Trend, accent, 20. * scale))
                    .child(
                        type_line((13. * scale).max(11.), 20. * scale, t.text)
                            .font_weight(FontWeight::BOLD)
                            .child(if self.scene.ranked {
                                "Trending worldwide"
                            } else {
                                "Featured"
                            }),
                    ),
            );
        for (slide, _, weight) in &layers {
            let chars = slide.title.chars().count().max(1) as f32;
            let font = (measure / (chars * 0.565)).clamp(28. * scale, 56. * scale);
            words = words.child(
                div()
                    .absolute()
                    .w_full()
                    .top(px(26. * scale))
                    .opacity(*weight)
                    .child(
                        type_line(font, 68. * scale, t.white)
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .truncate()
                            .child(slide.title.clone()),
                    )
                    .child(
                        type_line((21. * scale).max(15.), 28. * scale, t.text)
                            .truncate()
                            .child(slide.artist.clone()),
                    ),
            );
        }
        let queue_track = track.clone();
        let next_track = track.clone();
        let play = button(
            "home-hero-play",
            if active { "Pause" } else { "Play" },
            if active { Icon::Pause } else { Icon::Play },
            Kind::Cream,
            window,
            cx,
        )
        .h(px(42. * scale))
        .w(px(118. * scale))
        .rounded(px(28.))
        .gap(px(7.))
        .bg(accent)
        .hover(move |s| s.bg(t.white))
        .child(
            type_line(18. * scale, 22. * scale, t.surface)
                .font_weight(FontWeight::BOLD)
                .child(if active { "Pause" } else { "Play" }),
        )
        .on_click(cx.listener(move |_, _, _, cx| {
            cx.emit(if current {
                StageAction::PlayCurrent
            } else {
                StageAction::Play(track.clone())
            })
        }));
        let add = button(
            "home-hero-add",
            "Add to queue",
            Icon::Plus,
            Kind::Plain,
            window,
            cx,
        )
        .size(px(36. * scale))
        .rounded(px(24.))
        .border_1()
        .border_color(t.white.opacity(0.60))
        .on_click(cx.listener(move |_, _, _, cx| {
            cx.emit(StageAction::QueueAdd(queue_track.clone(), false))
        }));
        banner = banner.child(words).child(
            div()
                .absolute()
                .left(px(pad))
                .bottom(px(height * 0.17))
                .flex()
                .items_center()
                .gap(px(18. * scale))
                .child(play)
                .child(
                    button(
                        "hero-next-track",
                        "Play next",
                        Icon::PlayNext,
                        Kind::Plain,
                        window,
                        cx,
                    )
                    .size(px(36. * scale))
                    .rounded(px(24.))
                    .border_1()
                    .border_color(t.white.opacity(0.6))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(StageAction::QueueAdd(next_track.clone(), true))
                    })),
                )
                .child(add),
        );
        if count > 1 {
            let mut dots = div()
                .absolute()
                .bottom(px(4.))
                .left_0()
                .right_0()
                .flex()
                .justify_center();
            for i in 0..count {
                dots = dots.child(
                    div()
                        .id(("hero-dot", i))
                        .role(Role::Button)
                        .aria_label(format!("Show track {}", i + 1))
                        .aria_selected(i == idx)
                        .focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .px(px(3.))
                        .py(px(9.))
                        .rounded(px(6.))
                        .focus_visible(move |s| s.bg(t.white.opacity(0.2)))
                        .hover(move |s| s.bg(t.white.opacity(0.08)))
                        .child(
                            div()
                                .h(px(4.))
                                .w(px(if i == idx { 38. } else { 28. }))
                                .rounded(px(2.))
                                .bg(if i == idx {
                                    accent
                                } else {
                                    t.white.opacity(0.34)
                                }),
                        )
                        .on_click(
                            cx.listener(move |_, _, _, cx| cx.emit(StageAction::HeroJump(i))),
                        ),
                );
            }
            let mut arrows = div()
                .absolute()
                .right(px(16.))
                .bottom(px(14.))
                .flex()
                .gap(px(10.));
            for (id, label, symbol, step) in [
                ("hero-prev", "Previous feature", Icon::PrevPage, -1),
                ("hero-next", "Next feature", Icon::NextPage, 1),
            ] {
                arrows = arrows.child(
                    button(id, label, symbol, Kind::Plain, window, cx)
                        .size(px(34.))
                        .rounded(px(18.))
                        .bg(t.black.opacity(0.48))
                        .hover(move |s| s.bg(t.black.opacity(0.78)))
                        .on_click(
                            cx.listener(move |_, _, _, cx| cx.emit(StageAction::HeroStep(step))),
                        ),
                );
            }
            if width >= 550. {
                banner = banner.child(dots);
            }
            banner = banner.child(arrows);
        }
        banner
    }

    fn hero(&self, side: f32, available: f32, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        let s = &self.scene;
        let compact = side < 224. || available < 460.;
        let tiny = available < 348.;

        if let Channel::Collection { kind, title, .. } = &s.channel {
            let mut header = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.))
                .items_start()
                .justify_center()
                .child(type_line(14., 20., t.secondary).child(kind.clone()))
                .child(
                    type_line(if compact { 28. } else { 40. }, 48., t.text)
                        .font_weight(FontWeight::BOLD)
                        .truncate()
                        .w_full()
                        .child(title.clone()),
                );
            if let Some(first) = s.tracks.first().cloned() {
                header = header.child(
                    button(
                        "collection-play",
                        "Play",
                        Icon::Play,
                        Kind::Cream,
                        window,
                        cx,
                    )
                    .mt(px(16.))
                    .w(px(112.))
                    .h(px(40.))
                    .gap(px(6.))
                    .rounded(px(20.))
                    .bg(pastel(s.accent))
                    .child(
                        type_line(16., 20., t.surface)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Play"),
                    )
                    .on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(StageAction::Play(first.clone()))),
                    ),
                );
            } else {
                header = header.child(
                    type_line(14., 20., t.secondary).child(
                        if s.loading_list {
                            "Loading songs…"
                        } else {
                            "No songs available"
                        }
                        .to_string(),
                    ),
                );
            }
            return header;
        }
        let Some(record) = s.current.clone() else {
            let heading = if s.loading_list {
                "Loading listening room…"
            } else if let Some(err) = &s.list_error {
                err.as_str()
            } else {
                "Pick a song to start listening"
            };
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.))
                .items_start()
                .justify_center()
                .child(
                    type_line(if compact { 28. } else { 40. }, 48., t.text)
                        .font_family(SERIF)
                        .truncate()
                        .w_full()
                        .child(heading.to_string()),
                )
                .child(
                    type_line(14., 20., t.secondary)
                        .mt(px(8.))
                        .child("Choose a trending track on Home or press Ctrl+K to search."),
                );
        };

        let is_room = s.channel == Channel::Room;
        let pos = s
            .tracks
            .iter()
            .position(|tr| tr.video_id == record.video_id)
            .map(|i| i + 1)
            .unwrap_or(1);
        let list_len = s.tracks.len().max(1);
        let saved = self.is_saved(&record.video_id);
        let mut actions = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .mt(px(if compact || side < 248. { 8. } else { 16. }));
        for (id, label, symbol, action, selected, width) in [
            (
                "album",
                if s.playing { "Pause" } else { "Play" },
                if s.playing { Icon::Pause } else { Icon::Play },
                StageAction::PlayCurrent,
                false,
                112.,
            ),
            (
                "shuffle",
                "Shuffle",
                Icon::Shuffle,
                StageAction::Shuffle,
                s.shuffled,
                108.,
            ),
            (
                "save",
                if saved { "Saved" } else { "Save track" },
                if saved { Icon::Saved } else { Icon::Heart },
                StageAction::Save(record.clone()),
                saved,
                128.,
            ),
            (
                "add",
                "Add to queue",
                Icon::Add,
                StageAction::Add,
                false,
                140.,
            ),
        ] {
            let primary = id == "album";
            let with_text = available >= 580.
                || (primary && available >= 284.)
                || (id == "save" && available >= 410.);
            let kind = if primary {
                Kind::Cream
            } else if selected {
                Kind::Selected
            } else {
                Kind::Plain
            };
            let mut b = button(id, label, symbol, kind, window, cx)
                .h(px(40.))
                .w(px(if with_text { width } else { 40. }))
                .gap(px(8.))
                .aria_selected(selected)
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(action.clone())));
            if with_text {
                b = b.child(
                    type_line(13., 20., if primary { t.surface } else { t.accent_primary })
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                );
            }
            if primary {
                b = b.rounded(px(20.)).shadow(t.halo(s.accent));
            } else {
                b = b
                    .rounded(px(20.))
                    .border_1()
                    .border_color(t.white.opacity(LIP))
                    .bg(if selected {
                        t.accent_primary.opacity(HOVER)
                    } else {
                        t.text.opacity(DIVIDER)
                    })
                    .hover(move |s| s.bg(t.text.opacity(LIP)));
            }
            actions = actions.child(b);
        }

        if is_room {
            let expand = button(
                "hero-expand",
                "Full screen",
                Icon::Expand,
                Kind::Plain,
                window,
                cx,
            )
            .size(px(40.))
            .rounded(px(20.))
            .border_1()
            .border_color(t.white.opacity(LIP))
            .bg(t.text.opacity(DIVIDER))
            .hover(move |s| s.bg(t.text.opacity(LIP)))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(StageAction::OpenFullscreen)));
            actions = actions.child(expand);
        }

        let badge = if s.stream_loading {
            "BUFFERING".to_string()
        } else if !s.format_label.is_empty() {
            s.format_label.clone()
        } else if tiny {
            "STREAM".to_string()
        } else {
            "READY".to_string()
        };

        let meta_left = if is_room {
            if s.playing {
                "NOW PLAYING".to_string()
            } else {
                "PAUSED".to_string()
            }
        } else {
            format!("TRACK {pos:02} / {list_len:02}")
        };

        let mut text = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .items_start()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .mb(px(if compact { 4. } else { 8. }))
                    .child(type_line(12., 16., t.text).font(numbers()).child(meta_left))
                    .child(div().w(px(1.)).h(px(12.)).bg(t.white.opacity(0.32)))
                    .child(
                        type_line(11., 16., t.text)
                            .font(numbers())
                            .border_1()
                            .border_color(t.white.opacity(0.22))
                            .rounded(px(12.))
                            .bg(t.white.opacity(0.09))
                            .px(px(8.))
                            .h(px(24.))
                            .flex()
                            .items_center()
                            .child(badge),
                    ),
            )
            .child(
                type_line(
                    if tiny {
                        28.
                    } else if compact {
                        36.
                    } else {
                        48.
                    },
                    if compact { 44. } else { 56. },
                    t.text,
                )
                .font_family(SERIF)
                .truncate()
                .w_full()
                .child(record.title.clone()),
            )
            .child(
                type_line(
                    if compact { 16. } else { 20. },
                    if compact { 20. } else { 28. },
                    t.secondary,
                )
                .font_weight(FontWeight::SEMIBOLD)
                .truncate()
                .w_full()
                .child(record.artist.clone()),
            );
        if !record.album.is_empty() {
            text = text.child(
                type_line(13., 20., t.secondary)
                    .mt(px(4.))
                    .truncate()
                    .w_full()
                    .child(record.album.clone()),
            );
        }
        if let Some(err) = &s.stream_error {
            text = text.child(
                type_line(12., 16., rgb(0xFF9E8A).into())
                    .mt(px(6.))
                    .truncate()
                    .w_full()
                    .child(format!("Playback error: {err}")),
            );
        }
        text.child(actions)
    }

    fn tracks(&self, width: f32, height: f32, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        let scene = &self.scene;
        let is_room = scene.channel == Channel::Room;
        let order = scene.tracks.clone();
        let total = order.iter().map(|tr| tr.duration).sum::<f32>();
        let covers = self.covers.clone();
        let owner = cx.weak_entity();
        let meter = self.meter.clone();
        let current_id = scene.current.as_ref().map(|tr| tr.video_id.clone());
        let playing = scene.playing;
        let drawer = scene.drawer;
        let saved_ids: std::collections::HashSet<String> =
            scene.saved.iter().map(|tr| tr.video_id.clone()).collect();
        let list_title = if is_room {
            "Up next".to_string()
        } else {
            scene.channel.name()
        };

        let mut head = div()
            .w_full()
            .flex()
            .items_center()
            .h(px(68.))
            .flex_shrink_0()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(0.))
                    .child(
                        type_line(24., 30., t.text)
                            .font_family(SERIF)
                            .truncate()
                            .child(list_title),
                    )
                    .child(type_line(12., 16., t.secondary).truncate().child(
                        if is_room && !scene.queue_label.is_empty() {
                            scene.queue_label.clone()
                        } else if total > 0. {
                            format!("{} tracks · {} min", order.len(), (total / 60.).round())
                        } else {
                            format!("{} tracks", order.len())
                        },
                    )),
            )
            .child(div().flex_1().h(px(1.)).bg(t.text.opacity(LIP)));

        if is_room && scene.current.is_some() {
            let auto_on = scene.autoplay_radio;
            head = head
                .child(
                    div()
                        .id("room-autoplay")
                        .role(Role::Button)
                        .aria_label("Toggle autoplay radio")
                        .aria_selected(auto_on)
                        .h(px(30.))
                        .px(px(12.))
                        .rounded(px(15.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .cursor_pointer()
                        .border_1()
                        .border_color(if auto_on {
                            t.accent_primary.opacity(0.4)
                        } else {
                            t.white.opacity(LIP)
                        })
                        .bg(if auto_on {
                            t.accent_primary.opacity(0.14)
                        } else {
                            t.text.opacity(DIVIDER)
                        })
                        .hover(move |s| s.bg(t.text.opacity(LIP)))
                        .child(
                            type_line(
                                12.,
                                16.,
                                if auto_on {
                                    t.accent_primary
                                } else {
                                    t.secondary
                                },
                            )
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(if auto_on {
                                "Autoplay on"
                            } else {
                                "Autoplay off"
                            }),
                        )
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(StageAction::ToggleAutoplay))),
                )
                .child(
                    button(
                        "room-refresh",
                        "Refresh recommendations",
                        Icon::Refresh,
                        Kind::Plain,
                        w,
                        cx,
                    )
                    .size(px(30.))
                    .rounded(px(15.))
                    .border_1()
                    .border_color(t.white.opacity(LIP))
                    .bg(t.text.opacity(DIVIDER))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(StageAction::RefreshRadio))),
                );
        } else {
            head = head.child(div().mr(px(20.)).child(icon(Icon::Clock, t.secondary, 16.)));
        }

        if order.is_empty() {
            let msg = if scene.radio_loading || scene.loading_list {
                "Finding matching recommendations…"
            } else if let Some(err) = &scene.list_error {
                err.as_str()
            } else if is_room {
                "Queue is empty. Play a song from Home or Ctrl+K to build tailored recommendations."
            } else {
                "No tracks yet. Press Ctrl+K to search music."
            };
            return div().flex().flex_col().min_h(px(0.)).child(head).child(
                type_line(14., 20., t.secondary)
                    .mt(px(8.))
                    .child(msg.to_string()),
            );
        }

        let rows = uniform_list("tracklist", order.len(), move |range, _, _| {
            range
                .map(|i| {
                    let record = order[i].clone();
                    let active =
                        !is_room && current_id.as_deref() == Some(record.video_id.as_str());
                    let saved = saved_ids.contains(&record.video_id);
                    let save_owner = owner.clone();
                    let play_owner = owner.clone();
                    let save_track = record.clone();
                    let play_track = record.clone();
                    let mut number = div()
                        .relative()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(28.))
                        .h(px(20.))
                        .flex_shrink_0();
                    if active && playing {
                        number = number
                            .child(meter.clone().cached(StyleRefinement::default().size_full()));
                    } else {
                        number = number
                            .child(
                                type_line(12., 16., if active { t.text } else { t.secondary })
                                    .font(numbers())
                                    .group_hover("track", |s| s.opacity(0.))
                                    .child(format!("{:02}", i + 1)),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .opacity(0.)
                                    .group_hover("track", |s| s.opacity(1.))
                                    .child(icon(Icon::Play, t.text, 16.)),
                            );
                    }
                    let heart = div()
                        .id(("favorite", i))
                        .role(Role::Button)
                        .aria_label(if saved {
                            "Remove from Saved"
                        } else {
                            "Save track"
                        })
                        .aria_selected(saved)
                        .size(px(36.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(8.))
                        .border_2()
                        .border_color(t.text.opacity(0.))
                        .focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .opacity(if saved { 1. } else { 0. })
                        .group_hover("track", |s| s.opacity(1.))
                        .hover(move |s| s.bg(t.text.opacity(CONTROL)))
                        .active(move |s| s.bg(t.surface))
                        .focus_visible(move |s| s.opacity(1.).border_color(t.accent_primary))
                        .child(icon(
                            if saved { Icon::Saved } else { Icon::Heart },
                            t.accent_primary,
                            16.,
                        ))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let tr = save_track.clone();
                            let _ = save_owner.update(cx, |_, cx| cx.emit(StageAction::Save(tr)));
                        });
                    let mut row = div()
                        .id(("track", i))
                        .group("track")
                        .role(Role::Button)
                        .aria_label(record.title.clone())
                        .aria_selected(active)
                        .w_full()
                        .h(px(if drawer { 48. } else { 52. }))
                        .flex()
                        .items_center()
                        .px(px(8.))
                        .gap(px(12.))
                        .relative()
                        .rounded(px(26.))
                        .overflow_hidden()
                        .border_1()
                        .border_color(t.white.opacity(if active { 0.18 } else { 0. }))
                        .bg(t.white.opacity(if active { 0.095 } else { 0. }))
                        .cursor_pointer()
                        .hover(move |s| s.bg(t.text.opacity(if active { 0.15 } else { DIVIDER })))
                        .active(move |s| s.bg(t.text.opacity(HOVER)))
                        .child(number)
                        .child(thumb(&covers, &record.thumbnail_url, 36., 4., t))
                        .child(track_text(
                            &record,
                            if active { t.accent_primary } else { t.text },
                            t,
                        ));
                    if active {
                        row = row.child(t.sheen(25.)).child(
                            div()
                                .absolute()
                                .top_0()
                                .left(px(24.))
                                .right(px(24.))
                                .h(px(1.))
                                .bg(t.white.opacity(0.22)),
                        );
                    }
                    if width > 620. && !record.album.is_empty() {
                        row = row.child(
                            type_line(13., 20., t.secondary)
                                .w(px(width * 0.26))
                                .truncate()
                                .child(record.album.clone()),
                        );
                    }
                    let dur_label = if record.duration > 0. {
                        timestamp(record.duration, false)
                    } else {
                        "—".into()
                    };
                    let handle = owner.clone();
                    let actions = if is_room {
                        queue_actions(i, order.len(), t, move |action, cx| {
                            let _ = handle
                                .update(cx, |_, cx| cx.emit(StageAction::EditQueue(i, action)));
                        })
                    } else {
                        song_actions(t, move |next, _, cx| {
                            let _ = handle.update(cx, |_, cx| {
                                cx.emit(StageAction::QueueAdd(record.clone(), next))
                            });
                        })
                    };
                    row.child(actions)
                        .child(heart)
                        .child(
                            type_line(12., 16., t.secondary)
                                .font(numbers())
                                .w(px(44.))
                                .pr(px(4.))
                                .text_right()
                                .child(dur_label),
                        )
                        .on_click(move |_, _, cx| {
                            let _ = play_owner.update(cx, |_, cx| {
                                if is_room {
                                    cx.emit(StageAction::PlayFromQueue(i))
                                } else {
                                    cx.emit(StageAction::Play(play_track.clone()))
                                }
                            });
                        })
                })
                .collect::<Vec<_>>()
        })
        .track_scroll(&self.scroll)
        .w_full()
        .h(px(if drawer {
            (height / 48.).floor().max(0.) * 48.
        } else {
            height.max(0.)
        }))
        .pb(px(if drawer { 0. } else { 60. }));
        div()
            .flex()
            .flex_col()
            .min_h(px(0.))
            .child(head)
            .child(rows)
            .child(smooth_scroll(
                "track-wheel",
                self.scroll.0.borrow().base_handle.clone(),
                w,
                cx,
            ))
    }

    fn enqueue_buttons(&self, track: &Track, t: Theme, cx: &Context<Self>) -> Div {
        let owner = cx.weak_entity();
        let track = track.clone();
        song_actions(t, move |next, _, cx| {
            let _ = owner.update(cx, |_, cx| {
                cx.emit(StageAction::QueueAdd(track.clone(), next))
            });
        })
    }

    fn browse_feed(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = cx.theme();
        let channel = self.scene.channel.clone();
        let home = channel == Channel::Home;
        let mut view = div()
            .id(SharedString::from(format!("browse-{}", channel.name())))
            .size_full()
            .track_scroll(&self.feed)
            .overflow_y_scroll();
        let title = (width * 0.025).clamp(24., 34.);
        let heading = (width * 0.021).clamp(21., 29.);
        let gap = (width * 0.021).clamp(14., 32.);
        let cols = if width >= 945. {
            6
        } else if width >= 760. {
            5
        } else if width >= 580. {
            4
        } else {
            3
        };
        let side = ((width - gap * (cols - 1) as f32) / cols as f32).floor();
        let label = (width * 0.014).clamp(14., 18.);
        let album_h = if home {
            (side * 0.85).min((height * 0.25).max(105.))
        } else {
            side
        };
        let mut head = div().flex().items_center().justify_between().mb(px(12.));
        if !home {
            head = head.child(
                type_line(title, title + 10., t.text)
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .child(channel.name()),
            );
        }
        if matches!(channel, Channel::Library | Channel::Playlist(_)) {
            let library = channel == Channel::Library;
            let label = if library {
                "Create playlist"
            } else {
                "Add songs"
            };
            head = head.child(
                button("edit-playlist", label, Icon::Plus, Kind::Cream, window, cx)
                    .h(px(36.))
                    .w(px(if library { 158. } else { 130. }))
                    .gap(px(6.))
                    .bg(pastel(self.scene.accent))
                    .child(
                        type_line(14., 20., t.surface)
                            .font_weight(FontWeight::BOLD)
                            .child(label),
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(if library {
                            StageAction::NewPlaylist
                        } else {
                            StageAction::AddSongs
                        })
                    })),
            );
            if !library {
                head = head.child(
                    button(
                        "delete-playlist",
                        "Delete playlist",
                        Icon::Trash,
                        Kind::Plain,
                        window,
                        cx,
                    )
                    .ml(px(8.))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(StageAction::DeletePlaylist))),
                );
            }
        } else if self.scene.home_offline && channel != Channel::Saved {
            head = head.child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        type_line(13., 18., t.secondary).child(if self.scene.home_loading {
                            "Reconnecting…"
                        } else {
                            "Offline"
                        }),
                    )
                    .child(
                        button(
                            "retry-home",
                            "Refresh music",
                            Icon::Refresh,
                            Kind::Plain,
                            window,
                            cx,
                        )
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(StageAction::Retry))),
                    ),
            );
        }
        if !home || self.scene.home_offline {
            view = view.child(head);
        }
        let mut displayed = std::collections::HashSet::new();
        if home {
            let hero_h = (width * 0.23).min(height * 0.44).clamp(182., 362.);
            view = view.child(self.hero_carousel(width, hero_h, window, cx));
            let quick = if !self.scene.recent.is_empty() {
                Some(("Jump back in", &self.scene.recent))
            } else {
                self.scene
                    .shelves
                    .iter()
                    .find(|s| !s.tracks.is_empty() && crate::innertube::is_trending(&s.title))
                    .map(|s| ("Quick picks", &s.tracks))
            };
            if let Some((name, tracks)) = quick {
                let n = if width < 640. {
                    2
                } else if width < 900. {
                    3
                } else {
                    4
                };
                let h = (width * 0.048).clamp(46., 62.);
                let mut row = div().flex().gap(px(gap * 0.6));
                let mut shown: std::collections::HashSet<_> = self
                    .scene
                    .trending
                    .iter()
                    .map(|t| crate::innertube::home_title(&t.title))
                    .collect();
                let picks = tracks.iter().filter(|t| {
                    !self.scene.recent.is_empty()
                        || shown.insert(crate::innertube::home_title(&t.title))
                });
                for (i, track) in picks.take(n).enumerate() {
                    displayed.insert(crate::innertube::home_title(&track.title));
                    let (v, state) = lift(("quick-hover", i), window, cx);
                    let play = track.clone();
                    row = row.child(
                        div()
                            .id(("quick", i))
                            .role(Role::Button)
                            .aria_label(track.title.clone())
                            .focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .w(px((width - gap * 0.6 * (n - 1) as f32) / n as f32))
                            .h(px(h))
                            .rounded(px(8.))
                            .gap(px(10.))
                            .pl(px(4.))
                            .pr(px(12.))
                            .bg(t.white.opacity(0.09 + 0.08 * v))
                            .on_hover(hover(state))
                            .border_1()
                            .border_color(t.white.opacity(0.))
                            .focus_visible(move |s| s.border_color(t.accent_primary))
                            .active(move |s| s.bg(t.white.opacity(0.18)))
                            .child(thumb(&self.covers, &track.thumbnail_url, h - 8., 5., t))
                            .child(
                                type_line(label - 0.5, 22., t.text)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .child(track.title.clone()),
                            )
                            .child(self.enqueue_buttons(track, t, cx))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(StageAction::Play(play.clone()))
                            })),
                    );
                }
                view = view.child(section(name, heading, t)).child(row);
            }
        }
        let mut groups: Vec<(String, Vec<Tile>)> = vec![];
        let shelves = &self.scene.shelves;
        let saved = || {
            self.scene
                .saved
                .iter()
                .cloned()
                .map(Tile::Song)
                .collect::<Vec<_>>()
        };
        if home {
            let mut add_songs = |name: &str, tracks: &[Track]| {
                let mut artists = std::collections::HashSet::new();
                let songs = tracks
                    .iter()
                    .take(16)
                    .filter(|t| {
                        !name.to_lowercase().starts_with("new music")
                            || (!t.title.to_lowercase().contains("backing track")
                                && artists.insert(&t.artist))
                    })
                    .filter(|t| displayed.insert(crate::innertube::home_title(&t.title)))
                    .take(cols)
                    .cloned()
                    .map(Tile::Song)
                    .collect::<Vec<_>>();
                if !songs.is_empty() {
                    groups.push((name.into(), songs));
                }
            };
            add_songs("Made for you", &self.scene.personal);
            for prefix in ["new music", "trending"] {
                if let Some(shelf) = shelves
                    .iter()
                    .find(|s| !s.tracks.is_empty() && s.title.to_lowercase().starts_with(prefix))
                {
                    add_songs(&shelf.title, &shelf.tracks);
                }
            }
        }
        let song_rows = groups.len();
        match channel {
            Channel::Saved => groups.push((String::new(), saved())),
            Channel::Library => {
                if !self.scene.playlists.is_empty() {
                    view = view.child(section("Playlists", heading, t));
                    for (i, list) in self.scene.playlists.iter().enumerate() {
                        let name = list.name.clone();
                        view = view.child(
                            div()
                                .id(("personal", i))
                                .role(Role::Button)
                                .aria_label(name.clone())
                                .focusable()
                                .tab_stop(true)
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .h(px(56.))
                                .px(px(12.))
                                .mb(px(4.))
                                .rounded(px(10.))
                                .bg(t.white.opacity(0.055))
                                .hover(move |s| s.bg(t.white.opacity(0.12)))
                                .focus_visible(move |s| s.bg(t.white.opacity(0.16)))
                                .child(icon(Icon::Queue, t.text, 20.))
                                .child(
                                    type_line(16., 22., t.text)
                                        .flex_1()
                                        .truncate()
                                        .child(name.clone()),
                                )
                                .child(
                                    type_line(13., 18., t.secondary)
                                        .child(format!("{} tracks", list.tracks.len())),
                                )
                                .child(icon(Icon::NextPage, t.secondary, 18.))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(StageAction::OpenPlaylist(name.clone()))
                                })),
                        );
                    }
                }
                groups.push(("Liked songs".into(), saved()));
            }
            Channel::Playlist(ref name) => {
                if let Some(list) = self.scene.playlists.iter().find(|list| list.name == *name) {
                    groups.push((
                        String::new(),
                        list.tracks.iter().cloned().map(Tile::Song).collect(),
                    ));
                }
            }
            Channel::Albums | Channel::Artists => {
                let kind = if channel == Channel::Artists {
                    "Artist"
                } else {
                    "Album"
                };
                groups.push((
                    String::new(),
                    shelves
                        .iter()
                        .flat_map(|s| &s.cards)
                        .filter(|c| c.kind == kind)
                        .cloned()
                        .map(Tile::Card)
                        .collect(),
                ));
            }
            _ => {
                for shelf in shelves {
                    let artist = shelf.cards.first().is_some_and(|c| c.kind == "Artist");
                    if home
                        && (!shelf.cards.is_empty()
                            && !artist
                            && !shelf.cards.iter().any(|c| c.kind == "Album")
                            || !shelf.tracks.is_empty())
                    {
                        continue;
                    }
                    let tiles = shelf
                        .cards
                        .iter()
                        .cloned()
                        .map(Tile::Card)
                        .chain(shelf.tracks.iter().cloned().map(Tile::Song));
                    groups.push((
                        shelf.title.clone(),
                        tiles.take(if home { cols } else { usize::MAX }).collect(),
                    ));
                }
                if home {
                    groups[song_rows..].sort_by_key(|(_, tiles)| match tiles.first() {
                        Some(Tile::Card(c)) if c.kind == "Album" => 0,
                        Some(Tile::Card(_)) => 1,
                        _ => 2,
                    });
                }
            }
        }
        if groups.iter().all(|(_, items)| items.is_empty()) && !home {
            view = view.child(type_line(16., 24., t.secondary).mt(px(18.)).child(
                if matches!(channel, Channel::Playlist(_)) {
                    "This playlist is empty. Choose Add songs to search the library."
                } else if channel == Channel::Library && self.scene.playlists.is_empty() {
                    "Create a playlist or like a song to start your library."
                } else if matches!(channel, Channel::Saved | Channel::Library) {
                    "Like a song to save it here."
                } else if self.scene.home_loading {
                    "Loading music…"
                } else {
                    "No results available."
                },
            ));
        }
        for (gi, (name, tiles)) in groups.into_iter().enumerate() {
            if tiles.is_empty() {
                continue;
            }
            if home && gi == 1 {
                view = view.child(div().h(px(24.)));
            }
            if !name.is_empty() {
                view = view.child(section(&name, heading, t));
            }
            for (row_index, chunk) in tiles.chunks(cols).enumerate() {
                let mut row = div()
                    .flex()
                    .gap(px(gap))
                    .mb(px(if home { 4. } else { 16. }));
                for (i, tile) in chunk.iter().enumerate() {
                    let key = gi * 10000 + row_index * cols + i;
                    let (title, subtitle, url, action, artist) = match tile {
                        Tile::Song(tr) => (
                            &tr.title,
                            tr.artist.clone(),
                            &tr.thumbnail_url,
                            StageAction::Play(tr.clone()),
                            false,
                        ),
                        Tile::Card(c) => (
                            &c.title,
                            c.subtitle
                                .split('•')
                                .next_back()
                                .unwrap_or_default()
                                .trim()
                                .to_string(),
                            &c.thumbnail_url,
                            StageAction::OpenCard(c.clone()),
                            c.kind == "Artist",
                        ),
                    };
                    let (v, state) = lift(("cover-hover", key), window, cx);
                    let h = if artist {
                        (side * 0.68).min(156.)
                    } else {
                        album_h
                    };
                    let w = if artist { h } else { side };
                    let radius = if artist { h / 2. } else { 9. };
                    let mut art = div()
                        .relative()
                        .w(px(w))
                        .h(px(h))
                        .rounded(px(radius))
                        .overflow_hidden()
                        .bg(t.surface);
                    if let Some(image) = self.covers.get(url) {
                        art = art.child(
                            img(image.clone())
                                .size_full()
                                .object_fit(ObjectFit::Cover)
                                .rounded(px(radius)),
                        );
                    } else {
                        art = art.flex().items_center().justify_center().child(icon(
                            if artist { Icon::Artist } else { Icon::Room },
                            t.muted.opacity(0.45),
                            28.,
                        ));
                    }
                    art = art
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .rounded(px(radius))
                                .bg(t.white.opacity(0.08 * v)),
                        )
                        .child(
                            div()
                                .absolute()
                                .bottom(px(6. + 4. * v))
                                .right(px(10.))
                                .opacity(v)
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(36.))
                                .rounded(px(18.))
                                .bg(pastel(self.scene.accent))
                                .child(icon(
                                    if matches!(tile, Tile::Song(_)) {
                                        Icon::Play
                                    } else {
                                        Icon::NextPage
                                    },
                                    t.surface,
                                    18.,
                                )),
                        );
                    if matches!(channel, Channel::Playlist(_))
                        && let Tile::Song(track) = tile
                    {
                        let id = track.video_id.clone();
                        art = art.child(
                            div()
                                .id(("remove-song", key))
                                .role(Role::Button)
                                .aria_label("Remove song")
                                .absolute()
                                .right(px(6.))
                                .top(px(6.))
                                .size(px(28.))
                                .rounded(px(14.))
                                .bg(t.black.opacity(0.7))
                                .flex()
                                .items_center()
                                .justify_center()
                                .focusable()
                                .tab_stop(true)
                                .hover(move |s| s.bg(t.close_hover))
                                .child(icon(Icon::Close, t.white, 16.))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.stop_propagation();
                                    cx.emit(StageAction::RemoveSong(id.clone()));
                                })),
                        );
                    }
                    if let Tile::Song(song) = tile {
                        art = art.child(
                            self.enqueue_buttons(song, t, cx)
                                .absolute()
                                .top(px(6.))
                                .left(px(6.))
                                .rounded(px(16.))
                                .bg(t.black.opacity(0.78))
                                .opacity(v),
                        );
                    }
                    let mut tile = div()
                        .id(("tile", key))
                        .role(Role::Button)
                        .aria_label(title.clone())
                        .focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .w(px(side))
                        .min_w(px(0.))
                        .flex_shrink_0()
                        .on_hover(hover(state))
                        .focus_visible(move |s| s.bg(t.white.opacity(0.14)))
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(action.clone())));
                    if artist {
                        tile = tile.items_center().text_center();
                    }
                    tile = tile.child(art).child(
                        type_line(label, label + 6., t.text)
                            .font_weight(FontWeight::SEMIBOLD)
                            .mt(px(5.))
                            .w_full()
                            .truncate()
                            .child(title.clone()),
                    );
                    if !artist && !subtitle.is_empty() {
                        tile = tile.child(
                            type_line(label - 1., label + 4., t.secondary)
                                .truncate()
                                .w_full()
                                .child(subtitle),
                        );
                    }
                    row = row.child(tile);
                }
                view = view.child(row);
            }
        }
        view.child(div().h(px(24.)))
    }
}

impl Render for Stage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let [alpha] = motion(&mut self.art, window, cx);
        let size = window.viewport_size();
        let vw = f32::from(size.width);
        let rail = rail_width(vw, if self.scene.expanded { 1. } else { 0. });
        let panel = if self.scene.drawer { DRAWER + 8. } else { 0. };
        let pad = inset(vw);
        let width = vw - rail - panel - 2. * pad;
        let h = f32::from(size.height) - TOP - DOCK_LANE - 4.;
        let mut content = div()
            .absolute()
            .top(px(4.))
            .left(px(pad))
            .right(px(pad + panel))
            .bottom(px(DOCK_LANE));
        if !matches!(
            self.scene.channel,
            Channel::Room | Channel::Collection { .. }
        ) {
            content = content
                .child(self.browse_feed(width, h, window, cx))
                .child(smooth_scroll(
                    SharedString::from(format!("wheel-{:?}", self.scene.channel)),
                    self.feed.clone(),
                    window,
                    cx,
                ));
        } else {
            let side: f32 = if width < 540. {
                144.
            } else if width < 720. || h < 516. {
                184.
            } else if h < 600. {
                220.
            } else {
                248.
            };
            let gap = if width < 720. { 24. } else { 32. };
            let hero_h = side.max(168.);
            content = content
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(gap))
                        .w_full()
                        .h(px(hero_h))
                        .flex_shrink_0()
                        .child(self.sleeve(side, alpha, t))
                        .child(self.hero(side, width - side - gap, window, cx)),
                )
                .child(self.tracks(width, h - hero_h - 68., window, cx));
        }
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .child(content)
    }
}
