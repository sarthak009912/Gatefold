use crate::lyrics::Lyrics;
use crate::model::{AudioQuality, BrowseCard, Shelf, Track};
use anyhow::{Result, bail, ensure};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use url::Url;

const MUSIC_BASE: &str = "https://music.youtube.com/youtubei/v1";
const YOUTUBE_BASE: &str = "https://www.youtube.com/youtubei/v1";
const MUSIC_ORIGIN: &str = "https://music.youtube.com";
const WEB_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36";
const WEB_REMIX_VERSION: &str = "1.20260707.12.00";
const STREAM_TTL: Duration = Duration::from_secs(3 * 60 * 60);

#[derive(Clone, Copy)]
pub struct ClientProfile {
    pub name: &'static str,
    pub id: &'static str,
    pub version: &'static str,
    pub user_agent: &'static str,
    pub os_name: &'static str,
    pub os_version: &'static str,
    pub device_make: &'static str,
    pub device_model: &'static str,
    pub android_sdk: Option<u32>,
    pub chunk_bytes: u64,
}

// Verified live order (2026-12):
// VISIONOS 0.1 & 1.02 serve full files over ranged HTTP 206 at 5-10 MB/s with no 403 cap.
// ANDROID_VR is kept strictly last because googlevideo caps it around 640 KiB-1 MiB on many tracks.
pub const PLAYER_PROFILES: &[ClientProfile] = &[
    ClientProfile {
        name: "VISIONOS",
        id: "101",
        version: "0.1",
        user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15",
        os_name: "visionOS",
        os_version: "1.3.21O771",
        device_make: "Apple",
        device_model: "RealityDevice14,1",
        android_sdk: None,
        chunk_bytes: 2 * 1024 * 1024,
    },
    ClientProfile {
        name: "VISIONOS",
        id: "101",
        version: "1.02",
        user_agent: "com.google.ios.youtube/21.26.4 (RealityDevice14,1; U; CPU visionOS 1_0 like Mac OS X;)",
        os_name: "VISION_OS",
        os_version: "1.0",
        device_make: "Apple",
        device_model: "RealityDevice14,1",
        android_sdk: None,
        chunk_bytes: 2 * 1024 * 1024,
    },
    ClientProfile {
        name: "ANDROID_VR",
        id: "28",
        version: "1.65.10",
        user_agent: "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip",
        os_name: "Android",
        os_version: "12L",
        device_make: "Oculus",
        device_model: "Quest 3",
        android_sdk: Some(32),
        chunk_bytes: 512 * 1024,
    },
];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResolvedStream {
    pub expires_at_unix: Option<u64>,
    fetched_at: u64,
    pub bitrate: u64,
    pub url: String,
    pub format_label: String,
    pub user_agent: String,
    pub content_length: Option<u64>,
    pub chunk_bytes: u64,
    pub duration_secs: f32,
    pub profile_index: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CollectionPage {
    pub tracks: Vec<Track>,
    pub shelves: Vec<Shelf>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
struct DiskCache {
    visitor_data: Option<String>,
    visitor_fetched_at: u64,
    home: Option<CollectionPage>,
    streams: HashMap<String, ResolvedStream>,
    missing_wide: HashMap<String, u64>,
}

const PREFETCH_HEADER_BYTES: u64 = 96 * 1024;
const MAX_PREFETCH_BUFFERS: usize = 8;
pub struct PrefetchedHead {
    pub bytes: Vec<u8>,
    pub total: u64,
}
type BrowseKey = (String, Option<String>);
type Cache<K, V> = HashMap<K, (Instant, V)>;

#[derive(Default)]
struct State {
    disk_loaded: bool,
    disk: DiskCache,
    profile_ema_ms: [f64; 3],
    heads: VecDeque<(String, PrefetchedHead)>,
    prefetching: HashSet<String>,
    browse_cache: Cache<BrowseKey, Vec<Track>>,
    lyrics_ids: Cache<String, Option<String>>,
    lyrics_cache: Cache<String, Lyrics>,
}
static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    Mutex::new(State {
        profile_ema_ms: [500.; 3],
        ..State::default()
    })
});

fn remember<K: Eq + std::hash::Hash + Clone, V>(
    map: &mut Cache<K, V>,
    key: K,
    value: V,
    cap: usize,
) {
    map.insert(key, (Instant::now(), value));
    if map.len() > cap
        && let Some(old) = map
            .iter()
            .min_by_key(|(_, (at, _))| *at)
            .map(|(k, _)| k.clone())
    {
        map.remove(&old);
    }
}

// One request per key. Waiters receive the same result, including failures.
struct Flights<T>(Mutex<HashMap<String, Vec<mpsc::Sender<T>>>>);
impl<T: Clone> Flights<T> {
    fn new() -> Self {
        Self(Mutex::new(HashMap::new()))
    }
    fn run(&self, key: &str, work: impl FnOnce() -> T) -> T {
        let mut map = self.0.lock().unwrap();
        if let Some(waiters) = map.get_mut(key) {
            let (tx, rx) = mpsc::channel();
            waiters.push(tx);
            drop(map);
            return rx.recv().expect("request worker stopped");
        }
        map.insert(key.into(), vec![]);
        drop(map);
        let value = work();
        let waiters = self.0.lock().unwrap().remove(key).unwrap();
        for tx in waiters {
            let _ = tx.send(value.clone());
        }
        value
    }
}
fn http_client(connect: u64, total: u64, idle: usize) -> Client {
    Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(connect))
        .timeout(Duration::from_secs(total))
        .tcp_nodelay(true)
        .tcp_keepalive(Duration::from_secs(30))
        .pool_idle_timeout(Duration::from_secs(90))
        .http2_adaptive_window(true)
        .pool_max_idle_per_host(idle)
        .build()
        .expect("HTTPS client")
}

// Keep independent connection pools for each workload.
pub fn api_client() -> &'static Client {
    static CLIENT: LazyLock<Client> = LazyLock::new(|| http_client(5, 12, 12));
    &CLIENT
}
pub fn stream_client() -> &'static Client {
    static CLIENT: LazyLock<Client> = LazyLock::new(|| http_client(5, 25, 12));
    &CLIENT
}
fn art_client() -> &'static Client {
    static CLIENT: LazyLock<Client> = LazyLock::new(|| http_client(4, 5, 16));
    &CLIENT
}
pub fn warm_connections() {
    for (art, url) in [
        (false, "https://music.youtube.com/generate_204"),
        (false, "https://www.youtube.com/generate_204"),
        (true, "https://i.ytimg.com/generate_204"),
        (true, "https://lh3.googleusercontent.com/"),
        (false, "https://lrclib.net/"),
    ] {
        std::thread::spawn(move || {
            let client = if art { art_client() } else { api_client() };
            let _ = client.head(url).timeout(Duration::from_secs(3)).send();
        });
    }
}

fn cache_path() -> Option<PathBuf> {
    let base = if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("APPDATA"))
    } else {
        std::env::var_os("XDG_CACHE_HOME").or_else(|| {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache").into_os_string())
        })
    }?;
    Some(PathBuf::from(base).join("Gatefold").join("cache.json"))
}

fn remove_playlist_suggestions(page: &mut CollectionPage) {
    for shelf in &mut page.shelves {
        shelf
            .cards
            .retain(|c| matches!(c.kind.as_str(), "Album" | "Artist"));
    }
    page.shelves
        .retain(|s| !s.tracks.is_empty() || !s.cards.is_empty());
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
impl ResolvedStream {
    fn fresh(&self, ts: u64) -> bool {
        self.expires_at_unix.map_or_else(
            || self.fetched_at <= ts && ts - self.fetched_at < STREAM_TTL.as_secs(),
            |exp| exp > ts + 600,
        )
    }
}
fn prune_disk(cache: &mut DiskCache) {
    let ts = now();
    cache.streams.retain(|_, v| {
        v.fresh(ts) && v.profile_index < PLAYER_PROFILES.len() && v.url.starts_with("https://")
    });
    while cache.streams.len() > 128 {
        let oldest = cache
            .streams
            .iter()
            .min_by_key(|(_, s)| s.fetched_at)
            .unwrap()
            .0
            .clone();
        cache.streams.remove(&oldest);
    }
    cache
        .missing_wide
        .retain(|_, at| *at <= ts && ts - *at < 6 * 3600);
}
fn ensure_disk_loaded() {
    let mut st = STATE.lock().unwrap();
    if st.disk_loaded {
        return;
    }
    st.disk_loaded = true;
    if let Some(mut disk) = cache_path()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice::<DiskCache>(&b).ok())
    {
        prune_disk(&mut disk);
        st.disk = disk;
    }
}
pub fn load_cached_home() -> Option<CollectionPage> {
    ensure_disk_loaded();
    let mut page = STATE.lock().unwrap().disk.home.clone()?;
    // Old Home snapshots contain an unmarked local ranking.
    if !page.shelves.iter().any(|s| s.title == GLOBAL_CHART) {
        return None;
    }
    remove_playlist_suggestions(&mut page);
    (!page.tracks.is_empty() || !page.shelves.is_empty()).then_some(page)
}

// Serialize writes outside the request path. A queued signal always snapshots the latest state.
fn save_disk_cache(home: Option<&CollectionPage>) {
    if let Some(page) = home {
        STATE.lock().unwrap().disk.home = Some(page.clone());
    }
    static SAVE: LazyLock<mpsc::SyncSender<()>> = LazyLock::new(|| {
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let Some(path) = cache_path() else { return };
            let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
            while rx.recv().is_ok() {
                let cache = STATE.lock().unwrap().disk.clone();
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if let Ok(json) = serde_json::to_vec(&cache)
                    && std::fs::write(&tmp, json).is_ok()
                {
                    let _ = std::fs::rename(&tmp, &path);
                }
            }
        });
        tx
    });
    let _ = SAVE.try_send(());
}

// Keep the source URL as the cache key. Some video covers only ship at
// the original feed resolution, so the caller falls back to it on failure.
pub fn wide_thumbnail(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    if parsed.host_str() != Some("i.ytimg.com") {
        return None;
    }
    let id = parsed.path().strip_prefix("/vi/")?.split('/').next()?;
    (id.len() == 11 && valid_id(id))
        .then(|| format!("https://i.ytimg.com/vi_webp/{id}/maxresdefault.webp"))
}

// A fixed set of slots bounds thumbnail storage without a directory scan.
// Match the URL as well as the slot to avoid returning another item's cover.
fn art_slot(url: &str) -> Option<PathBuf> {
    let hash = url.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    Some(
        cache_path()?
            .with_file_name("artwork")
            .join(format!("{:04}.thumb", hash % 4096)),
    )
}

