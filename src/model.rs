use serde::{Deserialize, Serialize};
use std::{path::PathBuf, time::Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AudioQuality {
    #[default]
    Auto,
    High,
    Saver,
}

impl AudioQuality {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (Best)",
            Self::High => "High (M4A)",
            Self::Saver => "Data saver",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppSettings {
    pub quality: AudioQuality,
    pub autoplay_radio: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            quality: AudioQuality::Auto,
            autoplay_radio: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_id: Option<String>,
    pub duration: f32,
    pub thumbnail_url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowseCard {
    pub browse_id: String,
    pub params: Option<String>,
    pub title: String,
    pub subtitle: String,
    pub kind: String,
    pub thumbnail_url: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Shelf {
    pub title: String,
    pub cards: Vec<BrowseCard>,
    pub tracks: Vec<Track>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Channel {
    Home,
    Discover,
    Artists,
    Albums,
    Library,
    Playlist(String),
    Room,
    Saved,
    Collection {
        browse_id: String,
        params: Option<String>,
        title: String,
        kind: String,
    },
}

impl Channel {
    pub fn name(&self) -> String {
        match self {
            Self::Home => "Home".into(),
            Self::Room => "Listening room".into(),
            Self::Saved => "Liked songs".into(),
            Self::Discover => "Discover".into(),
            Self::Artists => "Artists".into(),
            Self::Albums => "Albums".into(),
            Self::Library => "Library".into(),
            Self::Playlist(name) => name.clone(),
            Self::Collection { title, .. } => title.clone(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Repeat {
    Off,
    All,
    One,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Listening {
    pub plays: Vec<Track>,
    pub related: std::collections::HashMap<String, Vec<Track>>,
}

impl Listening {
    pub fn load() -> Self {
        data_dir()
            .and_then(|d| std::fs::read(d.join("listening.json")).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Some(dir) = data_dir()
            && let Ok(bytes) = serde_json::to_vec(self)
        {
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join("listening.json"), bytes);
        }
    }

    pub fn record(&mut self, track: Track) {
        self.plays.insert(0, track);
        self.plays.truncate(16);
        self.related
            .retain(|id, _| self.plays.iter().any(|t| &t.video_id == id));
    }

    // Give each listen a turn, including repeats. Skip already heard songs.
    pub fn picks(&self) -> Vec<Track> {
        let mut seen: std::collections::HashSet<_> =
            self.plays.iter().map(|t| &t.video_id).collect();
        let mut titles: std::collections::HashSet<_> = self
            .plays
            .iter()
            .map(|t| crate::innertube::home_title(&t.title))
            .collect();
        let mut picks = Vec::new();
        let mut sources: Vec<_> = self
            .plays
            .iter()
            .filter_map(|t| self.related.get(&t.video_id).map(|r| r.iter()))
            .collect();
        loop {
            let before = picks.len();
            for source in &mut sources {
                if let Some(song) = source.find(|t| {
                    !t.thumbnail_url.is_empty()
                        && seen.insert(&t.video_id)
                        && titles.insert(crate::innertube::home_title(&t.title))
                }) {
                    picks.push(song.clone());
                    if picks.len() == 16 {
                        return picks;
                    }
                }
            }
            if before == picks.len() {
                return picks;
            }
        }
    }
}

#[derive(Clone, Copy)]
pub enum QueueEdit {
    First,
    Up,
    Down,
    Remove,
}

#[derive(Default)]
pub struct Queue {
    pub upcoming: Vec<(usize, Track)>,
    previous: Vec<Track>,
    serial: usize,
    manual: std::collections::HashSet<usize>,
    original: Vec<usize>,
    pub shuffled: bool,
}

impl Queue {
    fn push(&mut self, track: Track) {
        self.serial += 1;
        self.upcoming.push((self.serial, track));
    }

    pub fn reset(&mut self, order: &[Track], current_id: &str) {
        self.clear_upcoming();
        self.previous.clear();
        let index = order
            .iter()
            .position(|t| t.video_id == current_id)
            .unwrap_or(0);
        for t in order.iter().take(index) {
            self.previous.push(t.clone());
        }
        for t in order.iter().skip(index + 1) {
            self.push(t.clone());
        }
        if self.shuffled {
            self.shuffle();
        }
    }

    pub fn replace_upcoming(&mut self, tracks: Vec<Track>, current_id: &str) {
        self.keep_manual();
        let start = self.upcoming.len();
        self.append_unique(tracks, current_id);
        if self.shuffled {
            self.shuffle_from(start);
        }
    }

    pub fn append_unique(&mut self, tracks: Vec<Track>, current_id: &str) {
        for t in tracks {
            if t.video_id == current_id
                || self.upcoming.iter().any(|(_, u)| u.video_id == t.video_id)
            {
                continue;
            }
            self.push(t);
        }
    }

    pub fn clear_upcoming(&mut self) {
        self.upcoming.clear();
        self.manual.clear();
        self.original.clear();
    }

    pub fn keep_manual(&mut self) {
        self.upcoming.retain(|(id, _)| self.manual.contains(id));
    }

    pub fn edit(&mut self, i: usize, edit: QueueEdit) {
        if i >= self.upcoming.len() {
            return;
        }
        let entry = self.upcoming.remove(i);
        let to = match edit {
            QueueEdit::First => 0,
            QueueEdit::Up => i.saturating_sub(1),
            QueueEdit::Down => (i + 1).min(self.upcoming.len()),
            QueueEdit::Remove => {
                self.manual.remove(&entry.0);
                return;
            }
        };
        self.manual.insert(entry.0);
        self.upcoming.insert(to, entry);
        if self.shuffled {
            // Apply the same move to the order restored when shuffle is turned off.
            let id = self.upcoming[to].0;
            self.original.retain(|old| *old != id);
            self.original.insert(to.min(self.original.len()), id);
        }
    }

    pub fn play_next(&mut self, track: Track) {
        self.add(track);
        self.edit(self.upcoming.len() - 1, QueueEdit::First);
    }

    pub fn add(&mut self, track: Track) {
        self.push(track);
        self.manual.insert(self.serial);
    }

    pub fn peek(&self) -> Option<&Track> {
        self.upcoming.first().map(|(_, t)| t)
    }

    pub fn shuffle(&mut self) {
        self.shuffle_from(0);
    }

    fn shuffle_from(&mut self, start: usize) {
        self.original = self.upcoming.iter().map(|e| e.0).collect();
        let mut seed = self.serial.wrapping_mul(7919).wrapping_add(1337);
        for i in (start + 1..self.upcoming.len()).rev() {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            self.upcoming.swap(i, start + seed % (i + 1 - start));
        }
    }

    pub fn restore_order(&mut self) {
        self.upcoming.sort_by_key(|e| {
            self.original
                .iter()
                .position(|id| *id == e.0)
                .unwrap_or(usize::MAX)
        });
        self.original.clear();
    }

    pub fn take(&mut self, index: usize, current: Option<Track>) -> Option<Track> {
        if index >= self.upcoming.len() {
            return None;
        }
        if let Some(cur) = current {
            self.previous.push(cur);
        }
        for (id, _) in &self.upcoming[..=index] {
            self.manual.remove(id);
        }
        let chosen = self.upcoming[index].1.clone();
        self.previous
            .extend(self.upcoming.drain(..=index).take(index).map(|(_, t)| t));
        Some(chosen)
    }

    pub fn back(&mut self, current: Option<Track>) -> Option<Track> {
        let prev = self.previous.pop()?;
        if let Some(cur) = current {
            self.serial += 1;
            self.upcoming.insert(0, (self.serial, cur));
        }
        Some(prev)
    }
}

// A vector lets an interrupted dissolve preserve smooth interpolation.
#[derive(Clone)]
pub struct TransitionState<const D: usize = 1> {
    from: [f32; D],
    to: [f32; D],
    start: Instant,
    ms: u64,
}

impl<const D: usize> TransitionState<D> {
    pub fn new(value: [f32; D]) -> Self {
        Self {
            from: value,
            to: value,
            start: Instant::now(),
            ms: 0,
        }
    }

    pub fn sample(&self, now: Instant) -> ([f32; D], bool) {
        if self.ms == 0 {
            return (self.to, false);
        }
        let t = (now.saturating_duration_since(self.start).as_secs_f32() * 1000. / self.ms as f32)
            .clamp(0., 1.);
        if t >= 1. {
            return (self.to, false);
        }
        // Smooth cubic ease-out feels snappy and fluid for dock <-> fullscreen transitions.
        let f = 1. - (1. - t).powi(3);
        (
            std::array::from_fn(|i| self.from[i] + (self.to[i] - self.from[i]) * f),
            true,
        )
    }

    pub fn aim(&mut self, to: [f32; D], now: Instant, ms: u64) {
        if self.to == to && ms != 0 {
            return;
        }
        self.from = self.sample(now).0;
        self.to = to;
        self.start = now;
        self.ms = if self.from == to { 0 } else { ms };
    }

    pub fn reset(&mut self, from: [f32; D], to: [f32; D], now: Instant, ms: u64) {
        self.from = from;
        self.to = to;
        self.start = now;
        self.ms = if from == to { 0 } else { ms };
    }

    pub fn finish(&mut self) {
        self.ms = 0;
    }
}

pub fn timestamp(s: f32, precise: bool) -> String {
    let clamped = s.max(0.);
    let ticks = (clamped * 10.).floor() as u32;
    let mut text = format!("{}:{:02}", ticks / 600, ticks / 10 % 60);
    if precise {
        text.push_str(&format!(".{}", ticks % 10));
    }
    text
}

fn data_dir() -> Option<PathBuf> {
    let base = if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("APPDATA"))
    } else {
        std::env::var_os("XDG_DATA_HOME").or_else(|| {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share").into_os_string())
        })
    }?;
    Some(PathBuf::from(base).join("Gatefold"))
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Playlist {
    pub name: String,
    pub tracks: Vec<Track>,
}

impl Playlist {
    pub fn insert(&mut self, track: Track) {
        if !self
            .tracks
            .iter()
            .any(|item| item.video_id == track.video_id)
        {
            self.tracks.push(track);
        }
    }
}

pub fn load_playlists() -> Vec<Playlist> {
    data_dir()
        .and_then(|dir| std::fs::read(dir.join("playlists.json")).ok())
        .and_then(|data| serde_json::from_slice(&data).ok())
        .unwrap_or_default()
}

pub fn save_playlists(lists: &[Playlist]) -> anyhow::Result<()> {
    let dir = data_dir().ok_or_else(|| anyhow::anyhow!("No local data directory"))?;
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join("playlists.tmp");
    std::fs::write(&tmp, serde_json::to_vec(lists)?)?;
    std::fs::rename(tmp, dir.join("playlists.json"))?;
    Ok(())
}

pub fn load_saved() -> Vec<Track> {
    let Some(path) = data_dir().map(|d| d.join("saved.json")) else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save_saved(tracks: &[Track]) {
    let Some(dir) = data_dir() else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(json) = serde_json::to_string_pretty(tracks) {
        let _ = std::fs::write(dir.join("saved.json"), json);
    }
}

pub fn load_settings() -> AppSettings {
    let Some(path) = data_dir().map(|d| d.join("settings.json")) else {
        return AppSettings::default();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return AppSettings::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save_settings(settings: &AppSettings) {
    let Some(dir) = data_dir() else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(json) = serde_json::to_string_pretty(settings) {
        let _ = std::fs::write(dir.join("settings.json"), json);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn sample(id: &str) -> Track {
        Track {
            video_id: id.into(),
            title: id.into(),
            artist: "Artist".into(),
            album: "Album".into(),
            album_id: None,
            duration: 180.,
            thumbnail_url: String::new(),
        }
    }

    #[test]
    fn interruption_keeps_current_mix() {
        let mut f = TransitionState::new([1., 0., 0.]);
        let start = Instant::now();
        f.aim([0., 1., 0.], start, 100);
        let now = start + Duration::from_millis(50);
        let before = f.sample(now).0;
        f.aim([0., 0., 1.], now, 100);
        assert_eq!(f.sample(now).0, before);
        f.finish();
        assert_eq!(f.sample(now), ([0., 0., 1.], false));
    }

    #[test]
    fn personal_mix_weights_repeats_and_skips_recent() {
        let mut h = Listening::default();
        let song = |id: &str| Track {
            title: id.into(),
            thumbnail_url: "art".into(),
            ..sample(id)
        };
        for id in ["b", "a", "a"] {
            h.record(song(id));
        }
        h.related
            .insert("a".into(), vec![song("b"), song("x"), song("y")]);
        h.related.insert("b".into(), vec![song("x"), song("z")]);
        assert_eq!(h.picks(), vec![song("x"), song("y"), song("z")]);
    }

    #[test]
    fn manual_queue_survives_radio_and_edits() {
        let mut q = Queue::default();
        q.add(sample("b"));
        q.play_next(sample("a"));
        q.replace_upcoming(vec![sample("b"), sample("c")], "now");
        assert_eq!(q.peek(), Some(&sample("a")));
        assert_eq!(q.upcoming.len(), 3);
        q.edit(2, QueueEdit::Up);
        q.edit(0, QueueEdit::Down);
        q.edit(1, QueueEdit::Remove);
        q.shuffle();
        q.restore_order();
        assert_eq!(q.take(0, None), Some(sample("c")));
        assert_eq!(q.peek(), Some(&sample("b")));
        q.clear_upcoming();
        assert!(q.peek().is_none());
        q.shuffled = true;
        q.reset(&[sample("a"), sample("b"), sample("c")], "a");
        q.play_next(sample("x"));
        q.restore_order();
        assert_eq!(q.peek(), Some(&sample("x")));
        assert_eq!(q.upcoming[1].1, sample("b"));
    }

    #[test]
    fn queue_preserves_duplicates_and_history() {
        let mut q = Queue::default();
        let a = sample("a");
        let b = sample("b");
        let c = sample("c");
        q.reset(&[a.clone(), b.clone(), c.clone()], "a");
        q.add(b.clone());
        assert_ne!(q.upcoming[0].0, q.upcoming[2].0);
        let expected = q.upcoming.clone();
        q.shuffle();
        q.restore_order();
        assert_eq!(q.upcoming, expected);
        assert_eq!(
            q.take(1, Some(a.clone())).map(|t| t.video_id),
            Some("c".into())
        );
        assert_eq!(
            q.back(Some(c.clone())).map(|t| t.video_id),
            Some("b".into())
        );
        assert_eq!(
            q.take(0, Some(b.clone())).map(|t| t.video_id),
            Some("c".into())
        );
        assert_eq!(
            q.take(0, Some(c.clone())).map(|t| t.video_id),
            Some("b".into())
        );
        assert_eq!(q.take(0, Some(b)), None);
    }

    #[test]
    fn timecode_rollover() {
        assert_eq!(timestamp(59.98, true), "0:59.9");
        assert_eq!(timestamp(60., false), "1:00");
        assert_eq!(timestamp(-5., false), "0:00");
    }
}
