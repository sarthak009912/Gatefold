use crate::{
    atmosphere::{Atmosphere, decode_bgra, dominant_accent, reflect, render_image},
    audio::AudioEngine,
    controls::*,
    innertube,
    model::*,
    scrubber::*,
    search::{Filter, Hit},
    stage::*,
    theme::*,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    base::input::{Input, InputEvent, InputState},
    *,
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Condvar, Mutex, atomic::Ordering, mpsc},
    time::{Duration, Instant},
};

const FULLSCREEN_MS: u64 = 360;
const PAGE_MS: u64 = 220;
const HERO_ROTATE: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, PartialEq)]
enum Panel {
    Queue,
    Lyrics,
}

#[derive(Clone, Copy, PartialEq)]
enum FsPane {
    Lyrics,
    Queue,
    Settings,
}

#[derive(Clone, Copy, PartialEq)]
enum Popup {
    Playlist,
    DeletePlaylist,
    Settings,
}

#[derive(Clone)]
struct Lighting {
    glow: Arc<RenderImage>,
    frost: Arc<RenderImage>,
    accent: Hsla,
}
type DecodedArt = (String, Option<(Arc<RenderImage>, Lighting)>);

struct ArtLoader {
    queue: Arc<(Mutex<(VecDeque<(String, bool)>, HashSet<String>)>, Condvar)>,
    rx: mpsc::Receiver<DecodedArt>,
}

impl ArtLoader {
    fn new() -> Self {
        let queue = Arc::new((
            Mutex::new((VecDeque::<(String, bool)>::new(), HashSet::<String>::new())),
            Condvar::new(),
        ));
        let (tx, rx) = mpsc::channel();
        for i in 0..6 {
            let q = queue.clone();
            let tx = tx.clone();
            let _ = std::thread::Builder::new()
                .name(format!("gatefold-art-{i}"))
                .spawn(move || {
                    loop {
                        let url = {
                            let (lock, cv) = &*q;
                            let mut g = lock.lock().unwrap();
                            while g.0.is_empty() {
                                g = cv.wait(g).unwrap();
                            }
                            g.0.pop_front()
                        };
                        if let Some((url, priority)) = url {
                            let fetch = |url: &str| {
                                innertube::fetch_art_bytes(url)
                                    .ok()
                                    .and_then(|bytes| decode_bgra(&bytes))
                            };
                            let decoded = if priority {
                                innertube::fetch_priority_art(&url)
                                    .ok()
                                    .and_then(|(bytes, source)| {
                                        decode_bgra(&bytes)
                                            .filter(|img| source == url || img.width() >= 640)
                                    })
                                    .or_else(|| fetch(&url))
                            } else {
                                fetch(&url)
                            }
                            .map(|bgra| {
                                let accent = dominant_accent(&bgra);
                                let glow = render_image(reflect(&bgra, accent));
                                {
                                    let frost = crate::atmosphere::frost(&bgra);
                                    (
                                        render_image(bgra),
                                        Lighting {
                                            glow,
                                            frost,
                                            accent,
                                        },
                                    )
                                }
                            });
                            q.0.lock().unwrap().1.remove(&url);
                            if tx.send((url, decoded)).is_err() {
                                break;
                            }
                        }
                    }
                });
        }
        Self { queue, rx }
    }

    fn request(&self, url: &str, high_priority: bool) {
        let (lock, cv) = &*self.queue;
        let mut g = lock.lock().unwrap();
        if !g.1.insert(url.to_string()) {
            return;
        }
        if high_priority {
            g.0.push_front((url.to_string(), true));
        } else {
            g.0.push_back((url.to_string(), false));
        }
        cv.notify_one();
    }

    fn drain(&self) -> Vec<DecodedArt> {
        let mut out = Vec::new();
        while let Ok(item) = self.rx.try_recv() {
            out.push(item);
        }
        out
    }
}

struct Overlay<T> {
    content: Option<T>,
    visible: bool,
    progress: TransitionState,
    trigger: Option<FocusHandle>,
}

impl<T: Copy + PartialEq> Overlay<T> {
    fn new() -> Self {
        Self {
            content: None,
            visible: false,
            progress: TransitionState::new([0.]),
            trigger: None,
        }
    }
    fn showing(&self, value: T) -> bool {
        self.visible && self.content == Some(value)
    }
    fn open(&mut self, value: T, w: &Window, cx: &App, ms: u64) {
        self.trigger = w.focused(cx);
        self.content = Some(value);
        self.visible = true;
        self.progress.aim([1.], Instant::now(), ms);
    }
    fn close(&mut self, w: &mut Window, cx: &mut App, ms: u64) {
        self.visible = false;
        self.progress.aim([0.], Instant::now(), ms);
        if let Some(trigger) = self.trigger.take() {
            trigger.focus(w, cx);
        }
    }
    fn sample(&mut self, w: &mut Window, cx: &App) -> Option<(T, f32)> {
        let value = motion(&mut self.progress, w, cx)[0];
        if !self.visible && value <= 0. {
            self.content = None;
        }
        self.content.map(|c| (c, value))
    }
}

pub struct Shell {
    focus: FocusHandle,
    width: TransitionState,
    rail_marker: TransitionState,
    page_enter: TransitionState,
    logo: Arc<Image>,
    fullscreen_open: bool,
    fullscreen_progress: TransitionState,
    fs_pane: Option<FsPane>,
    hero_last_tick: Instant,
    scene: StageState,
    settings: AppSettings,
    session: Channel,
    session_tracks: Vec<Track>,
    playlist_name: Entity<InputState>,
    pending_song: Option<Track>,
    add_target: Option<usize>,
    playlist_error: Option<&'static str>,
    back: Vec<Channel>,
    forward: Vec<Channel>,
    listening: Listening,
    listen_ms: u64,
    related: Vec<Track>,
    queue: Queue,
    queue_scroll: UniformListScrollHandle,
    fs_queue_scroll: UniformListScrollHandle,
    repeat: Repeat,
    panel: Overlay<Panel>,
    popup: Overlay<Popup>,
    input: Entity<InputState>,
    search_active: bool,
    search_results: Vec<Hit>,
    search_filter: Filter,
    search_loading: bool,
    search_cache: crate::search::SearchCache,
    search_error: bool,
    search_scroll: ScrollHandle,
    search_seq: u64,
    radio_seq: u64,
    result: usize,
    volume: u8,
    muted: bool,
    adjusting_volume: bool,
    audio: AudioEngine,
    loaded_video_id: Option<String>,
    art_loader: Arc<ArtLoader>,
    covers: HashMap<String, Arc<RenderImage>>,
    cover_in_flight: HashSet<String>,
    glows: HashMap<String, Lighting>,
    lyrics_track_id: Option<String>,
    lyrics_text: Option<crate::lyrics::Lyrics>,
    lyric_scroll: crate::lyrics::LyricScroll,
    pane_width: TransitionState,
    retained_pane: FsPane,
    lyrics_loading: bool,
    atmosphere: Entity<Atmosphere>,
    stage: Entity<Stage>,
    scrubber: Entity<PlaybackScrubber>,
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let initial_volume = 70u8;
        let audio = AudioEngine::new(initial_volume as f32 / 100.);
        let stage = cx.new(Stage::new);
        let scrubber = cx.new(|_| PlaybackScrubber::new(audio.state.clone()));
        let input = cx.new(|cx| InputState::new(window, cx));

        let playlist_name = cx.new(|cx| InputState::new(window, cx).placeholder("Playlist name"));
        let art_loader = Arc::new(ArtLoader::new());
        let settings = load_settings();
        let saved = load_saved();
        let mut scene = StageState::default();
        scene.channel = Channel::Home;
        scene.saved = saved;
        scene.playlists = load_playlists();
        scene.autoplay_radio = settings.autoplay_radio;

        let listening = Listening::load();
        scene.personal = listening.picks();
        for track in &listening.plays {
            if !scene.recent.iter().any(|t| t.video_id == track.video_id) {
                scene.recent.push(track.clone());
            }
            if scene.recent.len() == 4 {
                break;
            }
        }
        let cached_home = innertube::load_cached_home();
        innertube::warm_connections();

        cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.schedule_search(cx);
            } else {
                cx.notify();
            }
        })
        .detach();

        cx.subscribe(
            &scrubber,
            |this, _, event: &ScrubberEvent, cx| match event {
                ScrubberEvent::Seek(pos) => {
                    this.audio.seek(*pos);
                    cx.notify();
                }
                ScrubberEvent::Finished => {
                    if let Some(cur) = this.scene.current.clone() {
                        if this.repeat == Repeat::One {
                            this.audio.load(
                                cur.video_id,
                                cur.duration,
                                this.settings.quality,
                                true,
                            );
                            this.sync_stage(cx);
                        } else if this.queue.upcoming.is_empty() && this.repeat == Repeat::Off {
                            this.scene.playing = false;
                            this.sync_stage(cx);
                        } else {
                            this.advance(true, cx);
                        }
                    }
                }
            },
        )
        .detach();

        cx.subscribe_in(&stage, window, |this, _, event: &StageAction, w, cx| {
            match event.clone() {
                StageAction::Save(track) => this.toggle_save(track, cx),
                StageAction::Play(track) => {
                    if let Channel::Playlist(name) = &this.scene.channel {
                        if let Some(list) = this.scene.playlists.iter().find(|l| l.name == *name) {
                            this.start_collection_track(
                                this.scene.channel.clone(),
                                list.tracks.clone(),
                                track,
                                cx,
                            );
                        }
                    } else if matches!(this.scene.channel, Channel::Collection { .. }) {
                        let order = this.scene.tracks.clone();
                        this.start_collection_track(this.scene.channel.clone(), order, track, cx);
                    } else {
                        // Home / Saved / Search tracks start a tailored radio session so
                        // Listening room always shows songs matched to what you're playing.
                        this.start_radio_track(track, cx);
                    }
                }
                StageAction::PlayFromQueue(index) => {
                    let cur = this.scene.current.clone();
                    if let Some(track) = this.queue.take(index, cur) {
                        this.load_and_play(track, false, cx);
                    }
                }
                StageAction::QueueAdd(track, next) => this.enqueue(track, next, w, cx),
                StageAction::EditQueue(i, action) => this.edit_queue(i, action, cx),
                StageAction::OpenCard(card) => {
                    this.open_card(card, cx);
                }
                StageAction::PlayCurrent => this.toggle(cx),
                StageAction::Shuffle => this.shuffle(cx),
                StageAction::Add => {
                    if let Some(cur) = this.scene.current.clone() {
                        this.queue.add(cur);
                        this.sync_room_tracks();
                        this.queue_scroll.scroll_to_item(
                            this.queue.upcoming.len().saturating_sub(1),
                            ScrollStrategy::Bottom,
                        );
                        this.panel.open(Panel::Queue, w, cx, RAIL_MS);
                        this.sync_stage(cx);
                    }
                }
                StageAction::RefreshRadio => {
                    if let Some(cur) = this.scene.current.clone() {
                        this.fetch_radio(&cur, true, cx);
                    }
                }
                StageAction::ToggleAutoplay => {
                    this.set_autoplay(!this.settings.autoplay_radio, cx);
                }
                StageAction::OpenFullscreen => {
                    this.set_fullscreen(true, w, cx);
                }
                StageAction::HeroStep(delta) => {
                    let len = this.scene.trending.len();
                    if len > 0 {
                        let next = (this.scene.hero_index as isize + delta).rem_euclid(len as isize)
                            as usize;
                        this.set_hero_index(next, cx);
                    }
                }
                StageAction::HeroJump(i) => {
                    if i < this.scene.trending.len() {
                        this.set_hero_index(i, cx);
                    }
                }
                StageAction::Retry => this.refresh_home(cx),
                StageAction::NewPlaylist => this.open_playlist_menu(false, w, cx),
                StageAction::OpenPlaylist(name) => this.choose(Channel::Playlist(name), cx),
                StageAction::AddSongs => {
                    this.search(w, cx);
                    this.add_target = this
                        .scene
                        .playlists
                        .iter()
                        .position(|l| this.scene.channel == Channel::Playlist(l.name.clone()));
                    this.search_filter = Filter::Songs;
                    this.schedule_search(cx);
                }
                StageAction::DeletePlaylist => {
                    this.playlist_error = None;
                    this.popup.open(Popup::DeletePlaylist, w, cx, HOVER_MS);
                    cx.notify();
                }
                StageAction::RemoveSong(id) => {
                    let mut lists = this.scene.playlists.clone();
                    if let Some(list) = lists
                        .iter_mut()
                        .find(|l| this.scene.channel == Channel::Playlist(l.name.clone()))
                    {
                        list.tracks.retain(|t| t.video_id != id);
                        this.commit_playlists(lists, cx);
                    }
                }
            }
        })
        .detach();

        // Single lightweight poller keeps audio status, artwork, and trending hero rotation alive.
        let audio_state = audio.state.clone();
        let art_poller = art_loader.clone();
        cx.spawn(async move |weak, cx| {
            let mut next_refresh = Instant::now() + Duration::from_secs(30 * 60);
            let mut last_loading = false;
            let mut last_playing = false;
            let mut last_format = String::new();
            let mut last_error: Option<String> = None;
            let mut last_tick = Instant::now();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(24))
                    .await;
                let loading = audio_state.loading.load(Ordering::Acquire);
                let playing = audio_state.playing.load(Ordering::Acquire);
                let format = audio_state.format_label();
                let error = audio_state.error();
                let arrived = art_poller.drain();
                let ok = weak.update(cx, |this, cx| {
                    let mut dirty = false;
                    let delta = last_tick.elapsed().as_millis().min(250) as u64;
                    last_tick = Instant::now();
                    if playing && !loading && this.listen_ms < 15000 {
                        this.listen_ms += delta;
                        if this.listen_ms >= 15000
                            && let Some(track) = this.scene.current.clone()
                        {
                            this.record_listen(track, cx);
                        }
                    }
                    if !arrived.is_empty() {
                        for (url, decoded) in arrived {
                            this.cover_in_flight.remove(&url);
                            if let Some((cover, lighting)) = decoded {
                                this.covers.insert(url.clone(), cover);
                                this.glows.insert(url, lighting);
                            }
                        }
                        let covers = Arc::new(this.covers.clone());
                        this.stage.update(cx, |s, _| {
                            s.covers = covers;
                        });
                        dirty = true;
                    }

                    if loading != last_loading
                        || playing != last_playing
                        || format != last_format
                        || error != last_error
                    {
                        last_loading = loading;
                        last_playing = playing;
                        last_format = format.clone();
                        last_error = error.clone();
                        this.scene.stream_loading = loading;
                        this.scene.format_label = format;
                        this.scene.stream_error = error;
                        if !loading && this.loaded_video_id.is_some() {
                            this.scene.playing = playing;
                        }
                        dirty = true;
                    }

                    if this.scene.channel == Channel::Home
                        && !this.scene.home_loading
                        && Instant::now() >= next_refresh
                    {
                        next_refresh = Instant::now() + Duration::from_secs(30 * 60);
                        this.refresh_home(cx);
                    }
                    // Rotating the featured track never changes the listening queue.
                    if this.scene.channel == Channel::Home
                        && !this.fullscreen_open
                        && !this.popup.visible
                        && !this.search_active
                        && !cx.reduce_motion()
                        && this.scene.trending.len() > 1
                        && this.hero_last_tick.elapsed() >= HERO_ROTATE
                    {
                        let next = (this.scene.hero_index + 1) % this.scene.trending.len();
                        this.set_hero_index(next, cx);
                        dirty = false;
                    }

                    if (this.fullscreen_open && this.fs_pane == Some(FsPane::Lyrics)
                        || this.panel.showing(Panel::Lyrics))
                        && let Some(lines) = &this.lyrics_text
                    {
                        let active = lines.active(audio_state.pos_ms.load(Ordering::Acquire));
                        if this.lyric_scroll.active != active {
                            this.lyric_scroll.active = active;
                            cx.notify();
                        }
                    }
                    if dirty {
                        this.sync_stage(cx);
                    }
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();

        let mut shell = Self {
            focus,
            width: TransitionState::new([1.]),
            rail_marker: TransitionState::new([0.]),
            page_enter: TransitionState::new([1.]),
            logo: Arc::new(Image::from_bytes(
                ImageFormat::Png,
                include_bytes!("../assets/gatefold.png").to_vec(),
            )),
            fullscreen_open: false,
            fullscreen_progress: TransitionState::new([0.]),
            fs_pane: Some(FsPane::Lyrics),
            pane_width: TransitionState::new([1.]),
            retained_pane: FsPane::Lyrics,
            lyric_scroll: Default::default(),
            hero_last_tick: Instant::now(),
            scene,
            settings,
            session: Channel::Room,
            session_tracks: Vec::new(),
            playlist_name,
            pending_song: None,
            add_target: None,
            playlist_error: None,
            back: Vec::new(),
            forward: Vec::new(),
            listening,
            listen_ms: 0,
            related: vec![],
            queue: Queue::default(),
            queue_scroll: UniformListScrollHandle::new(),
            fs_queue_scroll: UniformListScrollHandle::new(),
            repeat: Repeat::Off,
            panel: Overlay::new(),
            popup: Overlay::new(),
            input,
            search_active: false,
            search_results: Vec::new(),
            search_filter: Filter::Songs,
            search_loading: false,
            search_cache: Default::default(),
            search_error: false,
            search_scroll: ScrollHandle::new(),
            search_seq: 0,
            radio_seq: 0,
            result: 0,
            volume: initial_volume,
            muted: false,
            adjusting_volume: false,
            audio,
            loaded_video_id: None,
            art_loader,
            covers: HashMap::new(),
            cover_in_flight: HashSet::new(),
            glows: HashMap::new(),
            lyrics_track_id: None,
            lyrics_text: None,
            lyrics_loading: false,
            atmosphere: cx.new(|_| Atmosphere::new()),
            stage,
            scrubber,
        };
        if let Some(cached) = cached_home {
            shell.install_home(cached, cx);
        }
        shell.refresh_home(cx);
        shell.request_shelf_art();
        for tr in &shell.scene.saved.clone() {
            shell.ensure_art_prio(&tr.thumbnail_url, false);
        }
        shell
    }

    fn refresh_home(&mut self, cx: &mut Context<Self>) {
        if self.scene.home_loading {
            return;
        }
        self.scene.home_loading = true;
        self.sync_stage(cx);
        let job = cx.background_spawn(async { innertube::load_home() });
        cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |this, cx| {
                this.scene.home_loading = false;
                if let Ok(page) = result {
                    this.install_home(page, cx);
                } else {
                    this.scene.home_offline = true;
                    this.sync_stage(cx);
                }
            });
        })
        .detach();
    }

    fn install_home(&mut self, page: innertube::CollectionPage, cx: &mut Context<Self>) {
        let (slides, ranked) = innertube::featured(&page);
        if self.scene.trending.is_empty()
            || self.scene.trending.get(self.scene.hero_index) != slides.get(self.scene.hero_index)
        {
            self.hero_last_tick = Instant::now();
        }
        // Vary the opening feature across launches without changing chart order.
        if self.scene.trending.is_empty() && !slides.is_empty() {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            self.scene.hero_index = (now.as_secs() / HERO_ROTATE.as_secs()) as usize % slides.len();
        }
        self.scene.trending = slides;
        self.scene.ranked = ranked;
        if self.scene.hero_index >= self.scene.trending.len() {
            self.scene.hero_index = 0;
        }
        self.scene.home_offline = false;
        self.scene.shelves = page.shelves;
        for t in self.scene.trending.clone().iter().rev() {
            self.ensure_art_prio(&t.thumbnail_url, true);
        }
        self.request_shelf_art();
        if let Some(t) = self.scene.trending.get(self.scene.hero_index).cloned() {
            self.ensure_art_prio(&t.thumbnail_url, true);
        }
        self.sync_stage(cx);
    }

    fn request_shelf_art(&mut self) {
        let mut urls: Vec<_> = self
            .scene
            .playlists
            .iter()
            .flat_map(|list| list.tracks.iter())
            .map(|t| t.thumbnail_url.clone())
            .collect();
        urls.extend(
            self.scene
                .personal
                .iter()
                .take(6)
                .chain(&self.scene.recent)
                .map(|t| t.thumbnail_url.clone()),
        );
        for shelf in &self.scene.shelves {
            let kind = shelf.cards.first().map(|c| c.kind.as_str());
            let (tracks, cards) = match self.scene.channel {
                Channel::Discover => (usize::MAX, usize::MAX),
                Channel::Albums if kind == Some("Album") => (0, usize::MAX),
                Channel::Artists if kind == Some("Artist") => (0, usize::MAX),
                Channel::Home => (
                    16,
                    if matches!(kind, Some("Artist" | "Album")) {
                        6
                    } else {
                        0
                    },
                ),
                _ => (0, 0),
            };
            urls.extend(
                shelf
                    .tracks
                    .iter()
                    .take(tracks)
                    .map(|t| t.thumbnail_url.clone()),
            );
            urls.extend(
                shelf
                    .cards
                    .iter()
                    .take(cards)
                    .map(|c| c.thumbnail_url.clone()),
            );
        }
        for url in urls {
            self.ensure_art_prio(&url, false);
        }
    }

    fn sync_room_tracks(&mut self) {
        if self.scene.channel == Channel::Room {
            self.scene.loading_list = false;
            self.scene.tracks = self.queue.upcoming.iter().map(|(_, t)| t.clone()).collect();
        }
    }

    fn sync_stage(&mut self, cx: &mut Context<Self>) {
        let featured = self.scene.trending.get(self.scene.hero_index);
        self.scene.hero_accent = featured
            .and_then(|tr| self.glows.get(&tr.thumbnail_url))
            .map(|a| a.accent)
            .unwrap_or_else(default_accent);
        let source = if self.scene.channel == Channel::Home && !self.fullscreen_open {
            featured
        } else {
            self.scene.current.as_ref()
        };
        if let Some(url) = source.map(|t| t.thumbnail_url.clone()) {
            self.apply_cover_glow(&url, cx);
        }
        self.scrubber.update(cx, |_, cx| cx.notify());
        self.scene.shuffled = self.queue.shuffled;
        self.scene.drawer = self.panel.visible;
        self.scene.autoplay_radio = self.settings.autoplay_radio;
        self.sync_room_tracks();
        let scene = self.scene.clone();
        self.stage.update(cx, |s, cx| {
            s.select(scene, cx);
            cx.notify();
        });
        cx.notify();
    }

    fn set_hero_index(&mut self, idx: usize, cx: &mut Context<Self>) {
        self.scene.hero_index = idx;
        self.hero_last_tick = Instant::now();
        if let Some(tr) = self.scene.trending.get(idx).cloned() {
            self.ensure_art_prio(&tr.thumbnail_url, true);
        }
        self.sync_stage(cx);
    }

    fn set_quality(&mut self, quality: AudioQuality, cx: &mut Context<Self>) {
        if self.settings.quality == quality {
            return;
        }
        self.settings.quality = quality;
        save_settings(&self.settings);
        if let Some(next) = self.queue.peek() {
            innertube::prefetch_stream(next.video_id.clone(), quality);
        }
        // Re-stream current track immediately at the newly selected bitrate.
        if let Some(cur) = self.scene.current.clone()
            && self.loaded_video_id.as_deref() == Some(cur.video_id.as_str())
        {
            let was_playing = self.scene.playing;
            let pos = self.audio.state.pos_ms.load(Ordering::Acquire) as f32 / 1000.;
            self.audio
                .load(cur.video_id, cur.duration, quality, was_playing);
            if pos > 1. {
                self.audio.seek(pos);
            }
        }
        cx.notify();
    }

    fn set_autoplay(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.settings.autoplay_radio = enabled;
        save_settings(&self.settings);
        self.scene.autoplay_radio = enabled;
        if !enabled {
            self.radio_seq += 1;
            self.scene.radio_loading = false;
        }
        if enabled
            && self.queue.upcoming.len() < 3
            && let Some(cur) = self.scene.current.clone()
        {
            self.fetch_radio(&cur, false, cx);
        }
        self.sync_stage(cx);
    }

    fn set_fullscreen(&mut self, open: bool, w: &mut Window, cx: &mut Context<Self>) {
        if open && self.scene.current.is_none() {
            return;
        }
        self.fullscreen_open = open;
        self.fullscreen_progress
            .aim([if open { 1. } else { 0. }], Instant::now(), FULLSCREEN_MS);
        if open {
            self.panel.close(w, cx, RAIL_MS);
            self.focus.focus(w, cx);
            if self.fs_pane == Some(FsPane::Lyrics)
                && let Some(cur) = self.scene.current.clone()
            {
                self.fetch_lyrics(&cur, cx);
            }
        }
        self.sync_stage(cx);
    }

    fn apply_cover_glow(&mut self, url: &str, cx: &mut Context<Self>) {
        if let Some(Lighting { glow, accent, .. }) = self.glows.get(url).cloned() {
            self.scene.accent = accent;
            self.atmosphere.update(cx, |a, cx| {
                a.set_glow(glow);
                cx.notify();
            });
            self.scrubber.update(cx, |s, cx| {
                s.set_accent(accent);
                cx.notify();
            });
        }
    }

    fn ensure_art_prio(&mut self, raw_url: &str, high_priority: bool) {
        if raw_url.is_empty()
            || self.covers.contains_key(raw_url)
            || self.cover_in_flight.contains(raw_url)
        {
            return;
        }
        if self.covers.len() > 220 {
            let keep = |url: &String| {
                self.scene
                    .trending
                    .iter()
                    .chain(self.scene.current.iter())
                    .chain(self.scene.saved.iter())
                    .chain(&self.scene.personal)
                    .chain(&self.scene.recent)
                    .any(|t| &t.thumbnail_url == url)
                    || self.scene.shelves.iter().any(|s| {
                        s.tracks.iter().any(|t| &t.thumbnail_url == url)
                            || s.cards.iter().any(|c| &c.thumbnail_url == url)
                    })
            };
            self.covers.retain(|u, _| keep(u));
            self.glows.retain(|u, _| keep(u));
        }
        self.cover_in_flight.insert(raw_url.to_string());
        self.art_loader.request(raw_url, high_priority);
    }

    fn toggle_save(&mut self, track: Track, cx: &mut Context<Self>) {
        if let Some(i) = self
            .scene
            .saved
            .iter()
            .position(|t| t.video_id == track.video_id)
        {
            self.scene.saved.remove(i);
        } else {
            self.scene.saved.insert(0, track);
        }
        save_saved(&self.scene.saved);
        self.sync_stage(cx);
    }

    fn record_listen(&mut self, track: Track, cx: &mut Context<Self>) {
        let id = track.video_id.clone();
        self.listening.record(track);
        if !self.related.is_empty() {
            self.listening.related.insert(id, self.related.clone());
            self.update_mix(cx);
        } else {
            self.listening.save();
            let key = id.clone();
            let job = cx.background_spawn(async move { innertube::radio_and_lyrics_id(&key).0 });
            cx.spawn(async move |weak, cx| {
                let tracks = job.await;
                let _ = weak.update(cx, |this, cx| {
                    if !tracks.is_empty() && this.listening.plays.iter().any(|t| t.video_id == id) {
                        this.listening
                            .related
                            .insert(id, tracks.into_iter().take(20).collect());
                        this.update_mix(cx);
                    }
                });
            })
            .detach();
        }
    }

    fn update_mix(&mut self, cx: &mut Context<Self>) {
        self.listening.save();
        self.scene.personal = self.listening.picks();
        self.request_shelf_art();
        self.sync_stage(cx);
    }

    fn enqueue(&mut self, track: Track, next: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.ensure_art_prio(&track.thumbnail_url, false);
        if next {
            self.queue.play_next(track);
        } else {
            self.queue.add(track);
        }
        self.queue_scroll.scroll_to_item(
            if next {
                0
            } else {
                self.queue.upcoming.len() - 1
            },
            if next {
                ScrollStrategy::Top
            } else {
                ScrollStrategy::Bottom
            },
        );
        if !self.panel.showing(Panel::Queue) {
            self.panel.open(Panel::Queue, w, cx, RAIL_MS);
        }
        self.sync_stage(cx);
    }

    fn edit_queue(&mut self, i: usize, action: QueueEdit, cx: &mut Context<Self>) {
        self.queue.edit(i, action);
        if matches!(action, QueueEdit::First) {
            self.queue_scroll.scroll_to_item(0, ScrollStrategy::Top);
            self.fs_queue_scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.sync_stage(cx);
    }

    fn fetch_radio(&mut self, track: &Track, replace: bool, cx: &mut Context<Self>) {
        self.radio_seq += 1;
        let seq = self.radio_seq;
        let vid = track.video_id.clone();
        let title = track.title.clone();
        self.scene.radio_loading = true;
        if replace {
            self.scene.queue_label = format!("Recommended for {title}");
        }
        self.sync_stage(cx);
        let job = cx.background_spawn(async move { innertube::radio_and_lyrics_id(&vid) });
        cx.spawn(async move |weak, cx| {
            let (radio, _) = job.await;
            let _ = weak.update(cx, |this, cx| {
                if this.radio_seq != seq {
                    return;
                }
                this.scene.radio_loading = false;
                let cur_id = this
                    .scene
                    .current
                    .as_ref()
                    .map(|t| t.video_id.clone())
                    .unwrap_or_default();
                if !radio.is_empty() {
                    this.related = radio.iter().take(20).cloned().collect();
                    let urls: Vec<String> = radio
                        .iter()
                        .take(16)
                        .map(|tr| tr.thumbnail_url.clone())
                        .collect();
                    for u in urls {
                        this.ensure_art_prio(&u, false);
                    }
                    if replace {
                        this.queue.replace_upcoming(radio, &cur_id);
                        this.scene.queue_label = format!("Recommended for {title}");
                    } else {
                        this.queue.append_unique(radio, &cur_id);
                    }
                    if let Some(next) = this.queue.peek() {
                        innertube::prefetch_stream(next.video_id.clone(), this.settings.quality);
                    }
                }
                this.sync_stage(cx);
            });
        })
        .detach();
    }

    fn load_and_play(&mut self, track: Track, refresh_radio: bool, cx: &mut Context<Self>) {
        let vid = track.video_id.clone();
        let thumb_url = track.thumbnail_url.clone();
        self.radio_seq += 1;
        self.scene.radio_loading = false;
        self.related.clear();
        self.listen_ms = 0;
        self.scene.current = Some(track.clone());
        self.scene.playing = true;
        self.scene.stream_loading = true;
        self.scene.stream_error = None;
        self.scene.format_label = "CONNECTING".into();
        self.loaded_video_id = Some(vid.clone());
        self.audio
            .load(vid, track.duration, self.settings.quality, true);

        self.ensure_art_prio(&thumb_url, true);
        self.scene.recent.retain(|t| t.video_id != track.video_id);
        self.scene.recent.insert(0, track.clone());
        self.scene.recent.truncate(4);

        if !refresh_radio && let Some(next) = self.queue.peek() {
            innertube::prefetch_stream(next.video_id.clone(), self.settings.quality);
        }

        if refresh_radio {
            self.queue.keep_manual();
            if self.settings.autoplay_radio {
                self.fetch_radio(&track, true, cx);
            } else {
                self.scene.queue_label = "Autoplay radio is off".into();
            }
        } else if self.settings.autoplay_radio && self.queue.upcoming.len() < 3 {
            self.fetch_radio(&track, false, cx);
        }

        if self.panel.showing(Panel::Lyrics)
            || (self.fullscreen_open && self.fs_pane == Some(FsPane::Lyrics))
        {
            self.fetch_lyrics(&track, cx);
        } else {
            self.lyrics_track_id = None;
            self.lyrics_text = None;
        }
        self.sync_stage(cx);
    }

    fn start_radio_track(&mut self, track: Track, cx: &mut Context<Self>) {
        self.session = Channel::Room;
        self.session_tracks = vec![track.clone()];
        self.scene.queue_label = format!("Recommended for {}", track.title);
        self.queue_scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.load_and_play(track, true, cx);
    }

    fn start_collection_track(
        &mut self,
        channel: Channel,
        order: Vec<Track>,
        track: Track,
        cx: &mut Context<Self>,
    ) {
        self.scene.queue_label = format!("From {}", channel.name());
        self.remember(channel.clone());
        self.session = channel;
        self.session_tracks = order.clone();
        self.queue.reset(&order, &track.video_id);
        self.queue_scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.load_and_play(track, false, cx);
    }

    fn advance(&mut self, next: bool, cx: &mut Context<Self>) {
        let cur = self.scene.current.clone();
        let chosen = if next {
            self.queue.take(0, cur)
        } else {
            self.queue.back(cur)
        };
        if let Some(track) = chosen {
            self.load_and_play(track, false, cx);
        } else if self.loaded_video_id.is_none() && self.scene.trending.len() > 1 {
            let index = if next {
                1
            } else {
                self.scene.trending.len() - 1
            };
            self.start_radio_track(self.scene.trending[index].clone(), cx);
        } else if !self.session_tracks.is_empty() {
            let track = if next {
                self.session_tracks[0].clone()
            } else {
                self.session_tracks[self.session_tracks.len() - 1].clone()
            };
            self.queue.reset(&self.session_tracks, &track.video_id);
            self.load_and_play(track, false, cx);
        }
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        let Some(cur) = self.scene.current.clone() else {
            if let Some(track) = self.queue.take(0, None) {
                self.load_and_play(track, false, cx);
            }
            return;
        };
        if self.loaded_video_id.as_deref() != Some(cur.video_id.as_str())
            || self.audio.state.error().is_some()
        {
            let needs_radio = self.queue.upcoming.is_empty() && self.settings.autoplay_radio;
            self.load_and_play(cur, needs_radio, cx);
            return;
        }
        if self.scene.playing {
            self.scene.playing = false;
            self.audio.pause();
        } else {
            self.scene.playing = true;
            self.audio.play();
        }
        self.sync_stage(cx);
    }

    fn shuffle(&mut self, cx: &mut Context<Self>) {
        self.queue.shuffled = !self.queue.shuffled;
        if self.queue.shuffled {
            self.queue.shuffle();
        } else {
            self.queue.restore_order();
        }
        self.sync_stage(cx);
    }

    fn visit(&mut self, channel: Channel) {
        if self.scene.channel == channel {
            return;
        }
        let now = Instant::now();
        if channel == Channel::Home {
            self.hero_last_tick = now;
        }
        self.page_enter.reset([0.], [1.], now, PAGE_MS);
        self.scene.channel = channel;
    }

    fn remember(&mut self, channel: Channel) {
        if channel != self.scene.channel {
            self.back.push(self.scene.channel.clone());
            self.forward.clear();
            self.visit(channel);
        }
    }

    fn open_card(&mut self, card: BrowseCard, cx: &mut Context<Self>) {
        let channel = Channel::Collection {
            browse_id: card.browse_id.clone(),
            params: card.params.clone(),
            title: card.title.clone(),
            kind: card.kind.clone(),
        };
        self.remember(channel.clone());
        self.load_card(channel, card, cx);
    }

    fn load_card(&mut self, channel: Channel, card: BrowseCard, cx: &mut Context<Self>) {
        self.scene.loading_list = true;
        self.scene.list_error = None;
        self.scene.tracks.clear();
        self.sync_stage(cx);

        let bid = card.browse_id;
        let params = card.params;
        let job = cx.background_spawn(async move { innertube::browse(&bid, params.as_deref()) });
        cx.spawn(async move |weak, cx| {
            let res = job.await;
            let _ = weak.update(cx, |this, cx| {
                if this.scene.channel != channel {
                    return;
                }
                this.scene.loading_list = false;
                match res {
                    Ok(tracks) => {
                        let urls: Vec<String> = tracks
                            .iter()
                            .take(24)
                            .map(|tr| tr.thumbnail_url.clone())
                            .collect();
                        for u in urls {
                            this.ensure_art_prio(&u, false);
                        }
                        this.scene.tracks = tracks;
                    }
                    Err(e) => {
                        this.scene.list_error = Some(e.to_string());
                    }
                }
                this.sync_stage(cx);
            });
        })
        .detach();
    }

    fn navigate(&mut self, channel: Channel, cx: &mut Context<Self>) {
        self.visit(channel.clone());
        match &channel {
            Channel::Home
            | Channel::Saved
            | Channel::Library
            | Channel::Playlist(_)
            | Channel::Discover
            | Channel::Artists
            | Channel::Albums => {
                self.request_shelf_art();
                self.sync_stage(cx);
            }
            Channel::Room => {
                self.sync_room_tracks();
                self.scene.list_error = None;
                self.sync_stage(cx);
            }
            Channel::Collection {
                browse_id,
                params,
                title,
                kind,
            } => {
                let card = BrowseCard {
                    browse_id: browse_id.clone(),
                    params: params.clone(),
                    title: title.clone(),
                    subtitle: String::new(),
                    kind: kind.clone(),
                    thumbnail_url: String::new(),
                };
                self.load_card(channel, card, cx);
            }
        }
    }

    fn choose(&mut self, channel: Channel, cx: &mut Context<Self>) {
        self.remember(channel.clone());
        self.navigate(channel, cx);
    }

    fn history(&mut self, forward: bool, cx: &mut Context<Self>) {
        let (from, to) = if forward {
            (&mut self.forward, &mut self.back)
        } else {
            (&mut self.back, &mut self.forward)
        };
        if let Some(channel) = from.pop() {
            to.push(self.scene.channel.clone());
            self.navigate(channel, cx);
        }
    }

    fn schedule_search(&mut self, cx: &mut Context<Self>) {
        self.schedule_search_after(Duration::from_millis(45), cx);
    }

    fn schedule_search_now(&mut self, cx: &mut Context<Self>) {
        self.schedule_search_after(Duration::ZERO, cx);
    }

    fn schedule_search_after(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let query = crate::search::normalize(&self.input.read(cx).value());
        self.search_seq += 1;
        let seq = self.search_seq;
        self.result = 0;
        self.search_error = false;
        self.search_scroll = ScrollHandle::new();
        self.search_active = !query.is_empty() || self.add_target.is_some();
        if !self.search_active {
            self.search_filter = Filter::Songs;
            self.search_results.clear();
            self.search_loading = false;
            cx.notify();
            return;
        }
        let filter = self.search_filter;
        let cached = self.search_cache.get(&query, filter);
        self.search_loading = !query.is_empty() && cached.is_none();
        let mut local = self
            .scene
            .recent
            .iter()
            .chain(&self.scene.saved)
            .chain(self.scene.playlists.iter().flat_map(|l| &l.tracks));
        self.search_results = if let Some(hits) = cached {
            hits
        } else if filter != Filter::Songs {
            let kind = if filter == Filter::Artists {
                "Artist"
            } else {
                "Album"
            };
            self.scene
                .shelves
                .iter()
                .flat_map(|s| &s.cards)
                .filter(|c| c.kind == kind && crate::search::normalize(&c.title).contains(&query))
                .take(10)
                .cloned()
                .map(Hit::Card)
                .collect()
        } else if query.is_empty() {
            let mut ids = HashSet::new();
            local
                .by_ref()
                .filter(|t| ids.insert(&t.video_id))
                .take(8)
                .cloned()
                .map(Hit::Song)
                .collect()
        } else {
            crate::search::rank(
                &query,
                local
                    .chain(self.search_cache.tracks())
                    .chain(self.scene.shelves.iter().flat_map(|s| &s.tracks)),
                false,
            )
            .into_iter()
            .map(Hit::Song)
            .collect()
        };
        self.request_results();
        cx.notify();
        if !self.search_loading {
            return;
        }
        cx.spawn(async move |weak, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            if !weak
                .update(cx, |this, _| this.search_seq == seq && this.search_active)
                .unwrap_or(false)
            {
                return;
            }
            let q = query.clone();
            let res = cx
                .background_spawn(async move { innertube::search(&q, filter) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                let hits = res;
                if let Ok(items) = &hits
                    && !items.is_empty()
                {
                    this.search_cache.remember(query, filter, items.clone());
                }
                if this.search_seq != seq || !this.search_active {
                    return;
                }
                this.search_loading = false;
                if let Ok(mut hits) = hits {
                    let active = this.search_results.get(this.result).map(Hit::id);
                    if this.result != 0 {
                        this.result = hits
                            .iter()
                            .position(|t| Some(t.id()) == active)
                            .unwrap_or(0);
                    }
                    if !hits.is_empty() {
                        for t in this.search_results.iter().take(4) {
                            if !hits.iter().any(|r| {
                                r.id() == t.id()
                                    || (r.title() == t.title() && r.subtitle() == t.subtitle())
                            }) {
                                hits.push(t.clone());
                            }
                        }
                        this.search_results = hits;
                        this.request_results();
                    }
                } else {
                    this.search_error = true;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn request_results(&mut self) {
        let urls: Vec<_> = self
            .search_results
            .iter()
            .map(|t| t.url().to_owned())
            .collect();
        for (i, url) in urls.into_iter().enumerate().rev() {
            self.ensure_art_prio(&url, i < 8);
        }
    }

    fn open_playlist_menu(&mut self, add_current: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.pending_song = if add_current {
            self.scene.current.clone()
        } else {
            None
        };
        self.playlist_error = None;
        self.popup.open(Popup::Playlist, w, cx, HOVER_MS);
        self.playlist_name.update(cx, |s, cx| {
            s.set_value("", w, cx);
            s.focus(w, cx);
        });
        cx.notify();
    }

    fn commit_playlists(&mut self, lists: Vec<Playlist>, cx: &mut Context<Self>) -> bool {
        if save_playlists(&lists).is_err() {
            self.playlist_error =
                Some("Could not save your playlists. Check access to the app data folder.");
            cx.notify();
            return false;
        }
        self.playlist_error = None;
        self.scene.playlists = lists;
        self.sync_stage(cx);
        true
    }

    fn create_playlist(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let name = self.playlist_name.read(cx).value().trim().to_string();
        let mut lists = self.scene.playlists.clone();
        self.playlist_error = if name.is_empty() || name.chars().count() > 80 {
            Some("Enter a name with 1 to 80 characters.")
        } else if lists
            .iter()
            .any(|l| l.name.to_lowercase() == name.to_lowercase())
        {
            Some("You already have a playlist with this name.")
        } else {
            None
        };
        if self.playlist_error.is_some() {
            cx.notify();
            return;
        }
        lists.push(Playlist {
            name: name.clone(),
            tracks: self.pending_song.clone().into_iter().collect(),
        });
        if self.commit_playlists(lists, cx) {
            self.popup.close(w, cx, HOVER_MS);
            if !self.fullscreen_open {
                self.clear_search(w, cx);
                self.choose(Channel::Playlist(name), cx);
            }
        }
    }

    fn add_song(&mut self, index: usize, track: Track, w: &mut Window, cx: &mut Context<Self>) {
        let mut lists = self.scene.playlists.clone();
        if let Some(list) = lists.get_mut(index) {
            list.insert(track);
            if self.commit_playlists(lists, cx) {
                self.popup.close(w, cx, HOVER_MS);
            }
        }
    }

    fn delete_playlist(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let target = self.scene.channel.clone();
        if let Channel::Playlist(name) = &target {
            let mut lists = self.scene.playlists.clone();
            lists.retain(|list| list.name != *name);
            if self.commit_playlists(lists, cx) {
                self.back.retain(|page| page != &target);
                self.forward.clear();
                self.popup.close(w, cx, HOVER_MS);
                self.navigate(Channel::Library, cx);
            }
        }
    }

    fn playlist_menu(
        &self,
        base: Div,
        w: &mut Window,
        cx: &mut Context<Self>,
        delete: bool,
    ) -> Div {
        let t = cx.theme();
        let mut menu = base
            .w(px(416.))
            .left(px((f32::from(w.viewport_size().width) - 416.) * 0.5))
            .top(px(f32::from(w.viewport_size().height) * 0.19))
            .p(px(22.))
            .child(
                type_line(22., 30., t.text)
                    .font_weight(FontWeight::BOLD)
                    .mb(px(16.))
                    .child(if delete {
                        "Delete playlist?"
                    } else if self.pending_song.is_some() {
                        "Add to playlist"
                    } else {
                        "Create playlist"
                    }),
            );
        if delete {
            menu = menu.child(type_line(15., 22., t.secondary).child(format!(
                "Remove “{}” from your library? Your liked songs will stay saved.",
                self.scene.channel.name()
            )));
        } else {
            if let Some(track) = &self.pending_song {
                menu = menu.child(
                    type_line(15., 20., t.secondary)
                        .truncate()
                        .mb(px(8.))
                        .child(track.title.clone()),
                );
                let mut choices = div()
                    .id("list-choices")
                    .max_h(px(180.))
                    .overflow_y_scroll()
                    .mb(px(12.));
                for (i, list) in self.scene.playlists.iter().enumerate() {
                    let add = track.clone();
                    let added = list.tracks.iter().any(|tr| tr.video_id == add.video_id);
                    choices = choices.child(
                        div()
                            .id(("choose-list", i))
                            .role(Role::Button)
                            .aria_label(list.name.clone())
                            .focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .h(px(42.))
                            .px(px(8.))
                            .rounded(px(8.))
                            .hover(move |s| s.bg(t.white.opacity(0.09)))
                            .focus_visible(move |s| s.bg(t.white.opacity(0.14)))
                            .child(icon(Icon::Queue, t.secondary, 18.))
                            .child(
                                type_line(15., 20., t.text)
                                    .flex_1()
                                    .truncate()
                                    .child(list.name.clone()),
                            )
                            .child(type_line(13., 18., t.secondary).child(if added {
                                "Added"
                            } else {
                                "Add"
                            }))
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.add_song(i, add.clone(), w, cx)
                            })),
                    );
                }
                menu = menu.child(choices);
            }
            menu = menu.child(
                div()
                    .bg(t.recessed)
                    .rounded(px(8.))
                    .p(px(8.))
                    .child(Input::new(&self.playlist_name)),
            );
        }
        if let Some(error) = self.playlist_error {
            menu = menu.child(
                type_line(13., 20., t.accent_primary)
                    .mt(px(8.))
                    .child(error),
            );
        }
        let action = if delete { "Delete" } else { "Create" };
        menu.child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .mt(px(20.))
                .gap(px(10.))
                .child(
                    button("cancel-list", "Cancel", Icon::Close, Kind::Plain, w, cx)
                        .w(px(96.))
                        .gap(px(6.))
                        .child(type_line(14., 20., t.text).child("Cancel"))
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.popup.close(w, cx, HOVER_MS);
                            cx.notify();
                        })),
                )
                .child(
                    button(
                        "confirm-list",
                        action,
                        if delete { Icon::Trash } else { Icon::Plus },
                        Kind::Cream,
                        w,
                        cx,
                    )
                    .bg(if delete {
                        t.close_hover
                    } else {
                        pastel(self.scene.accent)
                    })
                    .w(px(112.))
                    .gap(px(6.))
                    .child(
                        type_line(15., 20., if delete { t.white } else { t.surface })
                            .font_weight(FontWeight::BOLD)
                            .child(action),
                    )
                    .on_click(cx.listener(move |this, _, w, cx| {
                        if delete {
                            this.delete_playlist(w, cx)
                        } else {
                            this.create_playlist(w, cx)
                        }
                    })),
                ),
        )
    }

    fn search(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.fullscreen_open {
            self.set_fullscreen(false, w, cx);
        }
        if self.popup.visible {
            self.popup.close(w, cx, HOVER_MS);
        }
        self.input.update(cx, |s, cx| {
            s.focus(w, cx);
            s.select_all(w, cx);
        });
        cx.notify();
    }

    fn clear_search(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.add_target = None;
        self.input.update(cx, |s, cx| s.set_value("", w, cx));
        self.schedule_search(cx);
        self.focus.focus(w, cx);
    }

    fn pick_result(&mut self, hit: Hit, w: &mut Window, cx: &mut Context<Self>) {
        match hit {
            Hit::Card(card) => {
                self.clear_search(w, cx);
                self.open_card(card, cx);
            }
            Hit::Song(track) => {
                if let Some(index) = self.add_target {
                    self.add_song(index, track, w, cx);
                    if self.playlist_error.is_none() {
                        self.clear_search(w, cx);
                    }
                } else if self
                    .scene
                    .current
                    .as_ref()
                    .is_some_and(|t| t.video_id == track.video_id)
                {
                    self.toggle(cx);
                } else {
                    self.start_radio_track(track, cx);
                }
            }
        }
    }

    fn fetch_lyrics(&mut self, track: &Track, cx: &mut Context<Self>) {
        if self.lyrics_track_id.as_deref() == Some(track.video_id.as_str())
            && (self.lyrics_loading || self.lyrics_text.is_some())
        {
            return;
        }
        let vid = track.video_id.clone();
        let title = track.title.clone();
        let artist = track.artist.clone();
        let album = track.album.clone();
        let dur = track
            .duration
            .max(self.audio.state.duration_ms.load(Ordering::Acquire) as f32 / 1000.);
        let requested = vid.clone();
        self.lyric_scroll = Default::default();
        self.lyrics_track_id = Some(vid.clone());
        self.lyrics_text = None;
        self.lyrics_loading = true;
        cx.notify();
        let job = cx
            .background_spawn(async move { innertube::lyrics(&vid, &title, &artist, &album, dur) });
        cx.spawn(async move |weak, cx| {
            let text = job.await;
            let _ = weak.update(cx, |this, cx| {
                if this.lyrics_track_id.as_ref() == Some(&requested)
                    && track_id_check(&this.scene.current) == requested
                {
                    this.lyrics_loading = false;
                    this.lyrics_text = (!text.text.trim().is_empty()).then_some(text);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn toggle_panel(&mut self, panel: Panel, w: &mut Window, cx: &mut Context<Self>) {
        if self.panel.showing(panel) {
            self.panel.close(w, cx, RAIL_MS);
        } else {
            self.panel.open(panel, w, cx, RAIL_MS);
            if panel == Panel::Lyrics
                && let Some(cur) = self.scene.current.clone()
            {
                self.fetch_lyrics(&cur, cx);
            }
        }
        self.sync_stage(cx);
    }

    fn drag_zone() -> Div {
        let drag = div().flex_1().h_full().flex().items_center();
        #[cfg(target_os = "windows")]
        let drag = drag.window_control_area(WindowControlArea::Drag);
        #[cfg(target_os = "linux")]
        let drag = drag.on_mouse_down(MouseButton::Left, |e, w, cx| {
            cx.stop_propagation();
            if e.click_count == 2 {
                w.zoom_window();
            } else {
                w.start_window_move();
            }
        });
        drag
    }

    fn titlebar(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let vw = f32::from(window.viewport_size().width);
        let mut left = div().flex().items_center().pl(px(inset(vw) - 8.));
        for (id, label, symbol, forward, enabled) in [
            (
                "navigate-back",
                "Back",
                Icon::Left,
                false,
                self.search_active || !self.back.is_empty(),
            ),
            (
                "navigate-forward",
                "Forward",
                Icon::Right,
                true,
                !self.search_active && !self.forward.is_empty(),
            ),
        ] {
            let mut b = button(
                id,
                label,
                symbol,
                if enabled { Kind::Plain } else { Kind::Disabled },
                window,
                cx,
            )
            .w(px(32.))
            .h(px(36.))
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation());
            if enabled {
                b = b.on_click(cx.listener(move |this, _, w, cx| {
                    if this.search_active {
                        this.clear_search(w, cx)
                    } else {
                        this.history(forward, cx)
                    }
                }));
            }
            left = left.child(b);
        }
        let mut bar = div()
            .flex()
            .items_center()
            .w_full()
            .flex_shrink_0()
            .h(px(TITLEBAR_HEIGHT))
            .child(left)
            .child(Self::drag_zone());
        let zoom = if window.is_maximized() {
            ("Restore", Icon::Restore)
        } else {
            ("Maximize", Icon::Max)
        };
        for (id, label, symbol, area) in [
            ("min", "Minimize", Icon::Min, WindowControlArea::Min),
            ("zoom", zoom.0, zoom.1, WindowControlArea::Max),
            ("close", "Close", Icon::Close, WindowControlArea::Close),
        ] {
            let kind = if area == WindowControlArea::Close {
                Kind::Close
            } else {
                Kind::Plain
            };
            let caption = button(id, label, symbol, kind, window, cx);
            #[cfg(target_os = "windows")]
            let caption = caption.window_control_area(area);
            bar = bar.child(
                caption
                    .w(px(42.))
                    .h(px(TITLEBAR_HEIGHT))
                    .rounded_none()
                    .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        match area {
                            WindowControlArea::Min => window.minimize_window(),
                            WindowControlArea::Max => toggle_maximized(window),
                            WindowControlArea::Close => window.remove_window(),
                            WindowControlArea::Drag => unreachable!(),
                        }
                    }),
            );
        }
        bar
    }

    fn search_row(&self, rail_w: f32, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        let vw = f32::from(window.viewport_size().width);
        let focused = self.input.focus_handle(cx).is_focused(window);
        let mut field = type_line(14., 20., t.text)
            .relative()
            .flex_1()
            .min_w(px(0.));
        if self.input.read(cx).value().is_empty() {
            field = field.child(
                type_line(14., 20., t.white.opacity(0.85))
                    .absolute()
                    .inset_0()
                    .truncate()
                    .child("Search songs, artists, or albums"),
            );
        }
        let mut pill = div()
            .id("search-bar")
            .aria_label("Search songs, artists, or albums")
            .flex()
            .items_center()
            .cursor_text()
            .w(px((vw * 0.27).clamp(280., 400.)))
            .h(px(34.))
            .pl(px(10.))
            .pr(px(6.))
            .gap(px(10.))
            .bg(t.white.opacity(if focused { 0.15 } else { 0.09 }))
            .rounded(px(10.))
            .border_1()
            .border_color(if focused {
                pastel(self.scene.accent).opacity(0.85)
            } else {
                t.white.opacity(0.23)
            })
            .hover(move |s| s.bg(t.white.opacity(0.15)))
            .child(icon(Icon::Search, t.text, 17.))
            .child(field.child(Input::new(&self.input)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, w, cx| {
                    this.input.update(cx, |s, cx| s.focus(w, cx));
                    cx.stop_propagation();
                }),
            );
        if self.search_active || !self.input.read(cx).value().is_empty() {
            pill = pill.child(
                button(
                    "search-clear",
                    "Clear search",
                    Icon::Close,
                    Kind::Plain,
                    window,
                    cx,
                )
                .size(px(27.))
                .on_click(cx.listener(|this, _, w, cx| {
                    this.clear_search(w, cx);
                    cx.stop_propagation();
                })),
            );
        }
        let pad = inset(vw);
        let mut row = div()
            .flex()
            .items_center()
            .justify_end()
            .px(px(pad))
            .gap(px(16.))
            .h(px(SEARCH_ROW_HEIGHT))
            .flex_shrink_0();
        if !self.search_active && self.scene.channel == Channel::Home {
            let title = ((vw - rail_w - 2. * pad) * 0.025).clamp(24., 34.);
            row = row.child(
                type_line(title, title + 10., t.text)
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .child(greeting()),
            );
        }
        if !self.search_active && self.scene.channel == Channel::Home {
            row = row.child(
                button(
                    "refresh-home",
                    "Refresh music",
                    Icon::Refresh,
                    if self.scene.home_loading {
                        Kind::Disabled
                    } else {
                        Kind::Plain
                    },
                    window,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| this.refresh_home(cx))),
            );
        }
        row.child(pill.flex_shrink_0())
    }

    fn rail(&mut self, open: f32, width: f32, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        let vw = f32::from(w.viewport_size().width);
        let row = (f32::from(w.viewport_size().height) * 0.052).clamp(38., 46.);
        let text = (vw * 0.0115).clamp(14., 16.);
        let tint = pastel(self.scene.accent);
        let ink = t.white.opacity(0.82);
        let pad = 12. + 3. * open;
        let (v, state) = lift("rail-toggle", w, cx);
        let toggle = div()
            .id("rail-toggle")
            .role(Role::Button)
            .aria_label(if self.scene.expanded {
                "Collapse navigation"
            } else {
                "Expand navigation"
            })
            .aria_expanded(self.scene.expanded)
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(px(48.))
            .w_full()
            .pl(px(5. + 2. * open))
            .pr(px(10.))
            .gap(px(8.))
            .rounded(px(10.))
            .overflow_hidden()
            .border_2()
            .border_color(t.white.opacity(0.))
            .bg(t.white.opacity(v * 0.06))
            .on_hover(hover(state))
            .focus_visible(move |s| s.border_color(t.accent_primary))
            .active(move |s| s.bg(t.white.opacity(0.1)))
            .child(img(self.logo.clone()).size(px(34.)).flex_shrink_0())
            .child(
                type_line(18., 26., t.text)
                    .font_weight(FontWeight::MEDIUM)
                    .flex_1()
                    .min_w(px(0.))
                    .whitespace_nowrap()
                    .opacity(open)
                    .child("Gatefold"),
            )
            .child(div().opacity(open).child(icon(
                Icon::Sidebar,
                t.white.opacity(0.48 + v * 0.42),
                17.,
            )))
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                this.scene.expanded = !this.scene.expanded;
                this.width.aim(
                    [if this.scene.expanded { 1. } else { 0. }],
                    Instant::now(),
                    RAIL_MS,
                );
                this.sync_stage(cx);
            }));
        let separator = 25.;
        let rule = || {
            div()
                .h(px(separator))
                .flex()
                .items_center()
                .mx(px(14.))
                .child(div().w_full().h(px(1.)).bg(t.white.opacity(0.10)))
        };
        let (rail_scroll, wheel) = scroll_area("sidebar-offset", w, cx);
        let mut nav = div().w_full();
        let mut y = 0.;
        let mut marker = None;
        for (id, label, symbol, channel) in [
            ("home", "Home", Icon::Home, Channel::Home),
            ("discover", "Discover", Icon::Compass, Channel::Discover),
            ("room", "Radio", Icon::Radio, Channel::Room),
            ("library", "Library", Icon::Library, Channel::Library),
            ("saved", "Liked songs", Icon::Heart, Channel::Saved),
            ("artists", "Artists", Icon::Artist, Channel::Artists),
            ("albums", "Albums", Icon::Room, Channel::Albums),
        ] {
            if id == "library" {
                nav = nav.child(rule());
                y += separator;
            }
            let selected = !self.search_active && self.scene.channel == channel;
            if selected {
                marker = Some(y);
            }
            y += row;
            let (v, state) = lift(id, w, cx);
            let color = if selected {
                tint
            } else {
                ink.blend(t.white.opacity(v))
            };
            nav = nav.child(
                div()
                    .id(id)
                    .role(Role::Button)
                    .aria_label(label)
                    .aria_selected(selected)
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .w_full()
                    .h(px(row))
                    .pl(px(pad))
                    .rounded(px(8.))
                    .overflow_hidden()
                    .border_2()
                    .border_color(t.white.opacity(0.))
                    .focus_visible(move |s| s.border_color(t.accent_primary))
                    .bg(t.white.opacity(v * 0.065))
                    .on_hover(hover(state))
                    .active(move |s| s.bg(t.white.opacity(0.14)))
                    .on_key_down(nav_arrows)
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.clear_search(w, cx);
                        this.choose(channel.clone(), cx)
                    }))
                    .child(icon(symbol, color, 20.))
                    .child(
                        type_line(text, 22., color)
                            .font_weight(FontWeight::NORMAL)
                            .opacity(open)
                            .whitespace_nowrap()
                            .child(label),
                    ),
            );
        }
        {
            nav = nav.child(rule());
            y += separator;
            if open > 0.1 {
                y += 28.;
                nav = nav.child(
                    type_line(13., 20., t.white.opacity(0.58))
                        .ml(px(16.))
                        .mb(px(8.))
                        .opacity(open)
                        .whitespace_nowrap()
                        .child("Playlists"),
                );
            }
            y += row;
            nav = nav.child(
                button(
                    "new-playlist",
                    "Create playlist",
                    Icon::Plus,
                    Kind::Plain,
                    w,
                    cx,
                )
                .w_full()
                .h(px(row))
                .justify_start()
                .pl(px(pad))
                .gap(px(12.))
                .overflow_hidden()
                .on_key_down(nav_arrows)
                .child(
                    type_line(text, 22., ink)
                        .font_weight(FontWeight::NORMAL)
                        .opacity(open)
                        .whitespace_nowrap()
                        .child("Create playlist"),
                )
                .on_click(cx.listener(|this, _, w, cx| this.open_playlist_menu(false, w, cx))),
            );
            for card in &self.scene.playlists {
                let action = Channel::Playlist(card.name.clone());
                let selected = !self.search_active && self.scene.channel == action;
                if selected {
                    marker = Some(y);
                }
                y += row;
                let id = SharedString::from(format!("rail-list-{}", card.name));
                let (v, state) = lift(id.clone(), w, cx);
                let side = 28.;
                nav = nav.child(
                    div()
                        .id(id)
                        .role(Role::Button)
                        .aria_label(card.name.clone())
                        .aria_selected(selected)
                        .focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .pl(px(pad - 4.))
                        .pr(px(6.))
                        .h(px(row))
                        .rounded(px(8.))
                        .border_2()
                        .border_color(t.white.opacity(0.))
                        .overflow_hidden()
                        .bg(t.white.opacity(0.065 * v))
                        .on_hover(hover(state))
                        .focus_visible(move |s| s.border_color(t.accent_primary))
                        .on_key_down(nav_arrows)
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.clear_search(w, cx);
                            this.choose(action.clone(), cx)
                        }))
                        .child(if let Some(song) = card.tracks.first() {
                            thumb(&self.covers, &song.thumbnail_url, side, 6., t)
                        } else {
                            div()
                                .size(px(side))
                                .rounded(px(6.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(t.white.opacity(0.06))
                                .child(icon(Icon::Queue, t.secondary, 18.))
                        })
                        .child(
                            type_line(text, 22., if selected { tint } else { ink })
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .opacity(open)
                                .child(card.name.clone()),
                        ),
                );
            }
        }
        // Keep the highlight inside the same scrollable coordinate space as its row.
        let mut stack = div().relative().w_full();
        if let Some(target) = marker {
            self.rail_marker.aim([target], Instant::now(), PAGE_MS);
            let [top] = motion(&mut self.rail_marker, w, cx);
            stack = stack.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(top + 1.))
                    .h(px(row - 2.))
                    .rounded(px(10.))
                    .bg(tint.opacity(0.11))
                    .flex()
                    .items_center()
                    .pl(px(4.))
                    .child(div().w(px(3.)).h(px(18.)).rounded(px(2.)).bg(tint)),
            );
        }
        let scroller = div()
            .id("nav-scroll")
            .track_scroll(&rail_scroll)
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .child(stack.child(nav));
        let active = self.popup.showing(Popup::Settings);
        let settings = button(
            "settings",
            "Settings",
            Icon::Settings,
            if active { Kind::Selected } else { Kind::Plain },
            w,
            cx,
        )
        .aria_expanded(active)
        .w_full()
        .h(px(44.))
        .justify_start()
        .pl(px(pad))
        .gap(px(12.))
        .overflow_hidden()
        .child(
            type_line(text, 22., ink)
                .font_weight(FontWeight::NORMAL)
                .opacity(open)
                .whitespace_nowrap()
                .child("Settings"),
        )
        .on_click(cx.listener(|this, _, w, cx| {
            this.popup.open(Popup::Settings, w, cx, HOVER_MS);
            cx.notify();
        }));
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .h_full()
            .w(px(width))
            .bg(t.sidebar)
            .px(px(8. + 4. * open))
            .pt(px(10.))
            .pb(px(DOCK_BOTTOM))
            .overflow_hidden()
            .child(toggle)
            .child(div().h(px(14.)).flex_shrink_0())
            .child(scroller)
            .child(wheel)
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .h(px(DOCK_HEIGHT))
                    .child(settings),
            )
    }

    fn volume(&self, width: f32, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        let accent = pastel(self.scene.accent);
        let muted = self.muted || self.volume == 0;
        let symbol = if muted {
            Icon::Mute
        } else if self.volume < 50 {
            Icon::Quiet
        } else {
            Icon::Volume
        };
        let mute = button(
            "mute",
            if muted { "Unmute" } else { "Mute" },
            symbol,
            if muted { Kind::Selected } else { Kind::Plain },
            window,
            cx,
        )
        .w(px((width * 0.04).clamp(30., 40.)))
        .aria_selected(muted)
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            if this.volume == 0 {
                this.volume = 50;
                this.muted = false;
            } else {
                this.muted = !this.muted;
            }
            this.audio.set_volume(if this.muted {
                0.
            } else {
                this.volume as f32 / 100.
            });
            cx.notify();
        }));
        let value = if muted { 0. } else { self.volume as f32 / 100. };
        let bounds = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
        let area = bounds.clone();
        let (v, state) = lift("volume-hover", window, cx);
        let draw = canvas(
            move |b, _, _| area.set(b),
            move |b, _, w, _| {
                let line = point(b.origin.x, b.center().y - px(2.));
                let range = b.size.width;
                w.paint_quad(
                    fill(
                        Bounds::new(line, size(range, px(4.))),
                        t.muted.opacity(0.45),
                    )
                    .corner_radii(px(2.)),
                );
                w.paint_quad(
                    fill(Bounds::new(line, size(range * value, px(4.))), accent)
                        .corner_radii(px(2.)),
                );
                let knob = point(line.x + (range - px(12.)) * value, line.y - px(4.));
                w.paint_quad(
                    fill(Bounds::new(knob, size(px(12.), px(12.))), accent).corner_radii(px(6.)),
                );
            },
        )
        .size_full();
        let set = move |this: &mut Self, x: Pixels, cx: &mut Context<Self>| {
            let b = bounds.get();
            let percent = ((x - b.origin.x) / b.size.width.max(px(1.)) * 100.)
                .round()
                .clamp(0., 100.) as u8;
            if this.volume != percent || this.muted {
                this.muted = false;
                this.volume = percent;
                this.audio.set_volume(percent as f32 / 100.);
                cx.notify();
            }
        };
        let drag = set.clone();
        let release = set.clone();
        let slider = div()
            .id("volume")
            .role(Role::Slider)
            .aria_label("Volume")
            .accessibility_id("volume")
            .aria_numeric_value((100. * value) as f64)
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(100.)
            .aria_numeric_value_step(5.)
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .w(px((width * 0.083).clamp(60., 144.)))
            .h(px(40.))
            .px(px(4.))
            .border_2()
            .border_color(t.text.opacity(v * CONTROL))
            .rounded(px(CONTROL_RADIUS))
            .overflow_hidden()
            .on_hover(hover(state))
            .bg(t.text.opacity(v * DIVIDER))
            .active(move |s| s.bg(t.surface))
            .focus_visible(move |s| s.border_color(t.accent_primary))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.adjusting_volume = true;
                    set(this, e.position.x, cx);
                }),
            )
            .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
                if this.adjusting_volume && e.dragging() {
                    drag(this, e.position.x, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.adjusting_volume = false;
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseUpEvent, _, cx| {
                    if this.adjusting_volume {
                        this.adjusting_volume = false;
                        release(this, e.position.x, cx);
                    }
                }),
            )
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                let level = if this.muted { 0 } else { this.volume };
                this.volume = match e.keystroke.key.as_str() {
                    "left" | "down" => level.saturating_sub(5),
                    "right" | "up" => (level + 5).min(100),
                    "home" => 0,
                    "end" => 100,
                    _ => return,
                };
                this.muted = false;
                this.audio.set_volume(this.volume as f32 / 100.);
                cx.stop_propagation();
                cx.notify();
            }))
            .child(draw);
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .child(mute)
            .child(slider)
    }

    fn dock(&self, rail_w: f32, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        let vw = f32::from(window.viewport_size().width);
        let width = vw - rail_w - 2. * inset(vw);
        let button_size = (width * 0.036).clamp(30., 34.);
        let accent = pastel(self.scene.accent);
        let mut glass = self.scene.accent;
        glass.l = 0.125;
        glass.s *= 0.36;
        let spacing = (width * 0.012).clamp(8., 24.);
        let mut chassis = div()
            .id("dock-chassis")
            .occlude()
            .relative()
            .flex()
            .items_center()
            .w_full()
            .rounded(px(DOCK_RADIUS))
            .overflow_hidden()
            .h(px(DOCK_HEIGHT))
            .px(px(spacing.max(12.)))
            .gap(px(spacing))
            .bg(linear_gradient(
                180.,
                linear_color_stop(glass.opacity(0.98), 0.),
                linear_color_stop(t.elevated, 1.),
            ))
            .border_1()
            .border_color(t.white.opacity(0.12))
            .shadow(vec![shadow(t.black.opacity(0.38), 8., 22., 0.)]);
        let cur = self.scene.current.as_ref();
        let saved = cur.is_some_and(|c| self.scene.saved.iter().any(|s| s.video_id == c.video_id));
        let art = thumb(
            &self.covers,
            cur.map_or("", |c| c.thumbnail_url.as_str()),
            DOCK_ART,
            7.,
            t,
        );
        let title = cur
            .or_else(|| self.queue.peek())
            .map_or("Choose a song", |c| c.title.as_str());
        let artist = if self.scene.stream_error.is_some() {
            "Playback failed · Retry"
        } else if self.scene.stream_loading {
            "Connecting…"
        } else {
            cur.map_or(
                if self.queue.peek().is_some() {
                    "Up next"
                } else {
                    "Search to play"
                },
                |c| c.artist.as_str(),
            )
        };
        let meta = div()
            .id("dock-meta")
            .role(Role::Button)
            .aria_label("Now playing")
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .rounded(px(8.))
            .flex()
            .items_center()
            .gap(px(10.))
            .flex_shrink_0()
            .w(px((width * 0.19).clamp(146., 320.)))
            .hover(move |s| s.bg(t.white.opacity(0.07)))
            .focus_visible(move |s| s.bg(t.white.opacity(0.16)))
            .child(if cur.is_some() {
                art
            } else {
                art.flex().items_center().justify_center().child(icon(
                    Icon::Search,
                    t.secondary,
                    22.,
                ))
            })
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        type_line(16., 22., t.white)
                            .font_weight(FontWeight::BOLD)
                            .truncate()
                            .child(title.to_owned()),
                    )
                    .child(
                        type_line(13., 20., t.secondary)
                            .truncate()
                            .child(artist.to_owned()),
                    ),
            )
            .on_click(cx.listener(|this, _, w, cx| {
                if this.scene.current.is_some() {
                    this.set_fullscreen(true, w, cx)
                } else {
                    this.search(w, cx)
                }
            }));
        let save = button(
            "dock-like",
            if saved { "Unlike" } else { "Like song" },
            if saved { Icon::Saved } else { Icon::Heart },
            if cur.is_none() {
                Kind::Disabled
            } else {
                Kind::Plain
            },
            window,
            cx,
        )
        .size(px(32.))
        .aria_selected(saved)
        .on_click(cx.listener(|this, _, _, cx| {
            if let Some(tr) = this.scene.current.clone() {
                this.toggle_save(tr, cx)
            }
        }));
        let divider = || {
            div()
                .w(px(1.))
                .h(px(36.))
                .bg(t.white.opacity(0.15))
                .flex_shrink_0()
        };
        chassis = chassis
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .child(meta)
                    .child(save)
                    .child(
                        button(
                            "dock-add",
                            "Add to playlist",
                            Icon::Plus,
                            if cur.is_some() {
                                Kind::Plain
                            } else {
                                Kind::Disabled
                            },
                            window,
                            cx,
                        )
                        .size(px(30.))
                        .on_click(cx.listener(|this, _, w, cx| {
                            if this.scene.current.is_some() {
                                this.open_playlist_menu(true, w, cx)
                            }
                        })),
                    ),
            )
            .child(divider());
        let playing = self.scene.playing;
        let mut transport = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .gap(px(((width - 720.) * 0.032).clamp(2., 24.)));
        for (id, label, symbol, selected) in [
            ("random", "Shuffle", Icon::Shuffle, self.queue.shuffled),
            ("previous", "Previous track", Icon::Back, false),
            (
                "play",
                if playing { "Pause" } else { "Play" },
                if playing { Icon::Pause } else { Icon::Play },
                false,
            ),
            ("next", "Next track", Icon::Next, false),
            (
                "repeat",
                match self.repeat {
                    Repeat::Off => "Repeat all",
                    Repeat::All => "Repeat one",
                    Repeat::One => "Turn repeat off",
                },
                if self.repeat == Repeat::One {
                    Icon::RepeatOne
                } else {
                    Icon::Repeat
                },
                self.repeat != Repeat::Off,
            ),
        ] {
            let kind = if id == "play" {
                Kind::Primary
            } else if cur.is_none() && matches!(id, "previous" | "next") {
                Kind::Disabled
            } else if selected {
                Kind::Selected
            } else {
                Kind::Plain
            };
            let mut key = button(id, label, symbol, kind, window, cx).aria_selected(selected);
            if id == "play" {
                key = key.size(px(42.)).bg(accent).hover(move |s| s.bg(t.white));
            } else {
                key = key.size(px(button_size));
            }
            transport =
                transport.child(key.on_click(cx.listener(move |this, _, w, cx| match id {
                    "play" if this.scene.current.is_none() && this.queue.upcoming.is_empty() => {
                        this.search(w, cx)
                    }
                    "random" => this.shuffle(cx),
                    "previous" => this.advance(false, cx),
                    "play" => this.toggle(cx),
                    "next" => this.advance(true, cx),
                    _ => {
                        this.repeat = match this.repeat {
                            Repeat::Off => Repeat::All,
                            Repeat::All => Repeat::One,
                            Repeat::One => Repeat::Off,
                        };
                        cx.notify();
                    }
                })));
        }
        chassis = chassis
            .child(transport)
            .child(divider())
            .child(
                div().flex_1().min_w(px(0.)).h(px(48.)).child(
                    self.scrubber
                        .clone()
                        .cached(StyleRefinement::default().size_full()),
                ),
            )
            .child(divider());
        let mut extra = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(((width - 700.) * 0.018).clamp(2., 8.)));
        for (id, label, symbol, panel) in [
            ("lyrics", "Lyrics", Icon::Lyrics, Panel::Lyrics),
            ("queue", "Up next", Icon::Queue, Panel::Queue),
        ] {
            let active = self.panel.showing(panel);
            extra = extra.child(
                button(
                    id,
                    label,
                    symbol,
                    if active { Kind::Selected } else { Kind::Plain },
                    window,
                    cx,
                )
                .size(px(button_size))
                .aria_selected(active)
                .on_click(cx.listener(move |this, _, w, cx| this.toggle_panel(panel, w, cx))),
            );
        }
        extra = extra.child(self.volume(width, window, cx)).child(
            button(
                "expand-player",
                "Expand player",
                Icon::Expand,
                Kind::Plain,
                window,
                cx,
            )
            .size(px(button_size))
            .on_click(cx.listener(|this, _, w, cx| this.set_fullscreen(true, w, cx))),
        );
        div()
            .absolute()
            .left(px(rail_w + inset(vw)))
            .right(px(inset(vw)))
            .bottom(px(DOCK_BOTTOM))
            .child(chassis.child(extra))
    }

    fn settings_controls(
        &self,
        prefix: &'static str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = cx.theme();
        let reduced = cx.reduce_motion();
        let mut q_row = div().flex().flex_wrap().gap(px(6.));
        for q in [AudioQuality::Auto, AudioQuality::High, AudioQuality::Saver] {
            let active = self.settings.quality == q;
            let label = q.label();
            let id = match (prefix, q) {
                ("fs", AudioQuality::Auto) => "fs-q-auto",
                ("fs", AudioQuality::High) => "fs-q-high",
                ("fs", AudioQuality::Saver) => "fs-q-saver",
                (_, AudioQuality::Auto) => "pop-q-auto",
                (_, AudioQuality::High) => "pop-q-high",
                (_, AudioQuality::Saver) => "pop-q-saver",
            };
            q_row = q_row.child(
                div()
                    .id(id)
                    .role(Role::Button)
                    .aria_selected(active)
                    .h(px(30.))
                    .px(px(10.))
                    .rounded(px(15.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .border_1()
                    .border_color(if active {
                        t.accent_primary.opacity(0.55)
                    } else {
                        t.white.opacity(LIP)
                    })
                    .bg(if active {
                        t.accent_primary.opacity(0.16)
                    } else {
                        t.text.opacity(DIVIDER)
                    })
                    .hover(move |s| s.bg(t.text.opacity(LIP)))
                    .child(
                        type_line(12., 16., if active { t.accent_primary } else { t.text })
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(label),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.set_quality(q, cx))),
            );
        }

        let autoplay = self.settings.autoplay_radio;
        let auto_id = if prefix == "fs" {
            "fs-autoplay"
        } else {
            "pop-autoplay"
        };
        let motion_id = if prefix == "fs" {
            "fs-motion"
        } else {
            "motion"
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(type_line(12., 16., t.secondary).child("Audio quality"))
                    .child(q_row),
            )
            .child(
                button(
                    auto_id,
                    "Autoplay radio",
                    Icon::Refresh,
                    if autoplay {
                        Kind::Selected
                    } else {
                        Kind::Plain
                    },
                    w,
                    cx,
                )
                .aria_selected(autoplay)
                .w_full()
                .justify_start()
                .px(px(10.))
                .gap(px(8.))
                .child(
                    type_line(13., 20., if autoplay { t.accent_primary } else { t.text })
                        .flex_1()
                        .child("Autoplay radio"),
                )
                .child(
                    type_line(11., 16., t.secondary)
                        .font(numbers())
                        .child(if autoplay { "ON" } else { "OFF" }),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.set_autoplay(!this.settings.autoplay_radio, cx)
                })),
            )
            .child(
                button(
                    motion_id,
                    "Reduce motion",
                    if reduced { Icon::Reduced } else { Icon::Motion },
                    if reduced { Kind::Selected } else { Kind::Plain },
                    w,
                    cx,
                )
                .aria_selected(reduced)
                .w_full()
                .justify_start()
                .px(px(10.))
                .gap(px(8.))
                .child(
                    type_line(13., 20., if reduced { t.accent_primary } else { t.text })
                        .flex_1()
                        .child("Reduce motion"),
                )
                .child(
                    type_line(11., 16., t.secondary)
                        .font(numbers())
                        .child(if reduced { "ON" } else { "OFF" }),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    let active = cx.reduce_motion();
                    cx.set_reduce_motion(!active);
                    this.sync_stage(cx);
                })),
            )
            .when(!self.listening.plays.is_empty(), |menu| {
                menu.child(
                    button(
                        if prefix == "fs" {
                            "fs-clear-history"
                        } else {
                            "clear-history"
                        },
                        "Clear listening history",
                        Icon::Trash,
                        Kind::Plain,
                        w,
                        cx,
                    )
                    .w_full()
                    .justify_start()
                    .px(px(10.))
                    .gap(px(8.))
                    .child(type_line(13., 20., t.text).child("Clear listening history"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.listening = Listening::default();
                        this.scene.recent.clear();
                        this.update_mix(cx);
                    })),
                )
            })
    }

    fn toggle_fs_pane(&mut self, pane: FsPane, cx: &mut Context<Self>) {
        self.fs_pane = if self.fs_pane == Some(pane) {
            None
        } else {
            Some(pane)
        };
        self.retained_pane = pane;
        self.pane_width.aim(
            [if self.fs_pane.is_some() { 1. } else { 0. }],
            Instant::now(),
            420,
        );
        if self.fs_pane == Some(FsPane::Lyrics)
            && let Some(track) = self.scene.current.clone()
        {
            self.fetch_lyrics(&track, cx);
        }
        cx.notify();
    }

    fn lyric_content(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        if let Some(sheet) = &self.lyrics_text {
            let owner = cx.weak_entity();
            return crate::lyrics::lyric_lines(
                sheet,
                &mut self.lyric_scroll,
                w,
                cx,
                move |at, _, cx| {
                    let _ = owner.update(cx, |this, cx| {
                        let duration = this.audio.state.duration_ms.load(Ordering::Acquire);
                        if duration > 0 {
                            this.audio.seek(at.min(duration) as f32 / 1000.);
                            this.scrubber.update(cx, |_, cx| cx.notify());
                        }
                    });
                },
            );
        }
        let msg = if self.scene.current.is_none() {
            "Choose a song to see lyrics."
        } else if self.lyrics_loading {
            "Loading lyrics…"
        } else {
            "Lyrics aren’t available for this track."
        };
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .child(type_line(17., 26., t.secondary).text_center().child(msg))
    }

    fn fullscreen_player(
        &mut self,
        p: f32,
        rail_w: f32,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = cx.theme();
        let vw = f32::from(w.viewport_size().width);
        let vh = f32::from(w.viewport_size().height);
        let accent = self.scene.accent;
        let content_alpha = ((p - 0.14) / 0.52).clamp(0., 1.);
        let [split] = motion(&mut self.pane_width, w, cx);
        let pane_width = (vw * 0.435).clamp(376., 820.);
        let margin = (vw * 0.04).clamp(24., 100.);
        let art_side = (vh * 0.40).min(vh - 382.).clamp(184., 400.);
        let morphed_art = DOCK_ART + (art_side - DOCK_ART) * p;

        // Interpolate from the exact resting dock rectangle to the full viewport.
        let dock_left = rail_w + inset(vw);
        let dock_right = inset(vw);
        let mut shell = div()
            .id("fullscreen-overlay")
            .occlude()
            .absolute()
            .left(px(dock_left * (1. - p)))
            .right(px(dock_right * (1. - p)))
            .bottom(px(DOCK_BOTTOM * (1. - p)))
            .h(px(DOCK_HEIGHT + (vh - DOCK_HEIGHT) * p))
            .rounded(px(DOCK_RADIUS * (1. - p)))
            .overflow_hidden()
            .bg(t.surface)
            .border_1()
            .border_color(t.white.opacity(LIP * (1. - p)))
            .shadow(vec![
                shadow(t.black.opacity(0.32 * p), 12., 32., 0.),
                shadow(accent.opacity(0.28), 8., 28., -2.),
            ]);

        if let Some(cur) = &self.scene.current
            && let Some(light) = self.glows.get(&cur.thumbnail_url)
        {
            shell = shell.child(
                img(light.frost.clone())
                    .id("fs-glow")
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(ObjectFit::Fill)
                    .opacity(p),
            );
        }

        shell = shell.child(div().absolute().inset_0().bg(linear_gradient(
            165.,
            linear_color_stop(t.white.opacity(0.045), 0.),
            linear_color_stop(t.black.opacity(0.43), 1.),
        )));
        // Top header bar (collapse, source label, Lyrics / Up next / Settings pills)
        let mut header = div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .h(px(56.))
            .px(px(24.))
            .flex_shrink_0()
            .opacity(content_alpha)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        button(
                            "fs-collapse",
                            "Minimize full screen",
                            Icon::ChevronDown,
                            Kind::Plain,
                            w,
                            cx,
                        )
                        .size(px(36.))
                        .rounded(px(18.))
                        .bg(t.white.opacity(0.06))
                        .on_click(cx.listener(|this, _, w, cx| this.set_fullscreen(false, w, cx))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                type_line(11., 14., t.secondary)
                                    .font(numbers())
                                    .child("NOW PLAYING"),
                            )
                            .child(type_line(13., 18., t.text).truncate().child(
                                if self.scene.queue_label.is_empty() {
                                    self.session.name()
                                } else {
                                    self.scene.queue_label.clone()
                                },
                            )),
                    ),
            );

        let mut tabs = div().flex().items_center().gap(px(6.));
        for (id, label, symbol, pane) in [
            (
                "fs-tab-lyrics",
                if self.fs_pane == Some(FsPane::Lyrics) {
                    "Hide lyrics"
                } else {
                    "Show lyrics"
                },
                Icon::Lyrics,
                FsPane::Lyrics,
            ),
            ("fs-tab-queue", "Up next", Icon::Queue, FsPane::Queue),
            (
                "fs-tab-settings",
                "Settings",
                Icon::Settings,
                FsPane::Settings,
            ),
        ] {
            let active = self.fs_pane == Some(pane);
            tabs = tabs.child(
                button(
                    id,
                    label,
                    symbol,
                    if active { Kind::Selected } else { Kind::Plain },
                    w,
                    cx,
                )
                .h(px(34.))
                .w(px(if pane == FsPane::Lyrics { 132. } else { 108. }))
                .rounded(px(17.))
                .gap(px(6.))
                .border_1()
                .border_color(t.white.opacity(if active { 0.24 } else { 0.10 }))
                .child(if vw >= 900. {
                    div().child(
                        type_line(12., 16., if active { t.accent_primary } else { t.text })
                            .child(label),
                    )
                } else {
                    div()
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_fs_pane(pane, cx);
                })),
            );
        }
        header = header.child(tabs);

        let cur_opt = self.scene.current.clone();
        let saved = cur_opt
            .as_ref()
            .is_some_and(|c| self.scene.saved.iter().any(|s| s.video_id == c.video_id));
        let cover_url = cur_opt
            .as_ref()
            .map(|c| c.thumbnail_url.as_str())
            .unwrap_or("");
        let art = thumb(&self.covers, cover_url, morphed_art, 14., t)
            .relative()
            .shadow(vec![
                shadow(t.black.opacity(0.55), 14., 28., 0.),
                shadow(accent.opacity(0.52), 10., 40., 2.),
            ])
            .child(t.sheen(14.))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(14.))
                    .border_1()
                    .border_color(t.white.opacity(0.24)),
            );

        let badge = if self.scene.stream_loading {
            "BUFFERING".to_string()
        } else if !self.scene.format_label.is_empty() {
            self.scene.format_label.clone()
        } else {
            self.settings.quality.label().to_uppercase()
        };

        let mut center = div()
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .right(px((pane_width + margin) * split))
            .min_w(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px(px(32.))
            .gap(px(if vh < 740. { 8. } else { 15. }))
            .child(art)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .max_w(px((vw - (pane_width + margin) * split - 80.).min(620.)))
                    .opacity(content_alpha)
                    .child(
                        type_line(if vw < 1120. { 28. } else { 34. }, 42., t.text)
                            .font_weight(FontWeight::BOLD)
                            .truncate()
                            .child(
                                cur_opt
                                    .as_ref()
                                    .map(|c| c.title.clone())
                                    .unwrap_or_else(|| "Nothing playing".into()),
                            ),
                    )
                    .child(
                        type_line(16., 22., t.secondary)
                            .font_weight(FontWeight::SEMIBOLD)
                            .mt(px(4.))
                            .truncate()
                            .child(
                                cur_opt
                                    .as_ref()
                                    .map(|c| c.artist.clone())
                                    .unwrap_or_default(),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .mt(px(10.))
                            .child(
                                type_line(11., 16., t.text)
                                    .font(numbers())
                                    .border_1()
                                    .border_color(t.white.opacity(0.20))
                                    .rounded(px(10.))
                                    .bg(t.white.opacity(0.08))
                                    .px(px(8.))
                                    .h(px(22.))
                                    .flex()
                                    .items_center()
                                    .child(badge),
                            )
                            .child({
                                let mut fav = button(
                                    "fs-save",
                                    if saved { "Saved" } else { "Save track" },
                                    if saved { Icon::Saved } else { Icon::Heart },
                                    if saved { Kind::Selected } else { Kind::Plain },
                                    w,
                                    cx,
                                )
                                .size(px(30.))
                                .rounded(px(15.));
                                if let Some(track) = cur_opt.clone() {
                                    fav = fav.on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_save(track.clone(), cx)
                                    }));
                                }
                                fav
                            })
                            .child(
                                button(
                                    "fs-add-playlist",
                                    "Add to playlist",
                                    Icon::Plus,
                                    Kind::Plain,
                                    w,
                                    cx,
                                )
                                .size(px(30.))
                                .on_click(cx.listener(
                                    |this, _, w, cx| this.open_playlist_menu(true, w, cx),
                                )),
                            ),
                    ),
            );

        if let Some(err) = &self.scene.stream_error {
            center = center.child(
                type_line(12., 16., rgb(0xFF9E8A).into())
                    .opacity(content_alpha)
                    .child(format!("Playback error: {err}")),
            );
        }

        // Scrubber lives in fullscreen when expanded (single mount per frame).
        center = center.child(
            div()
                .w_full()
                .max_w(px(640.))
                .h(px(48.))
                .opacity(content_alpha)
                .child(
                    self.scrubber
                        .clone()
                        .cached(StyleRefinement::default().size_full()),
                ),
        );

        let transport = div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(14.))
            .opacity(content_alpha)
            .child(
                button(
                    "fs-shuffle",
                    "Shuffle",
                    Icon::Shuffle,
                    if self.queue.shuffled {
                        Kind::Selected
                    } else {
                        Kind::Plain
                    },
                    w,
                    cx,
                )
                .size(px(38.))
                .on_click(cx.listener(|this, _, _, cx| this.shuffle(cx))),
            )
            .child(
                button("fs-prev", "Previous track", Icon::Back, Kind::Plain, w, cx)
                    .size(px(44.))
                    .on_click(cx.listener(|this, _, _, cx| this.advance(false, cx))),
            )
            .child(
                button(
                    "fs-play",
                    if self.scene.playing { "Pause" } else { "Play" },
                    if self.scene.playing {
                        Icon::Pause
                    } else {
                        Icon::Play
                    },
                    Kind::Primary,
                    w,
                    cx,
                )
                .size(px(58.))
                .bg(pastel(accent))
                .rounded(px(29.))
                .shadow(t.halo(accent))
                .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
            )
            .child(
                button("fs-next", "Next track", Icon::Next, Kind::Plain, w, cx)
                    .size(px(44.))
                    .on_click(cx.listener(|this, _, _, cx| this.advance(true, cx))),
            )
            .child(
                button(
                    "fs-repeat",
                    "Repeat",
                    if self.repeat == Repeat::One {
                        Icon::RepeatOne
                    } else {
                        Icon::Repeat
                    },
                    if self.repeat != Repeat::Off {
                        Kind::Selected
                    } else {
                        Kind::Plain
                    },
                    w,
                    cx,
                )
                .size(px(38.))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.repeat = match this.repeat {
                        Repeat::Off => Repeat::All,
                        Repeat::All => Repeat::One,
                        Repeat::One => Repeat::Off,
                    };
                    cx.notify();
                })),
            );

        center = center.child(transport).child(
            div()
                .opacity(content_alpha)
                .mt(px(4.))
                .child(self.volume(vw, w, cx)),
        );

        let mut body = div()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .child(center);
        if split > 0.001 && content_alpha > 0.05 {
            let pane = self.retained_pane;
            let title = match pane {
                FsPane::Lyrics => "Lyrics",
                FsPane::Queue => "Up next",
                FsPane::Settings => "Playback settings",
            };
            let vertical = (vh * 0.075).clamp(28., 112.);
            let mut side = t
                .glass(t.white.opacity(0.065), 26., None)
                .absolute()
                .top(px(vertical * 0.6))
                .bottom(px(vertical))
                .right(px(margin - 44. * (1. - split)))
                .w(px(pane_width))
                .p(px((vw * 0.022).clamp(22., 44.)))
                .flex()
                .flex_col()
                .opacity(content_alpha * split)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .mb(px(16.))
                        .child(
                            type_line(23., 30., t.text)
                                .font_weight(FontWeight::BOLD)
                                .child(title),
                        )
                        .child(
                            button(
                                "fs-close-pane",
                                "Close panel",
                                Icon::Close,
                                Kind::Plain,
                                w,
                                cx,
                            )
                            .size(px(30.))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if this.fs_pane == Some(pane) {
                                        this.toggle_fs_pane(pane, cx)
                                    }
                                },
                            )),
                        ),
                );
            side = match pane {
                FsPane::Settings => side
                    .child(self.settings_controls("fs", w, cx))
                    .child(div().my(px(16.)).h(px(1.)).bg(t.text.opacity(CONTROL)))
                    .child(type_line(12., 18., t.secondary).child(
                        "Shortcuts: Space play/pause · ←/→ seek · Ctrl+K search · Esc exit",
                    )),
                FsPane::Lyrics => side.child(self.lyric_content(w, cx)),
                FsPane::Queue => {
                    let covers = self.covers.clone();
                    let owner = cx.weak_entity();
                    let len = self.queue.upcoming.len();
                    if len == 0 {
                        side.child(
                            type_line(14., 20., t.secondary).child("No upcoming tracks yet."),
                        )
                    } else {
                        side.child(
                            uniform_list("fs-queue", len, move |range, _, cx| {
                                let Some(shell) = owner.upgrade() else {
                                    return vec![];
                                };
                                let items = &shell.read(cx).queue.upcoming;
                                range
                                    .map(|i| {
                                        let (key, tr) = items[i].clone();
                                        let owner = owner.clone();
                                        let handle = owner.clone();
                                        let controls = queue_actions(i, len, t, move |edit, cx| {
                                            let _ = handle.update(cx, |this, cx| {
                                                this.edit_queue(i, edit, cx)
                                            });
                                        });
                                        div()
                                            .id(("fs-q-item", key))
                                            .w_full()
                                            .role(Role::Button)
                                            .aria_label(tr.title.clone())
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .h(px(48.))
                                            .px(px(6.))
                                            .rounded(px(8.))
                                            .hover(move |s| s.bg(t.text.opacity(CONTROL)))
                                            .child(thumb(&covers, &tr.thumbnail_url, 36., 4., t))
                                            .child(track_text(&tr, t.text, t))
                                            .child(controls)
                                            .on_click(move |_, _, cx| {
                                                let _ = owner.update(cx, |this, cx| {
                                                    let cur = this.scene.current.clone();
                                                    if let Some(track) = this.queue.take(i, cur) {
                                                        this.load_and_play(track, false, cx);
                                                    }
                                                });
                                            })
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .track_scroll(&self.fs_queue_scroll)
                            .flex_1()
                            .w_full()
                            .min_h(px(0.)),
                        )
                    }
                }
            };
            if pane == FsPane::Queue {
                side = side.child(smooth_scroll(
                    "fullscreen-queue-wheel",
                    self.fs_queue_scroll.0.borrow().base_handle.clone(),
                    w,
                    cx,
                ));
            }
            body = body.child(side);
        }

        shell.child(
            div()
                .relative()
                .size_full()
                .flex()
                .flex_col()
                .child(header)
                .child(body),
        )
    }

    fn drawer(&mut self, panel: Panel, v: f32, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        let mut body = t
            .glass(t.recessed, PANEL_RADIUS, None)
            .absolute()
            .occlude()
            .right(px(-DRAWER * (1. - v)))
            .top_0()
            .bottom(px(DOCK_LANE))
            .w(px(DRAWER))
            .opacity(v)
            .flex()
            .flex_col()
            .p(px(16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .mb(px(20.))
                    .child(type_line(28., 36., t.text).font_family(SERIF).child(
                        if panel == Panel::Queue {
                            "Up next"
                        } else {
                            "Lyrics"
                        },
                    ))
                    .child(
                        button(
                            "close-panel",
                            "Close panel",
                            Icon::Close,
                            Kind::Plain,
                            w,
                            cx,
                        )
                        .size(px(32.))
                        .on_click(
                            cx.listener(move |this, _, w, cx| this.toggle_panel(panel, w, cx)),
                        ),
                    ),
            )
            .child(type_line(13., 20., t.secondary).mb(px(8.)).child(
                if self.scene.current.is_none() {
                    "Choose a song or press Play to start the queue"
                } else if self.scene.stream_loading {
                    "Loading…"
                } else if self.scene.playing {
                    "Now playing"
                } else {
                    "Paused"
                },
            ));
        if let Some(cur) = &self.scene.current {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(thumb(&self.covers, &cur.thumbnail_url, 48., 8., t))
                    .child(track_text(cur, t.accent_primary, t)),
            );
        }
        body = body.child(div().my(px(20.)).h(px(1.)).bg(t.text.opacity(CONTROL)));

        if panel == Panel::Lyrics {
            return body.child(self.lyric_content(w, cx));
        }

        let covers = self.covers.clone();
        let owner = cx.weak_entity();
        let len = self.queue.upcoming.len();
        body = body.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .mb(px(8.))
                .child(
                    type_line(13., 20., t.secondary)
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .child(if self.scene.current.is_none() {
                            "Your queue".into()
                        } else if self.scene.queue_label.is_empty() {
                            format!("Next from {}", self.session.name())
                        } else {
                            self.scene.queue_label.clone()
                        }),
                )
                .child(
                    type_line(12., 16., t.secondary)
                        .font(numbers())
                        .child(len.to_string()),
                )
                .when(len > 0, |row| {
                    row.child(
                        div()
                            .id("clear-queue")
                            .cursor_pointer()
                            .px(px(6.))
                            .rounded(px(6.))
                            .hover(move |s| s.bg(t.text.opacity(HOVER)))
                            .child(type_line(13., 22., t.text).child("Clear"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.radio_seq += 1;
                                this.scene.radio_loading = false;
                                this.queue.clear_upcoming();
                                this.sync_stage(cx);
                            })),
                    )
                }),
        );
        if len == 0 {
            return body
                .child(type_line(14., 20., t.secondary).child("No more tracks in the queue."));
        }
        body.child(
            uniform_list("queue-tracks", len, move |range, _, cx| {
                let Some(shell) = owner.upgrade() else {
                    return vec![];
                };
                let items = &shell.read(cx).queue.upcoming;
                range
                    .map(|i| {
                        let (key, tr) = items[i].clone();
                        let owner = owner.clone();
                        let handle = owner.clone();
                        let controls = queue_actions(i, len, t, move |edit, cx| {
                            let _ = handle.update(cx, |this, cx| this.edit_queue(i, edit, cx));
                        });
                        div()
                            .id(("entry", key))
                            .w_full()
                            .role(Role::Button)
                            .aria_label(tr.title.clone())
                            .focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .h(px(48.))
                            .px(px(4.))
                            .rounded(px(8.))
                            .border_2()
                            .border_color(t.text.opacity(0.))
                            .hover(move |s| s.bg(t.text.opacity(CONTROL)))
                            .active(move |s| s.bg(t.text.opacity(HOVER)))
                            .focus_visible(move |s| s.border_color(t.accent_primary))
                            .child(thumb(&covers, &tr.thumbnail_url, 36., 4., t))
                            .child(track_text(&tr, t.text, t))
                            .child(controls)
                            .on_key_down(nav_arrows)
                            .on_click(move |_, w, cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    let cur = this.scene.current.clone();
                                    if let Some(track) = this.queue.take(i, cur) {
                                        this.focus.focus(w, cx);
                                        this.load_and_play(track, false, cx);
                                    }
                                });
                            })
                    })
                    .collect::<Vec<_>>()
            })
            .track_scroll(&self.queue_scroll)
            .w_full()
            .h(px((((f32::from(w.viewport_size().height)
                - TOP
                - DOCK_LANE
                - 236.)
                / 48.)
                .floor()
                .max(0.))
                * 48.))
            .min_h(px(0.)),
        )
        .child(smooth_scroll(
            "queue-wheel",
            self.queue_scroll.0.borrow().base_handle.clone(),
            w,
            cx,
        ))
    }

    fn search_page(&self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        let pad = inset(f32::from(w.viewport_size().width));
        let tint = pastel(self.scene.accent);
        let target = self.add_target.and_then(|i| self.scene.playlists.get(i));
        let empty = self.search_results.is_empty();
        let status = if let Some(err) = self.playlist_error.filter(|_| target.is_some()) {
            err.to_string()
        } else if self.search_error {
            "Online search unavailable. Press Enter to retry.".into()
        } else if self.search_loading {
            if empty {
                "Searching…".into()
            } else {
                "Checking online…".into()
            }
        } else if empty && self.input.read(cx).value().is_empty() {
            "Type a song or artist above".into()
        } else if empty {
            "No matches. Try another title or artist.".into()
        } else if target.is_some() {
            "Enter to add".into()
        } else if self.search_filter != Filter::Songs {
            "Enter to open".into()
        } else {
            format!(
                "{} {}",
                self.search_results.len(),
                if self.search_results.len() == 1 {
                    "song"
                } else {
                    "songs"
                }
            )
        };
        let mut filters = div().flex().gap(px(8.));
        if target.is_none() {
            for (i, filter) in [Filter::Songs, Filter::Artists, Filter::Albums]
                .into_iter()
                .enumerate()
            {
                let active = self.search_filter == filter;
                filters = filters.child(
                    div()
                        .id(("filter", i))
                        .role(Role::Button)
                        .aria_label(filter.label())
                        .aria_selected(active)
                        .focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .rounded(px(16.))
                        .px(px(16.))
                        .py(px(6.))
                        .bg(if active { tint } else { t.white.opacity(0.08) })
                        .hover(move |s| s.bg(if active { tint } else { t.white.opacity(0.15) }))
                        .child(
                            type_line(13., 18., if active { t.surface } else { t.text })
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(filter.label()),
                        )
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.search_filter = filter;
                            this.schedule_search_now(cx);
                            this.input.update(cx, |s, cx| s.focus(w, cx));
                        })),
                );
            }
        }

        let heading = if let Some(l) = target {
            format!("Add to {}", l.name)
        } else {
            format!("Results for “{}”", self.input.read(cx).value().trim())
        };
        let mut page = div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .pt(px(10.))
            .pl(px(pad))
            .pr(px(pad + if self.panel.visible { DRAWER + 8. } else { 0. }))
            .pb(px(DOCK_LANE))
            .child(
                type_line(27., 36., t.text)
                    .font_weight(FontWeight::BOLD)
                    .truncate()
                    .child(heading),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .mt(px(12.))
                    .mb(px(16.))
                    .gap(px(10.))
                    .child(filters)
                    .child(type_line(14., 20., t.secondary).truncate().child(status)),
            );
        let mut results = div()
            .id("search-hits")
            .flex_1()
            .min_h(px(0.))
            .track_scroll(&self.search_scroll)
            .overflow_y_scroll();
        for (i, tr) in self.search_results.iter().enumerate() {
            let buttons = match tr {
                Hit::Song(song) if target.is_none() => {
                    let handle = cx.weak_entity();
                    let song = song.clone();
                    Some(song_actions(t, move |next, w, cx| {
                        let _ =
                            handle.update(cx, |this, cx| this.enqueue(song.clone(), next, w, cx));
                    }))
                }
                _ => None,
            };
            let pick = tr.clone();
            let selected = i == self.result;
            let playing = self.scene.playing
                && self
                    .scene
                    .current
                    .as_ref()
                    .is_some_and(|t| t.video_id == tr.id());
            let top = i == 0;
            let size = if top { 92. } else { 46. };
            let dur = match tr {
                Hit::Song(track) if track.duration > 0. => timestamp(track.duration, false),
                _ => String::new(),
            };
            let added = target.is_some_and(|l| l.tracks.iter().any(|t| t.video_id == tr.id()));
            let action = if target.is_some() {
                Icon::Plus
            } else if self.search_filter != Filter::Songs {
                Icon::NextPage
            } else if playing {
                Icon::Pause
            } else {
                Icon::Play
            };
            let mut text = div().flex_1().min_w(px(0.));
            if top {
                text = text.child(
                    type_line(12., 18., tint)
                        .font_weight(FontWeight::BOLD)
                        .mb(px(4.))
                        .child("Top result"),
                );
            }
            results = results.child(
                div()
                    .id(("result", i))
                    .role(Role::Button)
                    .aria_label(tr.title().to_string())
                    .aria_selected(selected)
                    .h(px(if top { 124. } else { 62. }))
                    .mb(px(if top { 10. } else { 2. }))
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .px(px(16.))
                    .rounded(px(if top { 14. } else { 8. }))
                    .cursor_pointer()
                    .bg(tint.opacity(if selected {
                        0.16
                    } else if top {
                        0.08
                    } else {
                        0.
                    }))
                    .hover(move |s| s.bg(t.white.opacity(0.12)))
                    .child(thumb(
                        &self.covers,
                        tr.url(),
                        size,
                        if self.search_filter == Filter::Artists {
                            size * 0.5
                        } else {
                            7.
                        },
                        t,
                    ))
                    .child(
                        text.child(
                            type_line(
                                if top { 24. } else { 16. },
                                if top { 31. } else { 22. },
                                if playing { tint } else { t.text },
                            )
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(tr.title().to_string()),
                        )
                        .child(
                            type_line(if top { 15. } else { 14. }, 20., t.secondary)
                                .truncate()
                                .child(tr.subtitle()),
                        ),
                    )
                    .children(buttons)
                    .child(
                        type_line(13., 18., t.secondary)
                            .font(numbers())
                            .child(if added { "Added".into() } else { dur }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(40.))
                            .rounded(px(20.))
                            .bg(tint.opacity(if top { 1. } else { 0. }))
                            .child(icon(
                                action,
                                if top { t.surface } else { t.text },
                                if top { 22. } else { 18. },
                            )),
                    )
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.result = i;
                        this.pick_result(pick.clone(), w, cx)
                    })),
            );
        }
        if !empty {
            page = page.child(results).child(smooth_scroll(
                SharedString::from(format!("results-{}", self.search_seq)),
                self.search_scroll.clone(),
                w,
                cx,
            ));
        }
        page
    }

    fn popup_view(&self, popup: Popup, v: f32, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        let base = div()
            .absolute()
            .occlude()
            .bg(t.floating_overlay)
            .border_1()
            .border_color(t.text.opacity(LIP))
            .rounded(px(16.))
            .overflow_hidden()
            .p(px(12.));
        let menu = if matches!(popup, Popup::Playlist | Popup::DeletePlaylist) {
            self.playlist_menu(base, w, cx, popup == Popup::DeletePlaylist)
        } else {
            base.left(px(12.))
                .bottom(px(DOCK_LANE))
                .w(px(280.))
                .child(
                    type_line(13., 20., t.secondary)
                        .mb(px(10.))
                        .child("Settings"),
                )
                .child(self.settings_controls("pop", w, cx))
        };
        div()
            .absolute()
            .inset_0()
            .opacity(v)
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(t
                        .black
                        .opacity(if popup != Popup::Settings { 0.42 } else { 0. }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, w, cx| {
                            this.popup.close(w, cx, HOVER_MS);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ),
            )
            .child(menu)
    }

    fn shortcuts(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let key = e.keystroke.key.as_str();
        if key == "escape" && self.popup.visible {
            self.popup.close(w, cx, HOVER_MS);
            cx.notify();
        } else if key == "enter" && self.popup.showing(Popup::Playlist) {
            self.create_playlist(w, cx);
        } else if key == "escape" && self.fullscreen_open {
            self.set_fullscreen(false, w, cx);
        } else if key == "escape" && self.panel.visible {
            self.panel.close(w, cx, RAIL_MS);
            self.sync_stage(cx);
        } else if key == "k" && e.keystroke.modifiers.control {
            self.search(w, cx);
        } else if key == "escape"
            && (self.search_active || self.input.focus_handle(cx).is_focused(w))
        {
            self.clear_search(w, cx);
        } else if self.search_active
            && !self.popup.visible
            && !self.fullscreen_open
            && self.input.focus_handle(cx).is_focused(w)
        {
            match key {
                "up" => self.result = self.result.saturating_sub(1),
                "down" => {
                    self.result =
                        (self.result + 1).min(self.search_results.len().saturating_sub(1));
                }
                "enter" => {
                    if self.search_error {
                        self.schedule_search(cx);
                    } else if let Some(tr) = self.search_results.get(self.result).cloned() {
                        self.pick_result(tr, w, cx);
                    }
                }
                _ => return,
            }
            if matches!(key, "up" | "down") {
                self.search_scroll.scroll_to_item(self.result);
            }
            cx.notify();
        } else {
            return;
        }
        cx.stop_propagation();
    }
}