fn cached_art(url: &str) -> Option<Vec<u8>> {
    let path = art_slot(url)?;
    if path
        .metadata()
        .ok()?
        .modified()
        .ok()?
        .elapsed()
        .ok()?
        .as_secs()
        >= 3 * 86400
    {
        return None;
    }
    let mut data = std::fs::read(path).ok()?;
    let prefix_len = url.len() + 1;
    if data.len() <= prefix_len || !data.starts_with(url.as_bytes()) || data[url.len()] != b'\n' {
        return None;
    }
    data.drain(..prefix_len);
    Some(data)
}
fn missing_wide(url: &str) -> bool {
    ensure_disk_loaded();
    STATE
        .lock()
        .unwrap()
        .disk
        .missing_wide
        .get(url)
        .is_some_and(|at| now().saturating_sub(*at) < 21600)
}
pub fn fetch_art_bytes(url: &str) -> Result<Vec<u8>> {
    static FLIGHTS: LazyLock<Flights<Result<Vec<u8>, String>>> = LazyLock::new(Flights::new);
    ensure!(url.starts_with("https://"), "Only HTTPS URLs are allowed");
    FLIGHTS
        .run(url, || fetch_art(url).map_err(|e| e.to_string()))
        .map_err(anyhow::Error::msg)
}
fn fetch_art(url: &str) -> Result<Vec<u8>> {
    if let Some(bytes) = cached_art(url) {
        return Ok(bytes);
    }
    let bytes = download_art(url, &AtomicBool::new(false))?;
    cache_art(url, &bytes);
    Ok(bytes)
}

fn download_art(url: &str, cancelled: &AtomicBool) -> Result<Vec<u8>> {
    use std::io::Read;
    ensure!(!cancelled.load(Ordering::Relaxed), "Cancelled");
    let wide = url.contains("/maxresdefault.");
    let mut req = art_client()
        .get(url)
        .header(reqwest::header::USER_AGENT, WEB_USER_AGENT);
    if wide {
        ensure!(!missing_wide(url), "HD artwork unavailable");
        req = req.timeout(Duration::from_millis(1600));
    }
    let resp = req.send().map_err(|e| e.without_url())?;
    ensure!(!cancelled.load(Ordering::Relaxed), "Cancelled");
    if wide && resp.status().as_u16() == 404 {
        let mut st = STATE.lock().unwrap();
        st.disk.missing_wide.insert(url.into(), now());
        prune_disk(&mut st.disk);
        drop(st);
        save_disk_cache(None);
    }
    let mut resp = resp.error_for_status().map_err(|e| e.without_url())?;
    let mut bytes = Vec::with_capacity(resp.content_length().unwrap_or(0).min(512 * 1024) as usize);
    let mut chunk = [0; 16 * 1024];
    loop {
        ensure!(!cancelled.load(Ordering::Relaxed), "Cancelled");
        let n = resp.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
    Ok(bytes)
}

fn cache_art(url: &str, bytes: &[u8]) {
    if bytes.len() <= 512 * 1024
        && image::guess_format(bytes).is_ok()
        && let Some(file) = art_slot(url)
        && let Some(dir) = file.parent()
        && std::fs::create_dir_all(dir).is_ok()
    {
        let _ = std::fs::write(file, [url.as_bytes(), b"\n", bytes].concat());
    }
}

fn hd_art(bytes: &[u8]) -> bool {
    image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok())
        .is_some_and(|(w, h)| w >= 1280 && h >= 720)
}
type Artwork = (Vec<u8>, String);

fn race_hd(
    webp: String,
    jpg: String,
    delay: Duration,
    fetch: impl Fn(&str, &AtomicBool) -> Option<Vec<u8>> + Clone + Send + 'static,
) -> Option<Artwork> {
    let cancelled = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let start = |url: String| {
        let tx = tx.clone();
        let stop = cancelled.clone();
        let fetch = fetch.clone();
        std::thread::spawn(move || {
            let result = fetch(&url, &stop).map(|bytes| (bytes, url));
            let _ = tx.send(result);
        });
    };
    start(webp);
    match rx.recv_timeout(delay) {
        Ok(Some(art)) => return Some(art),
        Ok(None) => return fetch(&jpg, &cancelled).map(|bytes| (bytes, jpg)),
        Err(_) => start(jpg),
    }
    drop(tx);
    let winner = rx.into_iter().flatten().next();
    cancelled.store(true, Ordering::Relaxed);
    winner
}

pub fn fetch_priority_art(url: &str) -> Result<Artwork> {
    static HD: LazyLock<Flights<Option<Artwork>>> = LazyLock::new(Flights::new);
    if let Some(wide) = wide_thumbnail(url)
        && let Some(art) = HD.run(&wide, || {
            let jpg = wide.replace("/vi_webp/", "/vi/").replace(".webp", ".jpg");
            for candidate in [&wide, &jpg] {
                if let Some(bytes) = cached_art(candidate).filter(|b| hd_art(b)) {
                    return Some((bytes, candidate.clone()));
                }
            }

            // Give WebP half its timeout. A miss starts JPEG immediately.
            // Only the winning full-resolution response is written to disk.
            let art = race_hd(
                wide.clone(),
                jpg,
                Duration::from_millis(800),
                |source, stop| {
                    download_art(source, stop)
                        .ok()
                        .filter(|bytes| hd_art(bytes))
                },
            )?;
            cache_art(&art.1, &art.0);
            Some(art)
        })
    {
        return Ok(art);
    }
    // Never spend bandwidth on a feed thumbnail while HD is available.
    Ok((fetch_art_bytes(url)?, url.to_owned()))
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() < 160
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn is_visitor_token(s: &str) -> bool {
    s.len() >= 42
        && s.starts_with("Cg")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'%'))
}

fn find_visitor_data(val: &Value) -> Option<String> {
    match val {
        Value::String(s) if is_visitor_token(s) => Some(s.clone()),
        Value::Array(arr) => arr.iter().find_map(find_visitor_data),
        Value::Object(map) => map.values().find_map(find_visitor_data),
        _ => None,
    }
}

// Share the renderer paths so all views request the same track metadata.
macro_rules! track_fields {
    () => {
        concat!(
            "musicResponsiveListItemRenderer(playlistItemData,",
            "overlay.musicItemThumbnailOverlayRenderer.content.musicPlayButtonRenderer.",
            "playNavigationEndpoint.watchEndpoint.videoId,navigationEndpoint.browseEndpoint,",
            "flexColumns,fixedColumns,thumbnail)"
        )
    };
}
macro_rules! shelf_fields {
    () => {
        concat!(
            "musicCarouselShelfRenderer(header.musicCarouselShelfBasicHeaderRenderer.title,",
            "contents(musicTwoRowItemRenderer(title,subtitle,thumbnailRenderer,navigationEndpoint),",
            track_fields!(),
            ")),musicShelfRenderer(title,contents.",
            track_fields!(),
            "),musicPlaylistShelfRenderer(contents.",
            track_fields!(),
            ")"
        )
    };
}
const SEARCH_FIELDS: &str = concat!(
    "responseContext.visitorData,contents.tabbedSearchResultsRenderer.tabs.tabRenderer.content.sectionListRenderer.contents.musicShelfRenderer.contents.",
    track_fields!()
);
const HOME_FIELDS: &str = concat!(
    "responseContext.visitorData,contents.singleColumnBrowseResultsRenderer.tabs.tabRenderer.content.sectionListRenderer.contents(",
    shelf_fields!(),
    ")"
);
const BROWSE_FIELDS: &str = concat!(
    "responseContext.visitorData,header(musicResponsiveHeaderRenderer(title,straplineTextOne,thumbnail),musicDetailHeaderRenderer(title,thumbnail),musicImmersiveHeaderRenderer(title,thumbnail)),contents(singleColumnBrowseResultsRenderer.tabs.tabRenderer.content.sectionListRenderer.contents(",
    shelf_fields!(),
    ",musicResponsiveHeaderRenderer(title,straplineTextOne,thumbnail)),twoColumnBrowseResultsRenderer(tabs.tabRenderer.content.sectionListRenderer.contents(musicResponsiveHeaderRenderer(title,straplineTextOne,thumbnail)),secondaryContents.sectionListRenderer.contents(",
    shelf_fields!(),
    ")))"
);
const NEXT_FULL_FIELDS: &str = "contents.singleColumnMusicWatchNextResultsRenderer.tabbedRenderer.watchNextTabbedResultsRenderer.tabs.tabRenderer(title,endpoint.browseEndpoint.browseId,content.musicQueueRenderer.content.playlistPanelRenderer.contents.playlistPanelVideoRenderer(videoId,title,shortBylineText,longBylineText,lengthText,thumbnail,navigationEndpoint.watchEndpoint.videoId))";
const NEXT_LYRICS_ONLY_FIELDS: &str = "contents.singleColumnMusicWatchNextResultsRenderer.tabbedRenderer.watchNextTabbedResultsRenderer.tabs.tabRenderer(title,endpoint.browseEndpoint.browseId)";
const PLAYER_FIELDS: &str = "playabilityStatus(status,reason),videoDetails(lengthSeconds),streamingData(adaptiveFormats(url,mimeType,averageBitrate,bitrate,contentLength),formats(url,mimeType,averageBitrate,bitrate,contentLength))";
const LYRICS_FIELDS: &str = "contents.elementRenderer.newElement.type.componentType.model.timedLyricsModel.lyricsData.timedLyricsData(lyricLine,cueRange.startTimeMilliseconds)";

fn cached_visitor() -> Option<String> {
    ensure_disk_loaded();
    let st = STATE.lock().unwrap();
    let at = st.disk.visitor_fetched_at;
    let ts = now();
    if at <= ts && ts - at < 43200 {
        st.disk.visitor_data.clone()
    } else {
        None
    }
}
fn update_visitor(v: &str) {
    if v.is_empty() || v.len() > 4096 || !v.bytes().all(|b| b.is_ascii_graphic()) {
        return;
    }
    let mut st = STATE.lock().unwrap();
    if st.disk.visitor_data.as_deref() == Some(v)
        && now().saturating_sub(st.disk.visitor_fetched_at) < 3600
    {
        return;
    }
    st.disk.visitor_data = Some(v.to_owned());
    st.disk.visitor_fetched_at = now();
    drop(st);
    save_disk_cache(None);
}

fn visitor_data() -> Option<String> {
    static VISITOR: LazyLock<Flights<Option<String>>> = LazyLock::new(Flights::new);
    cached_visitor().or_else(|| {
        VISITOR.run("visitor", || {
            if let Some(v) = cached_visitor() {
                return Some(v);
            }
            let body = api_client()
                .get("https://www.youtube.com/sw.js_data")
                .header(reqwest::header::USER_AGENT, WEB_USER_AGENT)
                .send()
                .ok()?
                .text()
                .ok()?;
            let json_str = body.split_once('\n').map(|(_, rest)| rest).unwrap_or(&body);
            let parsed: Value = serde_json::from_str(json_str).ok()?;
            let found = find_visitor_data(&parsed)?;

            update_visitor(&found);
            Some(found)
        })
    })
}

