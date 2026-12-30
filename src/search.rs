use crate::model::{BrowseCard, Track};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Filter {
    #[default]
    Songs,
    Artists,
    Albums,
}
impl Filter {
    pub fn label(self) -> &'static str {
        match self {
            Self::Songs => "Songs",
            Self::Artists => "Artists",
            Self::Albums => "Albums",
        }
    }
    pub fn params(self) -> &'static str {
        match self {
            Self::Songs => "EgWKAQIIAWoKEAkQBRAKEAMQBA%3D%3D",
            Self::Artists => "EgWKAQIgAWoKEAkQBRAKEAMQBA%3D%3D",
            Self::Albums => "EgWKAQIYAWoKEAkQBRAKEAMQBA%3D%3D",
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    Song(Track),
    Card(BrowseCard),
}
impl Hit {
    pub fn title(&self) -> &str {
        match self {
            Self::Song(t) => &t.title,
            Self::Card(c) => &c.title,
        }
    }
    pub fn id(&self) -> &str {
        match self {
            Self::Song(t) => &t.video_id,
            Self::Card(c) => &c.browse_id,
        }
    }
    pub fn url(&self) -> &str {
        match self {
            Self::Song(t) => &t.thumbnail_url,
            Self::Card(c) => &c.thumbnail_url,
        }
    }
    pub fn subtitle(&self) -> String {
        match self {
            Self::Card(c) => {
                if c.subtitle.is_empty() {
                    c.kind.clone()
                } else {
                    c.subtitle.clone()
                }
            }
            Self::Song(t) => {
                if t.album.is_empty() || t.album == t.title {
                    t.artist.clone()
                } else {
                    format!("{}  ·  {}", t.artist, t.album)
                }
            }
        }
    }
}
use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct SearchCache {
    hits: HashMap<(String, Filter), (Instant, Vec<Hit>)>,
    order: VecDeque<(String, Filter)>,
}

pub fn normalize(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

impl SearchCache {
    pub fn get(&mut self, q: &str, kind: Filter) -> Option<Vec<Hit>> {
        let key = (q.to_owned(), kind);
        let (at, items) = self.hits.get(&key)?;
        self.order.retain(|k| k != &key);
        if at.elapsed() >= Duration::from_secs(600) {
            self.hits.remove(&key);
            return None;
        }
        self.order.push_front(key);
        Some(items.clone())
    }
    pub fn remember(&mut self, q: String, kind: Filter, hits: Vec<Hit>) {
        let key = (q, kind);
        self.order.retain(|k| k != &key);
        self.order.push_front(key.clone());
        self.hits.insert(key, (Instant::now(), hits));
        if self.order.len() > 256
            && let Some(old) = self.order.pop_back()
        {
            self.hits.remove(&old);
        }
    }
    pub fn tracks(&self) -> impl Iterator<Item = &Track> {
        // Keep local ranking bounded to the same recent working set as before.
        self.order
            .iter()
            .filter_map(|k| self.hits.get(k))
            .filter(|(age, _)| age.elapsed() < Duration::from_secs(600))
            .take(32)
            .flat_map(|(_, items)| items)
            .filter_map(|hit| match hit {
                Hit::Song(t) => Some(t),
                _ => None,
            })
    }
}

// Preserve the service's relevance ordering among equally strong matches.
pub fn rank<'a>(query: &str, tracks: impl Iterator<Item = &'a Track>, online: bool) -> Vec<Track> {
    let mut seen = HashSet::new();
    let mut songs = HashSet::new();
    let mut ranked = vec![];
    let words: Vec<_> = query.split_whitespace().collect();
    for tr in tracks {
        if !seen.insert(&tr.video_id) {
            continue;
        }
        let title = normalize(&tr.title);
        let artist = normalize(&tr.artist);
        let album_lower = if tr.album.is_empty() {
            String::new()
        } else {
            tr.album.to_lowercase()
        };
        let score = if title == query {
            0
        } else if title.starts_with(query) {
            1
        } else if artist == query || artist.starts_with(query) {
            2
        } else if title.contains(query) {
            3
        } else if words
            .iter()
            .all(|w| title.contains(w) || artist.contains(w) || album_lower.contains(w))
        {
            4
        } else if online {
            5
        } else {
            continue;
        };
        if songs.insert((title, artist)) {
            ranked.push((score, tr));
        }
    }
    ranked.sort_by_key(|(score, _)| *score);
    ranked
        .into_iter()
        .take(20)
        .map(|(_, track)| track.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cache_evicts_by_recency_and_expires() {
        let mut cache = SearchCache::default();
        for i in 0..256 {
            cache.remember(i.to_string(), Filter::Songs, vec![]);
        }
        assert!(cache.get("0", Filter::Songs).is_some());
        cache.remember("256".into(), Filter::Songs, vec![]);
        assert!(cache.get("1", Filter::Songs).is_none());
        assert_eq!(cache.hits.len(), 256);
        cache.hits.get_mut(&("0".into(), Filter::Songs)).unwrap().0 -= Duration::from_secs(601);
        assert!(cache.get("0", Filter::Songs).is_none());
        assert_eq!(cache.order.len(), 255);
    }
    #[test]
    fn exact_matches_first_and_no_repeat_releases() {
        let tr = |id: &str, title: &str| Track {
            title: title.into(),
            video_id: id.into(),
            artist: "Artist".into(),
            ..Default::default()
        };
        let data = [
            tr("a", "Forest remix"),
            tr("b", "Forest"),
            tr("c", "FOREST"),
            tr("d", "Other"),
        ];
        let hits = rank("forest", data.iter(), false);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].video_id, "b");
        assert_eq!(rank("artist forest", data.iter(), false).len(), 2);
        let mut cache = SearchCache::default();
        let hits: Vec<_> = hits.into_iter().map(Hit::Song).collect();
        cache.remember(normalize("  FOREST "), Filter::Songs, hits.clone());
        assert_eq!(cache.get("forest", Filter::Songs), Some(hits));
        assert_eq!(cache.get("forest", Filter::Albums), None);
    }
}