fn track_id_check(current: &Option<Track>) -> &str {
    current.as_ref().map(|t| t.video_id.as_str()).unwrap_or("")
}

fn nav_arrows(e: &KeyDownEvent, w: &mut Window, cx: &mut App) {
    match e.keystroke.key.as_str() {
        "down" => w.focus_next(cx),
        "up" => w.focus_prev(cx),
        _ => return,
    }
    cx.stop_propagation();
}

fn toggle_maximized(window: &Window) {
    // gpui-fast 0.1.25 only maximizes on Windows, even when already maximized.
    #[cfg(target_os = "windows")]
    if window.is_maximized() {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::UI::WindowsAndMessaging::{SW_RESTORE, ShowWindowAsync};

        if let Ok(handle) = HasWindowHandle::window_handle(window)
            && let RawWindowHandle::Win32(win) = handle.as_raw()
        {
            // SAFETY: the borrowed handle belongs to this live GPUI window.
            unsafe { ShowWindowAsync(win.hwnd.get() as _, SW_RESTORE) };
        }
        return;
    }
    window.zoom_window();
}

fn greeting() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let part = match (seconds + 19800) / 3600 % 24 {
        5..=11 => "morning",
        12..=16 => "afternoon",
        _ => "evening",
    };
    let name = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_default();
    if name.is_empty() {
        format!("Good {part}")
    } else {
        format!("Good {part}, {name}")
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let [fs_p] = motion(&mut self.fullscreen_progress, window, cx);
        let top = self.titlebar(window, cx);
        let [open] = motion(&mut self.width, window, cx);
        let rail_w = rail_width(f32::from(window.viewport_size().width), open);
        let rail = self.rail(open, rail_w, window, cx);
        let [enter] = motion(&mut self.page_enter, window, cx);
        let stage = if self.search_active {
            self.search_page(window, cx).into_any_element()
        } else {
            self.stage
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element()
        };
        let mut center = div()
            .relative()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .child(top)
            .child(self.search_row(rail_w, window, cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .child(
                        div()
                            .absolute()
                            .size_full()
                            .top_0()
                            .left(px(14. * (1. - enter)))
                            .opacity(0.35 + 0.65 * enter)
                            .child(stage),
                    ),
            );
        if let Some((panel, v)) = self.panel.sample(window, cx) {
            center = center.child(self.drawer(panel, v, window, cx).top(px(TOP)));
        }
        let mut root = div()
            .id("gatefold")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .font_family(UI)
            .text_color(t.text)
            .track_focus(&self.focus)
            .bg(t.window_chrome)
            .capture_key_down(cx.listener(Self::shortcuts))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, w, cx| {
                if e.keystroke.key == "space"
                    && !e.is_held
                    && !this.popup.visible
                    && !this.input.focus_handle(cx).is_focused(w)
                {
                    this.toggle(cx);
                    cx.stop_propagation();
                }
            }))
            .overflow_hidden()
            .child(
                div().absolute().inset_0().child(
                    self.atmosphere
                        .clone()
                        .cached(StyleRefinement::default().size_full()),
                ),
            )
            .child(div().flex().size_full().child(rail).child(center));
        if fs_p <= 0.001 {
            root = root.child(self.dock(rail_w, window, cx));
        }
        if fs_p > 0.001 {
            root = root.child(self.fullscreen_player(fs_p, rail_w, window, cx));
        }
        if let Some((popup, v)) = self.popup.sample(window, cx) {
            root = root.child(self.popup_view(popup, v, window, cx));
        }
        root
    }
}