fn read_json(req: reqwest::blocking::RequestBuilder, fields: &str) -> Result<Value> {
    let req = if fields.is_empty() {
        req
    } else {
        req.query(&[("fields", fields)])
    };
    let resp = req
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.without_url())?;
    let bytes = resp.bytes().map_err(|e| e.without_url())?;
    Ok(serde_json::from_slice(&bytes)?)
}
fn post_music(endpoint: &str, mut body: Value, fields: &str) -> Result<Value> {
    let vd = cached_visitor();
    let mut client = json!({
        "clientName": "WEB_REMIX",
        "clientVersion": WEB_REMIX_VERSION,
        "hl": "en",
    });
    if let Some(v) = &vd {
        client["visitorData"] = json!(v);
    }
    body["context"] = json!({ "client": client, "user": {} });
    let mut req = api_client()
        .post(format!("{MUSIC_BASE}/{endpoint}?prettyPrint=false"))
        .header(reqwest::header::USER_AGENT, WEB_USER_AGENT)
        .header(reqwest::header::ORIGIN, MUSIC_ORIGIN)
        .header(reqwest::header::REFERER, format!("{MUSIC_ORIGIN}/"))
        .header("X-YouTube-Client-Name", "67")
        .header("X-YouTube-Client-Version", WEB_REMIX_VERSION)
        .header("X-Origin", MUSIC_ORIGIN)
        .json(&body);
    if let Some(v) = &vd {
        req = req.header("X-Goog-Visitor-Id", v);
    }

    let root = read_json(req, fields)?;
    if let Some(v) = root
        .pointer("/responseContext/visitorData")
        .and_then(Value::as_str)
    {
        update_visitor(v);
    }
    Ok(root)
}
fn music_response(
    endpoint: &str,
    body: Value,
    fields: &str,
    complete: impl Fn(&Value) -> bool,
) -> Result<Value> {
    match post_music(endpoint, body.clone(), fields) {
        Ok(root) if complete(&root) => return Ok(root),
        #[cfg(test)]
        other => println!(
            "full fallback {endpoint} {}: {}",
            body["browseId"],
            other
                .err()
                .map(|e| e.to_string())
                .unwrap_or_else(|| "incomplete".into())
        ),
        #[cfg(not(test))]
        _ => {}
    }
    post_music(endpoint, body, "")
}

fn stream_key(video_id: &str, index: usize, quality: AudioQuality) -> String {
    format!("{video_id}|{index}|{quality:?}")
}
pub fn invalidate_stream(video_id: &str, profile_index: usize, quality: AudioQuality) {
    let mut st = STATE.lock().unwrap();
    if let Some(old) = st
        .disk
        .streams
        .remove(&stream_key(video_id, profile_index, quality))
    {
        st.heads.retain(|(url, _)| url != &old.url);
    }
    drop(st);
    save_disk_cache(None);
}
pub fn take_prefetched_head(url: &str) -> Option<PrefetchedHead> {
    let mut st = STATE.lock().unwrap();
    let index = st.heads.iter().position(|(u, _)| u == url)?;
    st.heads.remove(index).map(|(_, head)| head)
}

pub(crate) fn content_range(header: &str) -> Option<(u64, u64, u64)> {
    let (range, total) = header.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let (start, end, total) = (start.parse().ok()?, end.parse().ok()?, total.parse().ok()?);
    (start <= end && end < total).then_some((start, end, total))
}
fn fetch_head(info: &ResolvedStream) -> Result<PrefetchedHead> {
    use std::io::Read;
    let len = info
        .content_length
        .unwrap_or(PREFETCH_HEADER_BYTES)
        .min(PREFETCH_HEADER_BYTES);
    ensure!(len > 0, "Empty audio");
    // Combining a URL range with the header makes some hosts report the
    // prefix length as the entire file size in Content-Range.
    let mut resp = stream_client()
        .get(&info.url)
        .header(reqwest::header::RANGE, format!("bytes=0-{}", len - 1))
        .header(reqwest::header::USER_AGENT, &info.user_agent)
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .send()?
        .error_for_status()?;
    ensure!(
        resp.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("audio/") || v.contains("octet-stream")),
        "Invalid audio"
    );
    let total = if resp.status().as_u16() == 206 {
        let (start, end, total) = resp
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok())
            .and_then(content_range)
            .ok_or_else(|| anyhow::anyhow!("Missing range"))?;
        ensure!(start == 0 && end + 1 == len.min(total), "Wrong audio head");
        total
    } else {
        ensure!(
            resp.status().as_u16() == 200 && resp.content_length() == Some(len),
            "Invalid head length"
        );
        info.content_length.unwrap_or(0)
    };
    ensure!(
        total > 0 && info.content_length.is_none_or(|n| n == total),
        "Invalid audio length"
    );
    let mut bytes = vec![0; len.min(total) as usize];
    resp.read_exact(&mut bytes)?;
    Ok(PrefetchedHead { bytes, total })
}
fn cached_stream(st: &State, id: &str, min: usize, q: AudioQuality) -> Option<ResolvedStream> {
    (min..PLAYER_PROFILES.len()).find_map(|idx| {
        st.disk
            .streams
            .get(&stream_key(id, idx, q))
            .filter(|v| v.profile_index == idx && v.fresh(now()))
            .cloned()
    })
}
pub fn prefetch_stream(video_id: String, quality: AudioQuality) {
    static PREFETCH_TX: LazyLock<mpsc::Sender<(String, AudioQuality)>> = LazyLock::new(|| {
        let (tx, rx) = mpsc::channel::<(String, AudioQuality)>();
        let rx = Arc::new(Mutex::new(rx));
        for _ in 0..2 {
            let rx = rx.clone();
            std::thread::spawn(move || {
                loop {
                    let job = rx.lock().unwrap().recv();
                    let Ok((id, q)) = job else { break };
                    if let Ok(info) = resolve_stream(&id, 0, q)
                        && let Ok(head) = fetch_head(&info)
                    {
                        let mut st = STATE.lock().unwrap();
                        st.heads.retain(|(url, _)| url != &info.url);
                        st.heads.push_front((info.url, head));
                        st.heads.truncate(MAX_PREFETCH_BUFFERS);
                    }
                    STATE
                        .lock()
                        .unwrap()
                        .prefetching
                        .remove(&stream_key(&id, 0, q));
                }
            });
        }
        tx
    });
    ensure_disk_loaded();
    let mut st = STATE.lock().unwrap();
    if let Some(info) = cached_stream(&st, &video_id, 0, quality)
        && let Some(pos) = st.heads.iter().position(|(u, _)| *u == info.url)
    {
        let entry = st.heads.remove(pos).unwrap();
        st.heads.push_front(entry);
        return;
    }
    if st.prefetching.insert(stream_key(&video_id, 0, quality)) {
        let _ = PREFETCH_TX.send((video_id, quality));
    }
}

pub fn resolve_stream(
    video_id: &str,
    min_profile: usize,
    quality: AudioQuality,
) -> Result<ResolvedStream> {
    static IN_FLIGHT: LazyLock<Flights<Result<ResolvedStream, String>>> =
        LazyLock::new(Flights::new);
    ensure!(
        valid_id(video_id) && min_profile < PLAYER_PROFILES.len(),
        "Invalid track or profile"
    );
    ensure_disk_loaded();
    IN_FLIGHT
        .run(&stream_key(video_id, min_profile, quality), || {
            if let Some(info) =
                cached_stream(&STATE.lock().unwrap(), video_id, min_profile, quality)
            {
                return Ok(info);
            }
            let info = resolve_stream_uncached(video_id, min_profile, quality)
                .map_err(|e| e.to_string())?;
            let mut st = STATE.lock().unwrap();
            st.disk.streams.insert(
                stream_key(video_id, info.profile_index, quality),
                info.clone(),
            );
            prune_disk(&mut st.disk);
            drop(st);
            save_disk_cache(None);
            Ok(info)
        })
        .map_err(anyhow::Error::msg)
}

fn resolve_stream_uncached(
    video_id: &str,
    min: usize,
    quality: AudioQuality,
) -> Result<ResolvedStream> {
    let vd = visitor_data();
    if min == 0 {
        let ema = STATE.lock().unwrap().profile_ema_ms;
        let id = video_id.to_owned();
        let visitor = vd.clone();
        if let Some(info) = resolve_visionos(ema, quality, move |idx| {
            player_profile(&id, idx, quality, visitor.as_deref())
        }) {
            return Ok(info);
        }
    } else if min == 1
        && let Ok(info) = player_profile(video_id, 1, quality, vd.as_deref())
    {
        return Ok(info);
    }
    player_profile(video_id, 2, quality, vd.as_deref())
}
fn resolve_visionos(
    ema: [f64; 3],
    quality: AudioQuality,
    fetch: impl Fn(usize) -> Result<ResolvedStream> + Clone + Send + 'static,
) -> Option<ResolvedStream> {
    let (tx, rx) = mpsc::channel();
    let start = |idx| {
        let tx = tx.clone();
        let fetch = fetch.clone();
        std::thread::spawn(move || {
            let _ = tx.send(fetch(idx));
        });
    };

    // Profile 0 is the quality reference. Never postpone it behind profile 1.
    start(0);
    if ema[0] <= ema[1]
        && let Ok(Ok(primary)) = rx.recv_timeout(Duration::from_millis(220))
    {
        return Some(primary);
    }
    start(1);
    drop(tx);
    let mut alternate = None;
    for info in rx.into_iter().flatten() {
        if info.profile_index == 0 {
            return Some(prefer_quality(info, alternate, quality));
        }
        alternate = Some(info);
    }
    alternate
}

fn prefer_quality(
    primary: ResolvedStream,
    alternate: Option<ResolvedStream>,
    q: AudioQuality,
) -> ResolvedStream {
    if let Some(other) = alternate
        && other.format_label.ends_with("M4A")
        && other.bitrate > 0
        && match q {
            AudioQuality::Saver => other.bitrate == primary.bitrate,
            _ => other.bitrate >= primary.bitrate,
        }
    {
        other
    } else {
        primary
    }
}

fn player_request(
    video_id: &str,
    profile: &ClientProfile,
    vd: Option<&str>,
) -> reqwest::blocking::RequestBuilder {
    let mut client = json!({
        "clientName": profile.name,
        "clientVersion": profile.version,
        "osName": profile.os_name,
        "osVersion": profile.os_version,
        "deviceMake": profile.device_make,
        "deviceModel": profile.device_model,
        "hl": "en",
    });
    if let Some(sdk) = profile.android_sdk {
        client["androidSdkVersion"] = json!(sdk);
    }
    if let Some(v) = vd {
        client["visitorData"] = json!(v);
    }
    let body = json!({
        "context": { "client": client },
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
    });
    let mut req = api_client()
        .post(format!("{YOUTUBE_BASE}/player?prettyPrint=false"))
        .header(reqwest::header::USER_AGENT, profile.user_agent)
        .header("X-YouTube-Client-Name", profile.id)
        .header("X-YouTube-Client-Version", profile.version)
        .json(&body);
    if let Some(v) = vd {
        req = req.header("X-Goog-Visitor-Id", v);
    }

    req
}

fn player_profile(
    video_id: &str,
    idx: usize,
    quality: AudioQuality,
    vd: Option<&str>,
) -> Result<ResolvedStream> {
    let profile = &PLAYER_PROFILES[idx];
    let start = Instant::now();
    for fields in [PLAYER_FIELDS, ""] {
        let req = player_request(video_id, profile, vd);
        let root = match read_json(req, fields) {
            Err(_) if !fields.is_empty() => continue,
            Err(e) => return Err(e),
            Ok(root) => root,
        };
        let status = root["playabilityStatus"]["status"]
            .as_str()
            .unwrap_or_default();
        if !status.is_empty() && status != "OK" {
            bail!(
                "{}",
                root["playabilityStatus"]["reason"]
                    .as_str()
                    .unwrap_or(status)
            );
        }
        if let Some(info) = pick_audio(&root, profile, idx, quality) {
            if !fields.is_empty() && (info.duration_secs <= 0. || info.bitrate == 0) {
                continue;
            }
            let mut st = STATE.lock().unwrap();
            let ema = &mut st.profile_ema_ms[idx];
            *ema = *ema * 0.7 + start.elapsed().as_secs_f64() * 300.;
            return Ok(info);
        }
    }
    bail!("No direct AAC/Vorbis stream")
}

fn pick_audio(
    root: &Value,
    profile: &ClientProfile,
    profile_index: usize,
    quality: AudioQuality,
) -> Option<ResolvedStream> {
    let streaming = &root["streamingData"];
    let duration_secs = root["videoDetails"]["lengthSeconds"]
        .as_str()
        .and_then(|s| s.parse::<f32>().ok())
        .unwrap_or(0.);

    let mut best: Option<(u8, u64, String, String, Option<u64>)> = None;
    for key in ["adaptiveFormats", "formats"] {
        let Some(arr) = streaming[key].as_array() else {
            continue;
        };
        for f in arr {
            let Some(url_str) = f["url"].as_str() else {
                continue;
            };
            let Ok(parsed) = Url::parse(url_str) else {
                continue;
            };
            if parsed.scheme() != "https" {
                continue;
            }
            let lower = f["mimeType"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase();
            if !lower.starts_with("audio/") {
                continue;
            }
            // symphonia decodes AAC-in-MP4 and Vorbis natively (not Opus).
            let (tier, label) = if lower.contains("mp4a") || lower.starts_with("audio/mp4") {
                (2u8, "M4A")
            } else if lower.contains("vorbis") {
                (1u8, "WEBM")
            } else {
                continue;
            };
            let bitrate = f["averageBitrate"]
                .as_u64()
                .or_else(|| f["bitrate"].as_u64())
                .unwrap_or(0);
            let content_length = f["contentLength"]
                .as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .or_else(|| f["contentLength"].as_u64())
                .or_else(|| {
                    parsed
                        .query_pairs()
                        .find_map(|(k, v)| (k == "clen").then(|| v.parse::<u64>().ok()).flatten())
                });
            let better = match &best {
                None => true,
                Some((bt, bk, ..)) => match quality {
                    AudioQuality::Saver => {
                        (tier, std::cmp::Reverse(bitrate)) > (*bt, std::cmp::Reverse(*bk))
                    }
                    AudioQuality::Auto | AudioQuality::High => (tier, bitrate) > (*bt, *bk),
                },
            };
            if better {
                best = Some((
                    tier,
                    bitrate,
                    url_str.to_string(),
                    label.to_string(),
                    content_length,
                ));
            }
        }
    }
    let (_, bitrate, url, label, content_length) = best?;
    let kbps = bitrate / 1000;
    let format_label = if kbps > 0 {
        format!("{kbps} KBPS {label}")
    } else {
        label
    };
    let expires_at_unix = Url::parse(&url)
        .ok()?
        .query_pairs()
        .find(|(k, _)| k == "expire")
        .map(|(_, v)| v.parse().unwrap_or(0));
    Some(ResolvedStream {
        expires_at_unix,
        fetched_at: now(),
        bitrate,
        url,
        format_label,
        user_agent: profile.user_agent.to_string(),
        content_length,
        chunk_bytes: profile.chunk_bytes,
        duration_secs,
        profile_index,
    })
}

const GLOBAL_CHART: &str = "Trending worldwide";

pub fn is_trending(title: &str) -> bool {
    let title = title.trim().to_ascii_lowercase();
    matches!(
        title.as_str(),
        "trending" | "top songs" | "trending songs" | "trending worldwide"
    ) || title.starts_with("trending 20 ")
        || title.starts_with("trending in ")
        || title.starts_with("daily top music videos")
}

// A chart video and its soundtrack release often have different IDs and credits.
pub fn home_title(title: &str) -> String {
    let normalized = crate::search::normalize(title);
    normalized
        .split(" (from ")
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned()
}

// Only an explicitly global chart can supply ranked slides.
pub fn featured(page: &CollectionPage) -> (Vec<Track>, bool) {
    let chart = page
        .shelves
        .iter()
        .find(|s| s.title == GLOBAL_CHART && !s.tracks.is_empty());
    let source = chart.map_or(&page.tracks, |s| &s.tracks);
    let mut ids = HashSet::new();
    let mut titles = HashSet::new();
    let items = source
        .iter()
        .filter(|t| {
            !t.video_id.is_empty()
                && !t.thumbnail_url.is_empty()
                && ids.insert(&t.video_id)
                && (t.title.is_empty() || titles.insert(home_title(&t.title)))
        })
        .take(5)
        .cloned()
        .collect::<Vec<_>>();
    if items.is_empty() {
        return (page.tracks.iter().take(5).cloned().collect(), false);
    }
    (items, chart.is_some())
}

pub fn load_home() -> Result<CollectionPage> {
    let load = |body| {
        music_response("browse", body, HOME_FIELDS, |root| {
            let [carousels, shelves, playlists] = collect_shelf_nodes(root);
            carousels
                .iter()
                .chain(&shelves)
                .chain(&playlists)
                .any(|s| s["contents"].as_array().is_some_and(|a| !a.is_empty()))
        })
    };
    let (explore_res, home_res, charts_res) = std::thread::scope(|s| {
        let explore = s.spawn(|| load(json!({"browseId":"FEmusic_explore"})));
        let home = s.spawn(|| load(json!({"browseId":"FEmusic_home"})));
        let charts = s.spawn(|| {
            load(json!({"browseId":"FEmusic_charts","formData":{"selectedValues":["ZZ"]}}))
        });
        (
            explore.join().ok().and_then(Result::ok),
            home.join().ok().and_then(Result::ok),
            charts.join().ok().and_then(Result::ok),
        )
    });

    let mut page = CollectionPage::default();
    let mut seen_tracks = HashSet::new();
    let mut seen_cards = HashSet::new();
    for root in [explore_res, home_res, charts_res].into_iter().flatten() {
        parse_shelves(&root, &mut page, &mut seen_tracks, &mut seen_cards);
    }
    // Explore can inline a country ranking even when Charts requests worldwide.
    page.shelves.retain(|s| !is_trending(&s.title));
    let global = page
        .shelves
        .iter()
        .flat_map(|s| &s.cards)
        .filter(|c| c.kind == "Playlist" && c.title.to_ascii_lowercase().contains("global"))
        .collect::<Vec<_>>();
    let mut chart_tracks = Vec::new();
    for prefix in ["daily top music videos", "top 100 music videos"] {
        if let Some(chart) = global
            .iter()
            .find(|c| c.title.to_ascii_lowercase().starts_with(prefix))
            && let Ok(tracks) = browse(&chart.browse_id, chart.params.as_deref())
            && !tracks.is_empty()
        {
            chart_tracks = tracks;
            break;
        }
    }
    if !chart_tracks.is_empty() {
        chart_tracks.truncate(30);
        page.shelves.insert(
            0,
            Shelf {
                title: GLOBAL_CHART.into(),
                tracks: chart_tracks,
                ..Default::default()
            },
        );
    }
    page.shelves.retain(|s| {
        let low = s.title.to_ascii_lowercase();
        !low.contains("episode")
            && !low.contains("podcast")
            && !low.contains("moods & genres")
            && (!s.cards.is_empty() || !s.tracks.is_empty())
    });
    page.shelves.sort_by_key(|s| {
        let low = s.title.to_ascii_lowercase();
        if is_trending(&s.title) && !s.tracks.is_empty() {
            0
        } else if !s.tracks.is_empty() && !low.contains("video") {
            1
        } else if low.contains("album") {
            2
        } else if !s.cards.is_empty() {
            3
        } else {
            4
        }
    });
    seen_tracks.clear();
    page.tracks.clear();
    for shelf in &mut page.shelves {
        let mut local = HashSet::new();
        shelf.tracks.retain(|tr| local.insert(tr.video_id.clone()));
        page.tracks.extend(
            shelf
                .tracks
                .iter()
                .filter(|tr| seen_tracks.insert(tr.video_id.clone()))
                .cloned(),
        );
    }
    ensure!(
        !page.tracks.is_empty(),
        "Music library unavailable. Try again in a moment."
    );
    // Chart playlist links are useful for ranking lookup, never personal data.
    remove_playlist_suggestions(&mut page);
    save_disk_cache(Some(&page));
    Ok(page)
}

pub fn browse(browse_id: &str, params: Option<&str>) -> Result<Vec<Track>> {
    let key = (browse_id.to_owned(), params.map(str::to_owned));
    if let Some((at, tracks)) = STATE.lock().unwrap().browse_cache.get(&key)
        && at.elapsed() < Duration::from_secs(300)
    {
        return Ok(tracks.clone());
    }
    let mut body = json!({ "browseId": browse_id });
    if let Some(p) = params {
        body["params"] = json!(p);
    }
    let is_album = browse_id.starts_with("MPREb_") || browse_id.starts_with("OLAK");
    let mut tracks = post_music("browse", body.clone(), BROWSE_FIELDS)
        .map(|root| parse_browse(&root, browse_id))
        .unwrap_or_default();
    if tracks.is_empty()
        || tracks.iter().any(|t| {
            t.artist.is_empty()
                || t.thumbnail_url.is_empty()
                || (is_album && (t.duration <= 0. || t.album.is_empty()))
        })
    {
        #[cfg(test)]
        println!("full fallback browse tracks {}", tracks.len());
        match post_music("browse", body, "") {
            Ok(root) => tracks = parse_browse(&root, browse_id),
            Err(e) if tracks.is_empty() => return Err(e),
            Err(_) => {}
        }
    }
    if !tracks.is_empty() {
        remember(
            &mut STATE.lock().unwrap().browse_cache,
            key,
            tracks.clone(),
            64,
        );
    }
    Ok(tracks)
}
fn parse_browse(root: &Value, browse_id: &str) -> Vec<Track> {
    let mut page = CollectionPage::default();
    let mut seen_tracks = HashSet::new();
    let mut seen_cards = HashSet::new();
    let fallback_thumb = header_thumbnail(root);
    let fallback_artist = header_artist(root);
    let fallback_album = header_title(root);
    parse_shelves(root, &mut page, &mut seen_tracks, &mut seen_cards);
    let is_album = browse_id.starts_with("MPREb_") || browse_id.starts_with("OLAK");
    for t in &mut page.tracks {
        if t.thumbnail_url.is_empty() && !fallback_thumb.is_empty() {
            t.thumbnail_url = fallback_thumb.clone();
        }
        if t.artist.is_empty() && !fallback_artist.is_empty() {
            t.artist = fallback_artist.clone();
        }
        if is_album && t.album.is_empty() && !fallback_album.is_empty() {
            t.album = fallback_album.clone();
        }
    }
    page.tracks
}

pub fn search(query: &str, filter: crate::search::Filter) -> Result<Vec<crate::search::Hit>> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(vec![]);
    }
    let body = json!({"query":q,"params":filter.params()});
    if let Ok(root) = post_music("search", body.clone(), SEARCH_FIELDS) {
        let hits = parse_search(&root, q, filter);
        if !hits.is_empty()
            && hits
                .iter()
                .all(|h| !h.url().is_empty() && !h.subtitle().is_empty())
        {
            return Ok(hits);
        }
    }
    #[cfg(test)]
    println!("full fallback search");
    Ok(parse_search(&post_music("search", body, "")?, q, filter))
}
fn parse_search(root: &Value, q: &str, filter: crate::search::Filter) -> Vec<crate::search::Hit> {
    use crate::search::{Filter, Hit, rank};
    let mut rows = vec![];
    collect_renderers(root, "musicResponsiveListItemRenderer", &mut rows);
    if filter == Filter::Songs {
        let songs: Vec<_> = rows
            .into_iter()
            .filter_map(parse_responsive_track)
            .collect();
        return rank(q, songs.iter(), true)
            .into_iter()
            .map(Hit::Song)
            .collect();
    }
    let mut seen = HashSet::new();
    rows.into_iter()
        .filter_map(|r| {
            let (browse_id, params, kind) = parse_browse_endpoint(&r["navigationEndpoint"])?;
            let cols = &r["flexColumns"];
            let title = runs_text(&cols[0]["musicResponsiveListItemFlexColumnRenderer"]["text"]);
            let subtitle = runs_text(&cols[1]["musicResponsiveListItemFlexColumnRenderer"]["text"]);
            if title.is_empty()
                || !matches!(
                    (filter, kind),
                    (Filter::Albums, "Album") | (Filter::Artists, "Artist")
                )
                || !seen.insert(browse_id.clone())
            {
                return None;
            }
            Some(Hit::Card(BrowseCard {
                browse_id,
                params,
                title,
                subtitle,
                kind: kind.into(),
                thumbnail_url: renderer_thumbnail(r),
            }))
        })
        .take(20)
        .collect()
}

const LYRICS_TTL: Duration = Duration::from_secs(86400);
type Radio = (Vec<Track>, Option<String>);
static RADIO: LazyLock<Flights<Radio>> = LazyLock::new(Flights::new);
fn next_body(video_id: &str) -> Value {
    json!({"videoId":video_id,"playlistId":format!("RDAMVM{video_id}"),"isAudioOnly":true})
}
pub fn radio_and_lyrics_id(video_id: &str) -> Radio {
    RADIO.run(video_id, || {
        let parse = |fields: &str| {
            let root = post_music("next", next_body(video_id), fields).ok()?;
            Some((parse_next_tracks(&root), extract_lyrics_browse_id(&root)))
        };
        let partial = parse(NEXT_FULL_FIELDS);
        let complete = partial.as_ref().is_some_and(|(tracks, id)| {
            id.is_some()
                && !tracks.is_empty()
                && tracks
                    .iter()
                    .all(|t| !t.artist.is_empty() && !t.thumbnail_url.is_empty() && t.duration > 0.)
        });
        let (tracks, id) = if complete {
            partial
        } else {
            parse("").or(partial)
        }
        .unwrap_or_default();
        if !tracks.is_empty() || id.is_some() {
            remember(
                &mut STATE.lock().unwrap().lyrics_ids,
                video_id.into(),
                id.clone(),
                256,
            );
        }
        (tracks, id)
    })
}
fn lyrics_id(video_id: &str) -> Option<String> {
    if let Some((at, id)) = STATE.lock().unwrap().lyrics_ids.get(video_id)
        && at.elapsed() < LYRICS_TTL
    {
        return id.clone();
    }
    let pending = {
        let mut map = RADIO.0.lock().unwrap();
        map.get_mut(video_id).map(|waiters| {
            let (tx, rx) = mpsc::channel();
            waiters.push(tx);
            rx
        })
    };
    if let Some(rx) = pending
        && let Ok((tracks, id)) = rx.recv()
        && (!tracks.is_empty() || id.is_some())
    {
        return id;
    }
    let root = music_response("next", next_body(video_id), NEXT_LYRICS_ONLY_FIELDS, |r| {
        extract_lyrics_browse_id(r).is_some()
    })
    .ok()?;
    let id = extract_lyrics_browse_id(&root);
    if id.is_some() || !parse_next_tracks(&root).is_empty() {
        remember(
            &mut STATE.lock().unwrap().lyrics_ids,
            video_id.into(),
            id.clone(),
            256,
        );
    }
    id
}
fn choose_lyrics(yt: Option<Lyrics>, alt: Option<Lyrics>) -> Lyrics {
    if yt.as_ref().is_some_and(|l| !l.cues.is_empty()) {
        return yt.unwrap();
    }
    if alt.as_ref().is_some_and(|l| !l.cues.is_empty()) {
        return alt.unwrap();
    }
    yt.or(alt).unwrap_or_default()
}
pub fn lyrics(video_id: &str, title: &str, artist: &str, album: &str, duration: f32) -> Lyrics {
    static FLIGHTS: LazyLock<Flights<Lyrics>> = LazyLock::new(Flights::new);
    FLIGHTS.run(video_id, || {
        if let Some((at, l)) = STATE.lock().unwrap().lyrics_cache.get(video_id)
            && at.elapsed() < LYRICS_TTL
        {
            return l.clone();
        }
        let (title, artist, album) = (title.to_owned(), artist.to_owned(), album.to_owned());
        let alternate =
            std::thread::spawn(move || fetch_lrclib_lyrics(&title, &artist, &album, duration));
        let primary = lyrics_id(video_id).as_deref().and_then(fetch_yt_lyrics);
        let alt = if primary.as_ref().is_some_and(|l| !l.cues.is_empty()) {
            None
        } else {
            alternate.join().ok().flatten()
        };
        let result = choose_lyrics(primary, alt);
        if !result.text.is_empty() {
            remember(
                &mut STATE.lock().unwrap().lyrics_cache,
                video_id.into(),
                result.clone(),
                256,
            );
        }
        result
    })
}
fn fetch_yt_lyrics(browse_id: &str) -> Option<Lyrics> {
    let client = json!({
        "clientName": "ANDROID_MUSIC",
        "clientVersion": "7.21.50",
        "clientFormFactor": "SMALL_FORM_FACTOR",
        "androidSdkVersion": 33,
        "osName": "Android",
        "osVersion": "13",
        "platform": "MOBILE",
        "hl": "en",
    });
    let body = json!({ "context": { "client": client }, "browseId": browse_id });

    for fields in [LYRICS_FIELDS, ""] {
        let req = api_client()
            .post(format!("{MUSIC_BASE}/browse?prettyPrint=false"))
            .header(
                reqwest::header::USER_AGENT,
                "com.google.android.apps.youtube.music/7.21.50 (Linux; U; Android 13) gzip",
            )
            .header("X-YouTube-Client-Name", "21")
            .header("X-YouTube-Client-Version", "7.21.50")
            .json(&body);
        if let Ok(root) = read_json(req, fields)
            && let Some(t) = extract_lyrics_text(&root)
        {
            return Some(t);
        }
    }
    extract_lyrics_text(&post_music("browse", json!({"browseId":browse_id}), "").ok()?)
}

fn extract_lyrics_text(root: &Value) -> Option<Lyrics> {
    let mut timed = vec![];
    collect_renderers(root, "timedLyricsData", &mut timed);
    let mut lines = vec![];
    let mut cues = vec![];
    for entry in timed
        .into_iter()
        .flat_map(|v| v.as_array().into_iter().flatten())
    {
        if let Some(line) = entry["lyricLine"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let start = &entry["cueRange"]["startTimeMilliseconds"];
            if let Some(ms) = start.as_u64().or_else(|| start.as_str()?.parse().ok()) {
                cues.push((ms, line.to_owned()));
            }
            lines.push(line);
        }
    }
    if !lines.is_empty() {
        if cues.len() == lines.len() {
            return Some(Lyrics::timed(cues));
        }
        return Some(Lyrics {
            text: lines.join("\n"),
            ..Default::default()
        });
    }
    let mut shelves = Vec::new();
    collect_renderers(root, "musicDescriptionShelfRenderer", &mut shelves);
    for s in shelves {
        let txt = runs_text(&s["description"]);
        if !txt.trim().is_empty() {
            return Some(Lyrics {
                text: txt.trim().to_string(),
                ..Default::default()
            });
        }
    }
    None
}

fn fetch_lrclib_lyrics(title: &str, artist: &str, album: &str, duration: f32) -> Option<Lyrics> {
    let clean_title = clean_title(title);
    if clean_title.is_empty() {
        return None;
    }
    let clean_artist = artist
        .split(['·', '•', ',', ';', '&'])
        .next()
        .unwrap_or("")
        .replace(" - Topic", "")
        .trim()
        .to_string();
    let artist_lower = clean_artist.to_lowercase();
    let request = |endpoint: &str| {
        let mut url = Url::parse(&format!("https://lrclib.net/api/{endpoint}")).ok()?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("track_name", &clean_title);
            if !clean_artist.is_empty() {
                q.append_pair("artist_name", &clean_artist);
            }
            if endpoint == "get" {
                if !album.trim().is_empty() {
                    q.append_pair("album_name", album);
                }
                q.append_pair("duration", &duration.round().to_string());
            }
        }
        read_json(
            api_client()
                .get(url)
                .header(reqwest::header::USER_AGENT, "Gatefold/0.1"),
            "",
        )
        .ok()
    };
    let mut plain = None;
    let mut parse = |item: &Value| -> Option<Lyrics> {
        let secs = item["duration"].as_f64().unwrap_or_default() as f32;
        if duration > 0. && secs > 0. && (duration - secs).abs() > 5. {
            return None;
        }
        if !clean_title.eq_ignore_ascii_case(item["trackName"].as_str()?) {
            return None;
        }
        if !clean_artist.is_empty()
            && !item["artistName"]
                .as_str()?
                .to_lowercase()
                .split(['·', '•', ',', ';', '&'])
                .any(|a| a.trim() == artist_lower)
        {
            return None;
        }
        if let Some(raw) = item["syncedLyrics"].as_str() {
            let lines = Lyrics::lrc(raw);
            if !lines.cues.is_empty() {
                return Some(lines);
            }
        }
        if plain.is_none()
            && let Some(txt) = item["plainLyrics"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
        {
            plain = Some(Lyrics {
                text: txt.trim().to_string(),
                ..Default::default()
            });
        }
        None
    };
    if duration > 0.
        && !clean_artist.is_empty()
        && let Some(item) = request("get")
        && let Some(lines) = parse(&item)
    {
        return Some(lines);
    }
    if let Some(items) = request("search")
        && let Some(arr) = items.as_array()
    {
        for item in arr {
            if let Some(lines) = parse(item) {
                return Some(lines);
            }
        }
    }
    plain
}

fn clean_title(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    for cut in [
        " (feat.",
        " (ft.",
        " (Official",
        " [Official",
        " (Lyrics",
        " [Lyrics",
        " (Audio",
        " [Audio",
        " (Music Video",
        " - Topic",
    ] {
        if let Some(i) = s.to_ascii_lowercase().find(&cut.to_ascii_lowercase()) {
            s.truncate(i);
        }
    }
    s.trim().to_string()
}

fn normalize_thumb(url: &str) -> String {
    if (url.contains("googleusercontent.com") || url.contains("yt3.ggpht.com"))
        && let Some(idx) = url.rfind('=')
    {
        return format!("{}=w544-h544-l90-rj", &url[..idx]);
    }
    url.to_string()
}

fn runs_text(val: &Value) -> String {
    if let Some(s) = val["simpleText"].as_str() {
        return s.to_string();
    }
    if let Some(runs) = val["runs"].as_array() {
        return runs
            .iter()
            .filter_map(|r| r["text"].as_str())
            .collect::<String>();
    }
    String::new()
}

fn best_thumbnail(val: &Value) -> String {
    let raw = val["thumbnails"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .max_by_key(|t| t["width"].as_u64().unwrap_or(0))
                .and_then(|t| t["url"].as_str())
        })
        .unwrap_or_default();
    normalize_thumb(raw)
}

fn renderer_thumbnail(r: &Value) -> String {
    for path in [
        &r["thumbnail"]["musicThumbnailRenderer"]["thumbnail"],
        &r["thumbnailRenderer"]["musicThumbnailRenderer"]["thumbnail"],
        &r["thumbnail"],
    ] {
        let u = best_thumbnail(path);
        if !u.is_empty() {
            return u;
        }
    }
    String::new()
}

fn header_thumbnail(root: &Value) -> String {
    for key in [
        "musicResponsiveHeaderRenderer",
        "musicDetailHeaderRenderer",
        "musicImmersiveHeaderRenderer",
    ] {
        let mut out = Vec::new();
        collect_renderers(root, key, &mut out);
        if let Some(h) = out.first() {
            let u = renderer_thumbnail(h);
            if !u.is_empty() {
                return u;
            }
        }
    }
    String::new()
}

fn header_artist(root: &Value) -> String {
    for key in ["musicResponsiveHeaderRenderer", "musicDetailHeaderRenderer"] {
        let mut out = Vec::new();
        collect_renderers(root, key, &mut out);
        if let Some(h) = out.first() {
            let s = runs_text(&h["straplineTextOne"]);
            if !s.is_empty() {
                return s;
            }
        }
    }
    String::new()
}

fn header_title(root: &Value) -> String {
    for key in [
        "musicResponsiveHeaderRenderer",
        "musicDetailHeaderRenderer",
        "musicImmersiveHeaderRenderer",
    ] {
        let mut out = Vec::new();
        collect_renderers(root, key, &mut out);
        if let Some(h) = out.first() {
            let s = runs_text(&h["title"]);
            if !s.is_empty() {
                return s;
            }
        }
    }
    String::new()
}

fn parse_duration(text: &str) -> f32 {
    let mut parts: Vec<&str> = text.trim().split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return 0.;
    }
    parts.reverse();
    let mut total = 0f32;
    let mut mult = 1f32;
    for p in parts {
        let Ok(n) = p.parse::<f32>() else {
            return 0.;
        };
        total += n * mult;
        mult *= 60.;
    }
    total
}

fn collect_renderers<'a>(root: &'a Value, name: &str, out: &mut Vec<&'a Value>) {
    match root {
        Value::Object(map) => {
            if let Some(v) = map.get(name) {
                out.push(v);
            }
            for v in map.values() {
                collect_renderers(v, name, out);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                collect_renderers(v, name, out);
            }
        }
        _ => {}
    }
}

fn page_type_kind(page_type: &str) -> &'static str {
    if page_type.contains("ARTIST") {
        "Artist"
    } else if page_type.contains("ALBUM") {
        "Album"
    } else if page_type.contains("PLAYLIST") {
        "Playlist"
    } else {
        "Collection"
    }
}

fn parse_browse_endpoint(ep: &Value) -> Option<(String, Option<String>, &'static str)> {
    let browse = &ep["browseEndpoint"];
    let browse_id = browse["browseId"].as_str()?.to_string();
    if browse_id.is_empty() {
        return None;
    }
    let page_type = browse["browseEndpointContextSupportedConfigs"]
        ["browseEndpointContextMusicConfig"]["pageType"]
        .as_str()
        .unwrap_or_default();
    let kind = page_type_kind(page_type);
    Some((
        browse_id,
        browse["params"].as_str().map(str::to_string),
        kind,
    ))
}

fn parse_responsive_track(r: &Value) -> Option<Track> {
    let video_id = r["playlistItemData"]["videoId"]
        .as_str()
        .or_else(|| {
            r["overlay"]["musicItemThumbnailOverlayRenderer"]["content"]["musicPlayButtonRenderer"]
                ["playNavigationEndpoint"]["watchEndpoint"]["videoId"]
                .as_str()
        })
        .or_else(|| {
            r["flexColumns"][0]["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"][0]
                ["navigationEndpoint"]["watchEndpoint"]["videoId"]
                .as_str()
        })?;
    if !valid_id(video_id) {
        return None;
    }
    let cols = r["flexColumns"].as_array()?;
    let title = runs_text(&cols.first()?["musicResponsiveListItemFlexColumnRenderer"]["text"]);
    if title.trim().is_empty() {
        return None;
    }
    let mut artist = String::new();
    let mut album = String::new();
    let mut album_id = None;
    let mut duration = 0f32;
    if let Some(runs) = cols
        .get(1)
        .and_then(|c| c["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"].as_array())
    {
        for run in runs {
            let text = run["text"].as_str().unwrap_or_default().trim();
            if text.is_empty() || matches!(text, "•" | "·" | "," | "&") {
                continue;
            }
            let browse = &run["navigationEndpoint"]["browseEndpoint"];
            let bid = browse["browseId"].as_str().unwrap_or_default();
            let page_type =
                browse["browseEndpointContextSupportedConfigs"]["browseEndpointContextMusicConfig"]
                    ["pageType"]
                    .as_str()
                    .unwrap_or_default();
            if page_type.contains("ALBUM") {
                album = text.to_string();
                if !bid.is_empty() && album_id.is_none() {
                    album_id = Some(bid.to_string());
                }
            } else if page_type.contains("ARTIST") {
                if artist.is_empty() {
                    artist = text.to_string();
                } else {
                    artist.push_str(", ");
                    artist.push_str(text);
                }
            } else if parse_duration(text) > 0. {
                duration = parse_duration(text);
            } else if artist.is_empty()
                && !matches!(
                    text.to_ascii_lowercase().as_str(),
                    "song" | "video" | "single" | "ep"
                )
                && !text.contains("views")
                && !text.contains("plays")
            {
                artist = text.to_string();
            }
        }
    }
    if duration <= 0.
        && let Some(col0) = r["fixedColumns"].as_array().and_then(|a| a.first())
    {
        duration = parse_duration(&runs_text(
            &col0["musicResponsiveListItemFixedColumnRenderer"]["text"],
        ));
    }
    Some(Track {
        video_id: video_id.to_string(),
        title,
        artist,
        album,
        album_id,
        duration,
        thumbnail_url: renderer_thumbnail(r),
    })
}

fn parse_two_row(r: &Value) -> (Option<Track>, Option<BrowseCard>) {
    let title = runs_text(&r["title"]);
    if title.trim().is_empty() {
        return (None, None);
    }
    let subtitle = runs_text(&r["subtitle"]);
    let thumbnail_url = renderer_thumbnail(r);
    if let Some((browse_id, params, kind)) = parse_browse_endpoint(&r["navigationEndpoint"])
        && (browse_id.starts_with("MPREb_")
            || browse_id.starts_with("OLAK")
            || browse_id.starts_with("VL")
            || browse_id.starts_with("PL")
            || browse_id.starts_with("RDCLAK")
            || kind == "Artist")
    {
        return (
            None,
            Some(BrowseCard {
                browse_id,
                params,
                title,
                subtitle,
                kind: kind.into(),
                thumbnail_url,
            }),
        );
    }
    let Some(video_id) = r["navigationEndpoint"]["watchEndpoint"]["videoId"]
        .as_str()
        .filter(|s| valid_id(s))
    else {
        return (None, None);
    };
    (
        Some(Track {
            video_id: video_id.to_string(),
            title,
            artist: subtitle
                .split('•')
                .map(str::trim)
                .find(|s| {
                    !matches!(*s, "Video" | "Song" | "Single")
                        && !s.ends_with(" views")
                        && !s.ends_with(" plays")
                        && parse_duration(s) == 0.
                })
                .unwrap_or_default()
                .to_string(),
            album: String::new(),
            album_id: None,
            duration: subtitle
                .split('•')
                .map(parse_duration)
                .find(|&d| d > 0.)
                .unwrap_or_default(),
            thumbnail_url,
        }),
        None,
    )
}

fn collect_shelf_nodes(root: &Value) -> [Vec<&Value>; 3] {
    fn visit<'a>(node: &'a Value, out: &mut [Vec<&'a Value>; 3]) {
        match node {
            Value::Object(map) => {
                for (key, v) in map {
                    match key.as_str() {
                        "musicCarouselShelfRenderer" => out[0].push(v),
                        "musicShelfRenderer" => out[1].push(v),
                        "musicPlaylistShelfRenderer" => out[2].push(v),
                        _ => {}
                    }
                    visit(v, out);
                }
            }
            Value::Array(items) => {
                for v in items {
                    visit(v, out)
                }
            }
            _ => {}
        }
    }
    let mut out = Default::default();
    visit(root, &mut out);
    out
}

fn parse_shelves(
    root: &Value,
    page: &mut CollectionPage,
    seen_tracks: &mut HashSet<String>,
    seen_cards: &mut HashSet<String>,
) {
    let [carousels, songs, playlists] = collect_shelf_nodes(root);
    for c in carousels {
        let title = runs_text(&c["header"]["musicCarouselShelfBasicHeaderRenderer"]["title"]);
        let mut shelf = Shelf {
            title,
            ..Default::default()
        };
        if let Some(items) = c["contents"].as_array() {
            for item in items {
                if let Some(r) = item.get("musicTwoRowItemRenderer") {
                    let (tr, card) = parse_two_row(r);
                    if let Some(t) = tr {
                        if seen_tracks.insert(t.video_id.clone()) {
                            page.tracks.push(t.clone());
                        }
                        shelf.tracks.push(t);
                    } else if let Some(b) = card
                        && seen_cards.insert(b.browse_id.clone())
                    {
                        shelf.cards.push(b);
                    }
                } else if let Some(r) = item.get("musicResponsiveListItemRenderer") {
                    if let Some(t) = parse_responsive_track(r) {
                        if seen_tracks.insert(t.video_id.clone()) {
                            page.tracks.push(t.clone());
                        }
                        shelf.tracks.push(t);
                    } else if let Some((browse_id, params, "Artist")) =
                        parse_browse_endpoint(&r["navigationEndpoint"])
                        && seen_cards.insert(browse_id.clone())
                    {
                        let title = runs_text(
                            &r["flexColumns"][0]["musicResponsiveListItemFlexColumnRenderer"]["text"],
                        );
                        if !title.is_empty() {
                            shelf.cards.push(BrowseCard {
                                browse_id,
                                params,
                                title,
                                subtitle: String::new(),
                                kind: "Artist".into(),
                                thumbnail_url: renderer_thumbnail(r),
                            });
                        }
                    }
                }
            }
        }
        if !shelf.cards.is_empty() || !shelf.tracks.is_empty() {
            page.shelves.push(shelf);
        }
    }
    for shelves in [songs, playlists] {
        for s in shelves {
            let mut shelf = Shelf {
                title: runs_text(&s["title"]),
                ..Default::default()
            };
            if let Some(items) = s["contents"].as_array() {
                for item in items {
                    if let Some(r) = item.get("musicResponsiveListItemRenderer")
                        && let Some(t) = parse_responsive_track(r)
                    {
                        if seen_tracks.insert(t.video_id.clone()) {
                            page.tracks.push(t.clone());
                        }
                        shelf.tracks.push(t);
                    }
                }
            }
            if !shelf.tracks.is_empty() {
                page.shelves.push(shelf);
            }
        }
    }
}

fn parse_next_tracks(root: &Value) -> Vec<Track> {
    let mut items = Vec::new();
    collect_renderers(root, "playlistPanelVideoRenderer", &mut items);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for r in items {
        if r["isPlayable"].as_bool() == Some(false) {
            continue;
        }
        let Some(video_id) = r["videoId"]
            .as_str()
            .or_else(|| {
                r.pointer("/navigationEndpoint/watchEndpoint/videoId")
                    .and_then(Value::as_str)
            })
            .filter(|s| valid_id(s))
        else {
            continue;
        };
        let title = runs_text(&r["title"]);
        if title.trim().is_empty() || !seen.insert(video_id.to_string()) {
            continue;
        }
        let mut artist = runs_text(&r["shortBylineText"]);
        if artist.is_empty() {
            artist = runs_text(&r["longBylineText"]);
        }
        out.push(Track {
            video_id: video_id.to_string(),
            title,
            artist,
            album: String::new(),
            album_id: None,
            duration: parse_duration(&runs_text(&r["lengthText"])),
            thumbnail_url: renderer_thumbnail(r),
        });
    }
    out
}

fn extract_lyrics_browse_id(root: &Value) -> Option<String> {
    let mut tabs = Vec::new();
    collect_renderers(root, "tabRenderer", &mut tabs);
    for t in tabs {
        let title = t["title"].as_str().unwrap_or_default();
        let browse_id = t["endpoint"]["browseEndpoint"]["browseId"]
            .as_str()
            .unwrap_or_default();
        if (title.eq_ignore_ascii_case("Lyrics") || browse_id.starts_with("MPLYt"))
            && !browse_id.is_empty()
        {
            return Some(browse_id.to_string());
        }
    }
    None
}
#[cfg(test)]
#[test]
#[ignore = "live metadata and artwork timings, use isolated LOCALAPPDATA"]
fn latency_probe() {
    use crate::search::{Filter, Hit};
    let start = Instant::now();
    let page = load_home().unwrap();
    println!(
        "home {} ms, {} tracks",
        start.elapsed().as_millis(),
        page.tracks.len()
    );
    for (filter, q) in [
        (Filter::Songs, "the night we met"),
        (Filter::Artists, "arijit singh"),
        (Filter::Albums, "strange trails"),
    ] {
        let start = Instant::now();
        let hits = search(q, filter).unwrap();
        println!(
            "{} {} ms, {} hits",
            filter.label(),
            start.elapsed().as_millis(),
            hits.len()
        );
        if let Some(Hit::Card(c)) = hits.first() {
            for _ in 0..2 {
                let start = Instant::now();
                let tracks = browse(&c.browse_id, c.params.as_deref()).unwrap();
                println!(
                    "browse {} us, {} tracks, {} artists, {} covers, {} durations",
                    start.elapsed().as_micros(),
                    tracks.len(),
                    tracks.iter().filter(|t| !t.artist.is_empty()).count(),
                    tracks
                        .iter()
                        .filter(|t| !t.thumbnail_url.is_empty())
                        .count(),
                    tracks.iter().filter(|t| t.duration > 0.).count()
                );
            }
        }
    }
    if let Some(t) = page
        .tracks
        .iter()
        .find(|t| wide_thumbnail(&t.thumbnail_url).is_some())
    {
        let start = Instant::now();
        let (tracks, id) = radio_and_lyrics_id(&t.video_id);
        println!(
            "next {} ms, {} tracks, lyrics id {}",
            start.elapsed().as_millis(),
            tracks.len(),
            id.is_some()
        );
        for _ in 0..2 {
            let start = Instant::now();
            let (bytes, _) = fetch_priority_art(&t.thumbnail_url).unwrap();
            let img = image::load_from_memory(&bytes).unwrap();
            println!(
                "art {} us, {}x{} {} bytes",
                start.elapsed().as_micros(),
                img.width(),
                img.height(),
                bytes.len()
            );
        }
    }
    for host in [
        "music.youtube.com",
        "www.youtube.com",
        "i.ytimg.com",
        "lh3.googleusercontent.com",
        "lrclib.net",
    ] {
        let client = if host == "i.ytimg.com" || host == "lh3.googleusercontent.com" {
            art_client()
        } else {
            api_client()
        };
        let resp = client.head(format!("https://{host}/")).send().unwrap();
        println!("{host} {:?}", resp.version());
        assert_eq!(resp.version(), reqwest::Version::HTTP_2);
    }
}

#[cfg(test)]
mod home_tests {
    use super::*;
    #[test]
    #[ignore = "live player metadata only, does not request audio"]
    fn player_metadata_quality() {
        let page = load_cached_home().unwrap_or_else(|| load_home().unwrap());
        let id = &page.tracks[0].video_id;
        let vd = visitor_data();
        let mut valid = 0;
        for (index, profile) in PLAYER_PROFILES.iter().enumerate() {
            let check = |fields: &str| {
                let start = Instant::now();
                let result = read_json(player_request(id, profile, vd.as_deref()), fields);
                println!(
                    "profile {index}, masked {}, {}ms, status {}",
                    !fields.is_empty(),
                    start.elapsed().as_millis(),
                    match &result {
                        Ok(root) => root["playabilityStatus"]["status"].to_string(),
                        Err(e) => e.to_string(),
                    }
                );
                result
                    .ok()
                    .and_then(|root| pick_audio(&root, profile, index, AudioQuality::High))
            };
            let full = check("");
            let masked = check(PLAYER_FIELDS);
            if let Some(full) = full {
                let masked = masked.expect("masked stream missing");
                assert_eq!(full.format_label, masked.format_label);
                assert_eq!(full.bitrate, masked.bitrate);
                assert_eq!(full.content_length, masked.content_length);
                assert_eq!(full.duration_secs, masked.duration_secs);
                println!(
                    "profile {index} same codec, {} bps, {:?} bytes",
                    masked.bitrate, masked.content_length
                );
                valid += 1;
            }
        }
        assert!(valid > 0, "No playable metadata returned");
        let start = Instant::now();
        let resolved = resolve_stream_uncached(id, 0, AudioQuality::High).unwrap();
        println!(
            "selected profile {} at {} bps in {:?}",
            resolved.profile_index,
            resolved.bitrate,
            start.elapsed()
        );
    }

    fn fixture_stream(quality: AudioQuality) -> ResolvedStream {
        let root = json!({"videoDetails":{"lengthSeconds":"214"},"streamingData":{"adaptiveFormats":[
            {"mimeType":"audio/mp4","url":"https://example.com/s?expire=4000","averageBitrate":48000},
            {"mimeType":"audio/mp4","url":"https://example.com/t?xexpire=8&expire=9000&clen=512","averageBitrate":128100},
            {"mimeType":"audio/mp4","url":"https://example.com/x","averageBitrate":128000},
            {"mimeType":"audio/webm; codecs=opus","url":"https://example.com/a","bitrate":200000}
        ]}});
        pick_audio(&root, &PLAYER_PROFILES[0], 0, quality).unwrap()
    }
    #[test]
    fn bitrate_selection_and_stream_expiration() {
        let best = fixture_stream(AudioQuality::High);
        let saver = fixture_stream(AudioQuality::Saver);
        assert_eq!(best.bitrate, 128100);
        assert_eq!(best.content_length, Some(512));
        assert_eq!(best.duration_secs, 214.);
        assert!(best.fresh(8399));
        assert!(!best.fresh(8400));
        assert_eq!(saver.bitrate, 48000);
        assert_eq!(
            prefer_quality(best.clone(), Some(saver), AudioQuality::High).bitrate,
            best.bitrate
        );
        let mut auto = fixture_stream(AudioQuality::Auto);
        assert_eq!(auto.bitrate, best.bitrate);
        auto.expires_at_unix = None;
        assert!(auto.fresh(auto.fetched_at + 10799));
        assert!(!auto.fresh(auto.fetched_at + 10800));
    }

    #[test]
    fn hd_art_fast_hit_miss_and_cancel() {
        let delay = Duration::from_secs(2);
        let first = race_hd("webp".into(), "jpeg".into(), delay, |source, _| {
            assert_eq!(source, "webp");
            Some(vec![1])
        });
        assert_eq!(first, Some((vec![1], "webp".into())));
        let second = race_hd("webp".into(), "jpeg".into(), delay, |source, _| {
            (source == "jpeg").then(|| vec![2])
        });
        assert_eq!(second, Some((vec![2], "jpeg".into())));
        assert!(race_hd("webp".into(), "jpeg".into(), delay, |_, _| None).is_none());

        let (tx, rx) = mpsc::channel();
        let slow = race_hd(
            "webp".into(),
            "jpeg".into(),
            Duration::ZERO,
            move |source, stop| {
                if source == "jpeg" {
                    return Some(vec![3]);
                }
                let started = Instant::now();
                while !stop.load(Ordering::Relaxed) && started.elapsed() < delay {
                    std::thread::sleep(Duration::from_millis(1));
                }
                tx.send(stop.load(Ordering::Relaxed)).unwrap();
                None
            },
        );
        assert_eq!(slow, Some((vec![3], "jpeg".into())));
        assert!(rx.recv_timeout(delay).unwrap());
    }

    #[test]
    fn faster_alternate_starts_alongside_quality_reference() {
        let (began, starts) = mpsc::channel();
        let controller = std::thread::spawn(move || {
            resolve_visionos([300., 100., 500.], AudioQuality::High, move |idx| {
                let (release, wait) = mpsc::channel();
                began.send((idx, release)).unwrap();
                wait.recv_timeout(Duration::from_secs(2)).unwrap();
                let mut stream = fixture_stream(if idx == 0 {
                    AudioQuality::High
                } else {
                    AudioQuality::Saver
                });
                stream.profile_index = idx;
                Ok(stream)
            })
        });
        // Both calls must be running before either is allowed to complete.
        let mut calls = [
            starts.recv_timeout(Duration::from_secs(1)).unwrap(),
            starts.recv_timeout(Duration::from_secs(1)).unwrap(),
        ];
        calls.sort_by_key(|(idx, _)| *idx);
        assert_eq!((calls[0].0, calls[1].0), (0, 1));
        calls[1].1.send(()).unwrap();
        calls[0].1.send(()).unwrap();
        let chosen = controller.join().unwrap().unwrap();
        assert_eq!(chosen.bitrate, 128100);
        assert_eq!(chosen.profile_index, 0);
    }

    #[test]
    fn profile_zero_fast_path_and_fallback() {
        let fast = resolve_visionos([100., 300., 500.], AudioQuality::High, |idx| {
            assert_eq!(idx, 0);
            Ok(fixture_stream(AudioQuality::High))
        });
        assert_eq!(fast.unwrap().profile_index, 0);
        let fallback = resolve_visionos([100., 300., 500.], AudioQuality::High, |idx| {
            if idx == 0 {
                bail!("unavailable");
            }
            let mut stream = fixture_stream(AudioQuality::High);
            stream.profile_index = idx;
            Ok(stream)
        });
        assert_eq!(fallback.unwrap().profile_index, 1);
    }

    #[test]
    fn requests_coalesce_and_release_after_errors() {
        let flights = Arc::new(Flights::<Result<usize, usize>>::new());
        let (start, ready) = mpsc::channel();
        let (finish, done) = mpsc::channel();
        let f = flights.clone();
        let first = std::thread::spawn(move || {
            f.run("query", || {
                start.send(()).unwrap();
                done.recv().unwrap();
                Err(99)
            })
        });
        ready.recv_timeout(Duration::from_secs(3)).unwrap();
        let f = flights.clone();
        let second = std::thread::spawn(move || f.run("query", || Ok(1)));
        let wait = Instant::now();
        while flights.0.lock().unwrap()["query"].is_empty() {
            assert!(wait.elapsed() < Duration::from_secs(3));
            std::thread::yield_now();
        }
        finish.send(()).unwrap();
        assert_eq!(first.join().unwrap(), Err(99));
        assert_eq!(second.join().unwrap(), Err(99));
        assert_eq!(flights.run("query", || Ok(2)), Ok(2));
    }

    #[test]
    fn cache_migration_expiry_and_limits() {
        let mut disk: DiskCache =
            serde_json::from_value(json!({"home":null,"visitor_data":"old"})).unwrap();
        assert_eq!(disk.visitor_fetched_at, 0);
        assert!(disk.streams.is_empty());
        let mut info = fixture_stream(AudioQuality::Auto);
        info.expires_at_unix = Some(now() + 1200);
        for i in 0..132 {
            disk.streams.insert(i.to_string(), info.clone());
        }
        disk.missing_wide.insert("expired".into(), now() - 21601);
        disk.missing_wide.insert("recent".into(), now());
        prune_disk(&mut disk);
        assert_eq!(disk.streams.len(), 128);
        assert_eq!(disk.missing_wide.len(), 1);
        assert_eq!(disk.streams.values().next().unwrap().bitrate, 128100);
        let mut entries = Cache::new();
        for i in 0..300 {
            remember(&mut entries, i, i, 256);
        }
        assert_eq!(entries.len(), 256);
    }

    #[test]
    fn lyrics_keep_source_and_timing_priority() {
        let plain = |s: &str| Lyrics {
            text: s.into(),
            ..Default::default()
        };
        let timed = |s: &str| Lyrics::timed(vec![(300, s.into())]);
        for (yt, lr, expected) in [
            (Some(timed("a")), Some(timed("b")), "a"),
            (Some(plain("a")), Some(timed("b")), "b"),
            (Some(plain("a")), Some(plain("b")), "a"),
            (None, Some(plain("b")), "b"),
        ] {
            assert_eq!(choose_lyrics(yt, lr).text, expected);
        }
    }

    #[test]
    fn artwork_formats_and_range_validation() {
        for host in ["lh3.googleusercontent.com", "yt3.ggpht.com"] {
            let url = format!("https://{host}/a");
            assert_eq!(
                normalize_thumb(&format!("{url}=w80")),
                format!("{url}=w544-h544-l90-rj")
            );
        }
        assert_eq!(content_range("bytes 50-99/100"), Some((50, 99, 100)));
        for bad in ["bytes 50-100/100", "bytes 5-1/8", "bytes 0-4/*", "bogus"] {
            assert!(content_range(bad).is_none());
        }
    }

    #[test]
    fn chart_order_is_distinct_and_never_padded_with_recommendations() {
        let track = |id: &str| Track {
            video_id: id.into(),
            thumbnail_url: "cover".into(),
            ..Default::default()
        };
        let mut page = CollectionPage {
            tracks: vec![track("other")],
            ..Default::default()
        };
        assert!(!featured(&page).1);
        page.shelves.push(Shelf {
            title: GLOBAL_CHART.into(),
            tracks: vec![track("b"), track("b"), track("a")],
            ..Default::default()
        });
        assert_eq!(featured(&page), (vec![track("b"), track("a")], true));
        page.shelves[0].title = "Trending".into();
        assert!(!featured(&page).1);
    }

    #[test]
    fn home_groups_chart_videos_with_soundtrack_releases() {
        assert_eq!(
            home_title("City Lights"),
            home_title("CITY LIGHTS (From \"Sample\")")
        );
        assert_ne!(home_title("City Lights"), home_title("City Lights (Live)"));
    }

    #[test]
    fn timed_lines_keep_their_original_cues() {
        let sheet = extract_lyrics_text(&json!({"timedLyricsData":[
            {"lyricLine":"Sample A","cueRange":{"startTimeMilliseconds":"1280"}},
            {"lyricLine":"Sample B","cueRange":{"startTimeMilliseconds":3600}}
        ]}))
        .unwrap();
        assert_eq!(sheet.active(1279), None);
        assert_eq!(sheet.active(1280), Some(0));
        assert_eq!(sheet.active(3600), Some(1));
    }

    #[test]
    fn artwork_resolution_and_rank_labels() {
        assert_eq!(
            wide_thumbnail("https://i.ytimg.com/vi/abcdef12345/hqdefault.jpg?size=400").as_deref(),
            Some("https://i.ytimg.com/vi_webp/abcdef12345/maxresdefault.webp")
        );
        assert!(wide_thumbnail("https://example.com/vi/abcdef12345/a.jpg").is_none());
        assert!(!is_trending("Trending community playlists"));
        assert!(is_trending("Trending"));
        assert!(is_trending("Top songs"));
    }

    #[test]
    #[ignore = "live metadata only"]
    fn search_filters() {
        use crate::search::Filter;
        for (kind, q) in [
            (Filter::Songs, "the night we met"),
            (Filter::Artists, "arijit singh"),
            (Filter::Albums, "strange trails"),
        ] {
            let start = Instant::now();
            let results = search(q, kind).unwrap();
            println!(
                "{}: {} in {:?}, first {}",
                kind.label(),
                results.len(),
                start.elapsed(),
                results[0].title()
            );
            assert!(results[0].title().to_lowercase().contains(q));
        }
    }
    #[test]
    #[ignore = "live catalog metadata"]
    fn related_songs_feed_home() {
        let page = load_home().unwrap();
        let seed = featured(&page).0[0].clone();
        let tracks = radio_and_lyrics_id(&seed.video_id).0;
        let mut history = crate::model::Listening::default();
        history.record(seed.clone());
        history.related.insert(seed.video_id.clone(), tracks);
        let picks = history.picks();
        assert!(picks.len() >= 4);
        assert!(picks.iter().all(|t| t.video_id != seed.video_id));
    }

    #[test]
    #[ignore = "live metadata check, run with isolated LOCALAPPDATA"]
    fn library_metadata() {
        let page = load_home().unwrap();
        for s in &page.shelves {
            println!(
                "{}  {} tracks, {} cards",
                s.title,
                s.tracks.len(),
                s.cards.len()
            );
        }
        let (slides, chart) = featured(&page);
        assert!(chart);
        assert_eq!(slides.len(), 5);
        assert!(
            slides
                .iter()
                .all(|t| !t.title.is_empty() && !t.artist.is_empty())
        );
        assert!(
            page.shelves
                .iter()
                .any(|s| s.cards.iter().any(|c| c.kind == "Artist"))
        );
    }
}
