use crate::{
    innertube::{self, PLAYER_PROFILES, ResolvedStream},
    model::AudioQuality,
};
use anyhow::{Result, bail, ensure};
use rodio::{Decoder, OutputStream, OutputStreamBuilder, Sink, Source};
use std::{
    io::{BufReader, Cursor, Read, Seek, SeekFrom},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

const FIRST_CHUNK: u64 = 256 * 1024;
const MAX_STREAM_BYTES: u64 = 96 * 1024 * 1024;

pub struct AudioState {
    pub playing: AtomicBool,
    pub loading: AtomicBool,
    pub finished: AtomicBool,
    pub pos_ms: AtomicU64,
    pub duration_ms: AtomicU64,
    generation: AtomicU64,
    format: Mutex<String>,
    error: Mutex<Option<String>>,
    peaks: Mutex<Arc<[f32; 512]>>,
}

impl AudioState {
    fn new() -> Self {
        Self {
            playing: AtomicBool::new(false),
            loading: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            pos_ms: AtomicU64::new(0),
            duration_ms: AtomicU64::new(0),
            generation: AtomicU64::new(0),
            format: Mutex::new(String::new()),
            error: Mutex::new(None),
            peaks: Mutex::new(Arc::new([0.; 512])),
        }
    }

    pub fn format_label(&self) -> String {
        self.format.lock().unwrap().clone()
    }

    pub fn error(&self) -> Option<String> {
        self.error.lock().unwrap().clone()
    }

    pub fn peaks(&self) -> Arc<[f32; 512]> {
        self.peaks.lock().unwrap().clone()
    }

    pub fn take_finished(&self) -> bool {
        self.finished.swap(false, Ordering::AcqRel)
    }
}

enum Cmd {
    LoadReady(u64, Result<BuiltDecoder>),
    SeekReady(u64, u64, Result<BuiltDecoder>),
    Shutdown,
    Load {
        video_id: String,
        duration_hint: f32,
        quality: AudioQuality,
        generation: u64,
    },
    Play,
    Pause,
    Seek(f32),
    Volume(f32),
}

pub struct AudioEngine {
    tx: mpsc::Sender<Cmd>,
    pub state: Arc<AudioState>,
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.state.generation.fetch_add(1, Ordering::AcqRel);
        let _ = self.tx.send(Cmd::Shutdown);
    }
}
impl AudioEngine {
    pub fn new(initial_volume: f32) -> Self {
        let (tx, rx) = mpsc::channel();
        let state = Arc::new(AudioState::new());
        let worker_state = state.clone();
        let sender = tx.clone();
        std::thread::Builder::new()
            .name("gatefold-audio".into())
            .spawn(move || audio_loop(rx, sender, worker_state, initial_volume))
            .expect("spawn audio thread");
        Self { tx, state }
    }

    pub fn load(
        &self,
        video_id: String,
        duration_hint: f32,
        quality: AudioQuality,
        auto_play: bool,
    ) {
        let generation = self.state.generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.state.finished.store(false, Ordering::Release);
        self.state.loading.store(true, Ordering::Release);
        self.state.playing.store(auto_play, Ordering::Release);
        self.state.pos_ms.store(0, Ordering::Release);
        self.state
            .duration_ms
            .store((duration_hint.max(0.) * 1000.) as u64, Ordering::Release);
        *self.state.error.lock().unwrap() = None;
        *self.state.format.lock().unwrap() = "CONNECTING".into();
        *self.state.peaks.lock().unwrap() = Arc::new([0.; 512]);
        let _ = self.tx.send(Cmd::Load {
            video_id,
            duration_hint,
            quality,
            generation,
        });
    }

    pub fn play(&self) {
        self.state.finished.store(false, Ordering::Release);
        self.state.playing.store(true, Ordering::Release);
        let _ = self.tx.send(Cmd::Play);
    }

    pub fn pause(&self) {
        self.state.playing.store(false, Ordering::Release);
        let _ = self.tx.send(Cmd::Pause);
    }

    pub fn seek(&self, secs: f32) {
        let target = secs.max(0.);
        self.state
            .pos_ms
            .store((target * 1000.) as u64, Ordering::Release);
        let _ = self.tx.send(Cmd::Seek(target));
    }

    pub fn set_volume(&self, vol: f32) {
        let _ = self.tx.send(Cmd::Volume(vol.clamp(0., 1.)));
    }
}

struct BufInner {
    data: Vec<u8>,
    frozen: Option<Arc<[u8]>>,
    expected: u64,
    done: bool,
    err: Option<String>,
}

struct SharedBuf {
    inner: Mutex<BufInner>,
    cv: Condvar,
}

impl SharedBuf {
    fn new(expected: u64) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(BufInner {
                data: Vec::with_capacity(expected.min(8 * 1024 * 1024) as usize),
                frozen: None,
                expected,
                done: false,
                err: None,
            }),
            cv: Condvar::new(),
        })
    }

    fn set_expected(&self, total: u64) {
        let mut g = self.inner.lock().unwrap();
        if total > 0 && g.expected == 0 {
            g.expected = total;
            self.cv.notify_all();
        }
    }

    fn push(&self, chunk: &[u8]) {
        let mut g = self.inner.lock().unwrap();
        if g.done {
            return;
        }
        g.data.extend_from_slice(chunk);
        self.cv.notify_all();
    }

    fn finish(&self, err: Option<String>) {
        let mut g = self.inner.lock().unwrap();
        if g.done {
            return;
        }
        if g.expected == 0 {
            g.expected = g.data.len() as u64;
        }
        g.done = true;
        if err.is_some() {
            g.err = err;
        } else if g.expected != g.data.len() as u64 {
            g.err = Some("Incomplete audio".into());
        } else {
            g.frozen = Some(Arc::from(std::mem::take(&mut g.data).into_boxed_slice()));
        }
        self.cv.notify_all();
    }

    fn cancel(&self) {
        self.finish(Some("Cancelled".into()));
    }

    fn snapshot_when_ready(&self, state: &AudioState, generation: u64) -> Option<Arc<[u8]>> {
        let mut g = self.inner.lock().unwrap();
        while !g.done {
            if state.generation.load(Ordering::Acquire) != generation {
                return None;
            }
            let (next, _) = self.cv.wait_timeout(g, Duration::from_millis(120)).unwrap();
            g = next;
        }
        g.frozen.clone()
    }
}

struct StreamReader {
    buf: Arc<SharedBuf>,
    pos: u64,
    state: Arc<AudioState>,
    generation: u64,
}

impl Read for StreamReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let mut g = self.buf.inner.lock().unwrap();
        loop {
            if self.state.generation.load(Ordering::Acquire) != self.generation {
                return Err(std::io::Error::other("Cancelled"));
            }
            let pos = self.pos as usize;
            let bytes = g.frozen.as_deref().unwrap_or(&g.data);
            if pos < bytes.len() {
                let n = (bytes.len() - pos).min(out.len());
                out[..n].copy_from_slice(&bytes[pos..pos + n]);
                self.pos += n as u64;
                return Ok(n);
            }
            if g.done {
                if let Some(e) = &g.err {
                    return Err(std::io::Error::other(e.clone()));
                }
                return Ok(0);
            }
            let (next, _) = self
                .buf
                .cv
                .wait_timeout(g, Duration::from_millis(250))
                .unwrap();
            g = next;
        }
    }
}

impl Seek for StreamReader {
    fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
        let g = self.buf.inner.lock().unwrap();
        let target = match from {
            SeekFrom::Start(n) => n as i128,
            SeekFrom::Current(n) => self.pos as i128 + n as i128,
            SeekFrom::End(n) => {
                let end = if g.expected > 0 {
                    g.expected
                } else {
                    g.frozen.as_deref().unwrap_or(&g.data).len() as u64
                };
                end as i128 + n as i128
            }
        };
        if target < 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "negative seek",
            ));
        }
        self.pos = target as u64;
        Ok(self.pos)
    }
}

fn same_encoding(a: &ResolvedStream, b: &ResolvedStream) -> bool {
    fn identity(info: &ResolvedStream) -> Option<(String, String)> {
        let url = url::Url::parse(&info.url).ok()?;
        let param = |name: &str| {
            url.query_pairs()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
        };
        Some((param("itag")?, param("lmt")?))
    }
    a.content_length.is_some()
        && a.content_length == b.content_length
        && a.bitrate == b.bitrate
        && a.format_label == b.format_label
        && identity(a).is_some_and(|id| Some(id) == identity(b))
}

struct Download<'a> {
    state: &'a AudioState,
    generation: u64,
    buf: &'a SharedBuf,
    client: &'a reqwest::blocking::Client,
}
impl Download<'_> {
    fn active(&self) -> Result<()> {
        ensure!(
            self.state.generation.load(Ordering::Acquire) == self.generation,
            "Cancelled"
        );
        Ok(())
    }

    // Validate the range before exposing any bytes to the decoder. Only the
    // first request may accept a server that sends the entire object.
    fn read_range(
        &self,
        info: &ResolvedStream,
        start: u64,
        end: u64,
        mut push: impl FnMut(&[u8]),
    ) -> Result<u64> {
        self.active()?;
        let mut resp = self
            .client
            .get(&info.url)
            .header(reqwest::header::USER_AGENT, &info.user_agent)
            .header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .send()
            .and_then(|r| r.error_for_status())
            .map_err(|e| e.without_url())?;
        let ct = resp
            .headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .unwrap_or("");
        ensure!(
            ct.is_empty() || ct.starts_with("audio/") || ct.contains("octet-stream"),
            "Unexpected stream type"
        );
        let (expected, total) = match resp.status().as_u16() {
            206 => {
                let (from, to, total) = resp
                    .headers()
                    .get("content-range")
                    .and_then(|h| h.to_str().ok())
                    .and_then(innertube::content_range)
                    .ok_or_else(|| anyhow::anyhow!("Invalid audio range"))?;
                ensure!(
                    from == start && to <= end && info.content_length.is_none_or(|n| n == total),
                    "Mismatched audio range"
                );
                (Some(to - from + 1), Some(total))
            }
            200 if start == 0
                && info.content_length.is_none_or(|n| {
                    end >= n - 1 || info.profile_index >= 2 || n <= 1024 * 1024
                }) =>
            {
                let len = info.content_length.or(resp.content_length());
                (len, len)
            }
            _ => bail!("Server ignored audio range"),
        };
        if let Some(n) = total {
            ensure!(n > 0 && n <= MAX_STREAM_BYTES, "Invalid audio length");
            self.buf.set_expected(n);
        }
        if let (Some(n), Some(size)) = (expected, resp.content_length()) {
            ensure!(n == size, "Wrong response length");
        }
        let mut chunk = [0; 64 * 1024];
        let mut count = 0;
        loop {
            self.active()?;
            let n = resp.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            count += n as u64;
            ensure!(
                start + count <= MAX_STREAM_BYTES && expected.is_none_or(|len| count <= len),
                "Audio size limit exceeded"
            );
            push(&chunk[..n]);
        }
        ensure!(
            count > 0 && expected.is_none_or(|len| count == len),
            "Short audio read"
        );
        Ok(total.unwrap_or(count))
    }

    fn parallel(&self, info: &ResolvedStream, downloaded: &mut u64, total: u64) -> Result<()> {
        let start = *downloaded;
        let remaining = total - start;
        let parts = if remaining < 4 * 1024 * 1024 { 2 } else { 3 };
        let boundary = |i| start + remaining * i / parts;
        std::thread::scope(|scope| {
            let mut tails = vec![];
            for i in 1..parts {
                let (lo, hi) = (boundary(i), boundary(i + 1));
                tails.push(scope.spawn(move || -> Result<Vec<u8>> {
                    let mut bytes = Vec::with_capacity((hi - lo) as usize);
                    self.read_range(info, lo, hi - 1, |chunk| bytes.extend_from_slice(chunk))?;
                    ensure!(bytes.len() as u64 == hi - lo, "Short audio tail");
                    Ok(bytes)
                }));
            }
            self.read_range(info, start, boundary(1) - 1, |chunk| {
                self.buf.push(chunk);
                *downloaded += chunk.len() as u64;
            })?;
            ensure!(*downloaded == boundary(1), "Short initial range");
            for tail in tails {
                let bytes = tail
                    .join()
                    .map_err(|_| anyhow::anyhow!("Audio worker failed"))??;
                self.active()?;
                self.buf.push(&bytes);
                *downloaded += bytes.len() as u64;
            }
            Ok(())
        })
    }

    fn fallback_resume_download(
        &self,
        id: &str,
        quality: AudioQuality,
        mut info: ResolvedStream,
        mut downloaded: u64,
        mut failure: Option<anyhow::Error>,
    ) -> Result<()> {
        let mut retries = 0u8;
        while info.content_length.is_none_or(|n| downloaded < n) {
            self.active()?;
            if let Some(err) = failure.take() {
                let auth = err
                    .downcast_ref::<reqwest::Error>()
                    .and_then(|e| e.status())
                    .is_some_and(|s| matches!(s.as_u16(), 401 | 403));
                if auth || retries >= 2 {
                    innertube::invalidate_stream(id, info.profile_index, quality);
                    let mut next = info.profile_index + 1;
                    loop {
                        if next >= PLAYER_PROFILES.len() {
                            return Err(err);
                        }
                        let alt = innertube::resolve_stream(id, next, quality)?;
                        if downloaded == 0
                            && alt.bitrate >= info.bitrate
                            && alt.format_label.ends_with("M4A")
                                == info.format_label.ends_with("M4A")
                            && alt
                                .content_length
                                .is_none_or(|n| n > 0 && n <= MAX_STREAM_BYTES)
                        {
                            self.buf.inner.lock().unwrap().expected =
                                alt.content_length.unwrap_or(0);
                            if self.active().is_ok() {
                                *self.state.format.lock().unwrap() = alt.format_label.clone();
                            }
                        } else if !same_encoding(&info, &alt) {
                            next = alt.profile_index + 1;
                            continue;
                        }
                        info = alt;
                        retries = 0;
                        break;
                    }
                } else {
                    retries += 1;
                }
            }
            let step = if downloaded == 0 {
                FIRST_CHUNK
            } else {
                info.chunk_bytes.max(512 * 1024)
            };
            let end = (downloaded + step).min(info.content_length.unwrap_or(MAX_STREAM_BYTES)) - 1;
            let result = self.read_range(&info, downloaded, end, |chunk| {
                self.buf.push(chunk);
                downloaded += chunk.len() as u64;
            });
            match result {
                Ok(total) => {
                    info.content_length = Some(total);
                    retries = 0;
                }
                Err(e) => failure = Some(e),
            }
        }
        if let Some(e) = failure {
            return Err(e);
        }
        Ok(())
    }

    fn run(
        &self,
        id: &str,
        quality: AudioQuality,
        info: ResolvedStream,
        mut downloaded: u64,
    ) -> Result<()> {
        let mut failure = None;
        if let Some(total) = info.content_length
            && info.profile_index < 2
            && total.saturating_sub(downloaded) > 1024 * 1024
        {
            failure = self.parallel(&info, &mut downloaded, total).err();
        }
        self.fallback_resume_download(id, quality, info, downloaded, failure)
    }
}

fn open_stream_and_download(
    video_id: &str,
    quality: AudioQuality,
    generation: u64,
    state: Arc<AudioState>,
) -> Result<(ResolvedStream, Arc<SharedBuf>)> {
    let mut info = innertube::resolve_stream(video_id, 0, quality)?;
    ensure!(
        state.generation.load(Ordering::Acquire) == generation,
        "Cancelled"
    );
    let head = innertube::take_prefetched_head(&info.url)
        .filter(|h| info.content_length.is_none_or(|n| n == h.total));
    if let Some(h) = &head {
        info.content_length = Some(h.total);
    }
    ensure!(
        info.content_length
            .is_none_or(|n| n > 0 && n <= MAX_STREAM_BYTES),
        "Invalid audio length"
    );
    let buf = SharedBuf::new(info.content_length.unwrap_or(0));
    let downloaded = if let Some(h) = head {
        buf.push(&h.bytes);
        h.bytes.len() as u64
    } else {
        0
    };
    let dl_buf = buf.clone();
    let dl_info = info.clone();
    let id = video_id.to_owned();
    std::thread::Builder::new()
        .name("gatefold-dl".into())
        .spawn(move || {
            let request = Download {
                state: &state,
                generation,
                buf: &dl_buf,
                client: innertube::stream_client(),
            };
            match request.run(&id, quality, dl_info, downloaded) {
                Ok(()) => {
                    dl_buf.finish(None);
                    spawn_peak_scan(dl_buf, state, generation);
                }
                Err(e) => dl_buf.finish(Some(e.to_string())),
            }
        })?;
    Ok((info, buf))
}

fn spawn_peak_scan(buf: Arc<SharedBuf>, state: Arc<AudioState>, generation: u64) {
    let Some(bytes) = buf.snapshot_when_ready(&state, generation) else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("gatefold-peaks".into())
        .spawn(move || {
            if state.generation.load(Ordering::Acquire) != generation {
                return;
            }
            let Ok(dec) = Decoder::try_from(Cursor::new(bytes)) else {
                return;
            };
            let sr = dec.sample_rate().max(1) as u64;
            let ch = dec.channels().max(1) as u64;
            let dur_ms = state.duration_ms.load(Ordering::Acquire);
            let total_samples = if dur_ms > 0 {
                (sr * ch * dur_ms / 1000).max(512)
            } else {
                dec.total_duration()
                    .map(|d| (d.as_secs_f64() * sr as f64 * ch as f64) as u64)
                    .unwrap_or(0)
            };
            let mut bins = [0f32; 512];
            if total_samples > 0 {
                let stride = (total_samples / (512 * 16)).max(1) as usize;
                for (i, s) in dec.enumerate() {
                    if i % 65536 == 0 && state.generation.load(Ordering::Acquire) != generation {
                        return;
                    }
                    if i % stride != 0 {
                        continue;
                    }
                    let b = ((i as u64 * 512) / total_samples).min(511) as usize;
                    let a = s.abs();
                    if a > bins[b] {
                        bins[b] = a;
                    }
                }
            } else {
                let samples: Vec<f32> = dec.step_by(256).collect();
                if samples.is_empty() || state.generation.load(Ordering::Acquire) != generation {
                    return;
                }
                for (i, s) in samples.iter().enumerate() {
                    let b = (i * 512 / samples.len()).min(511);
                    let a = s.abs();
                    if a > bins[b] {
                        bins[b] = a;
                    }
                }
            }
            let peak = bins.iter().copied().fold(0.01f32, f32::max);
            for v in &mut bins {
                *v = (*v / peak).clamp(0.06, 1.0);
            }
            if state.generation.load(Ordering::Acquire) == generation {
                *state.peaks.lock().unwrap() = Arc::new(bins);
            }
        });
}

fn streaming_decoder(reader: StreamReader, m4a: bool) -> Result<Decoder<BufReader<StreamReader>>> {
    // Rodio 0.21.1 with_byte_len restores seeking and can force an EOF scan.
    let mut builder = Decoder::builder()
        .with_data(BufReader::with_capacity(16 * 1024, reader))
        .with_seekable(false);
    if m4a {
        builder = builder.with_hint("m4a");
    }
    Ok(builder.build()?)
}

enum BuiltDecoder {
    Streaming(Decoder<BufReader<StreamReader>>, Arc<SharedBuf>),
    Seeked(Decoder<Cursor<Arc<[u8]>>>, u64, Option<Arc<SharedBuf>>),
}

fn ensure_output(stream: &mut Option<OutputStream>) -> Result<&OutputStream> {
    if stream.is_none() {
        *stream = Some(OutputStreamBuilder::open_default_stream()?);
    }
    Ok(stream.as_ref().unwrap())
}

fn attach_decoder(
    out: &OutputStream,
    built: BuiltDecoder,
    volume: f32,
    playing: bool,
) -> (Sink, Option<Arc<SharedBuf>>, u64) {
    let sink = Sink::connect_new(out.mixer());
    sink.set_volume(volume);
    if !playing {
        sink.pause();
    }
    match built {
        BuiltDecoder::Streaming(dec, buf) => {
            sink.append(dec);
            (sink, Some(buf), 0)
        }
        BuiltDecoder::Seeked(dec, base_ms, buf) => {
            sink.append(dec);
            (sink, buf, base_ms)
        }
    }
}

fn audio_loop(
    rx: mpsc::Receiver<Cmd>,
    tx: mpsc::Sender<Cmd>,
    state: Arc<AudioState>,
    mut volume: f32,
) {
    let mut stream: Option<OutputStream> = None;
    let mut sink: Option<Sink> = None;
    let mut active_buf: Option<Arc<SharedBuf>> = None;
    let mut active_gen = 0u64;
    let mut seek_seq = 0u64;
    let mut seek_base_ms = 0u64;
    let mut has_started = false;

    loop {
        if let Some(s) = &sink
            && active_gen == state.generation.load(Ordering::Acquire)
        {
            if s.empty() && has_started && !state.loading.load(Ordering::Acquire) {
                has_started = false;
                state.playing.store(false, Ordering::Release);
                let dur = state.duration_ms.load(Ordering::Acquire);
                if dur > 0 {
                    state.pos_ms.store(dur, Ordering::Release);
                }
                state.finished.store(true, Ordering::Release);
            } else {
                let pos = seek_base_ms.saturating_add(s.get_pos().as_millis() as u64);
                state.pos_ms.store(pos, Ordering::Release);
            }
        }

        // Report mid-stream download errors if playback stops prematurely.
        if let Some(buf) = &active_buf {
            let err = buf.inner.lock().unwrap().err.clone();
            if let Some(msg) = err
                && msg != "Cancelled"
            {
                *state.error.lock().unwrap() = Some(msg);
                state.playing.store(false, Ordering::Release);
            }
        }

        match rx.recv_timeout(Duration::from_millis(32)) {
            Ok(Cmd::Shutdown) => break,
            Ok(Cmd::LoadReady(req_gen, res)) => {
                if req_gen != state.generation.load(Ordering::Acquire) {
                    continue;
                }
                let built = res.and_then(|built| {
                    let out = ensure_output(&mut stream)?;
                    Ok(attach_decoder(
                        out,
                        built,
                        volume,
                        state.playing.load(Ordering::Acquire),
                    ))
                });
                match built {
                    Ok((new_sink, buf, base)) => {
                        sink = Some(new_sink);
                        active_buf = buf;
                        active_gen = req_gen;
                        seek_base_ms = base;
                        has_started = true;
                        *state.error.lock().unwrap() = None;
                    }
                    Err(e) => {
                        state.playing.store(false, Ordering::Release);
                        *state.error.lock().unwrap() = Some(e.to_string());
                        has_started = false;
                    }
                }
                state.loading.store(false, Ordering::Release);
            }
            Ok(Cmd::SeekReady(req_gen, seq, res)) => {
                if req_gen != state.generation.load(Ordering::Acquire) || seq != seek_seq {
                    continue;
                }
                if let Ok(built) = res
                    && let Ok(out) = ensure_output(&mut stream)
                {
                    if let Some(old) = sink.take() {
                        old.stop();
                    }
                    let (new_sink, _, base) =
                        attach_decoder(out, built, volume, state.playing.load(Ordering::Acquire));
                    sink = Some(new_sink);
                    seek_base_ms = base;
                    state.pos_ms.store(base, Ordering::Release);
                    has_started = true;
                }
            }
            Ok(Cmd::Load {
                video_id,
                duration_hint,
                quality,
                generation,
            }) => {
                if let Some(old) = sink.take() {
                    old.stop();
                }
                if let Some(old_buf) = active_buf.take() {
                    old_buf.cancel();
                }
                seek_seq += 1;
                seek_base_ms = 0;
                has_started = false;
                let ltx = tx.clone();
                let st = state.clone();
                let worker = std::thread::Builder::new()
                    .name("gatefold-open".into())
                    .spawn(move || {
                        let res = (|| -> Result<BuiltDecoder> {
                            let (info, buf) = open_stream_and_download(
                                &video_id,
                                quality,
                                generation,
                                st.clone(),
                            )?;
                            ensure!(
                                st.generation.load(Ordering::Acquire) == generation,
                                "Cancelled"
                            );
                            let m4a = info.format_label.ends_with("M4A");
                            *st.format.lock().unwrap() = info.format_label;
                            let dur = if info.duration_secs > 0. {
                                info.duration_secs
                            } else {
                                duration_hint
                            };
                            if dur > 0. {
                                st.duration_ms
                                    .store((dur * 1000.) as u64, Ordering::Release);
                            }
                            let reader = StreamReader {
                                buf: buf.clone(),
                                pos: 0,
                                state: st.clone(),
                                generation,
                            };
                            match streaming_decoder(reader, m4a) {
                                Ok(decoder) => Ok(BuiltDecoder::Streaming(decoder, buf)),
                                // An MP4 with its movie header after the media data needs
                                // the complete seekable file. Keep the same encoded bytes.
                                Err(err) if m4a => {
                                    let Some(data) = buf.snapshot_when_ready(&st, generation)
                                    else {
                                        return Err(err);
                                    };
                                    let len = data.len() as u64;
                                    let dec = Decoder::builder()
                                        .with_data(Cursor::new(data))
                                        .with_byte_len(len)
                                        .with_seekable(true)
                                        .with_hint("m4a")
                                        .build()?;
                                    Ok(BuiltDecoder::Seeked(dec, 0, Some(buf)))
                                }
                                Err(err) => Err(err),
                            }
                        })();
                        let _ = ltx.send(Cmd::LoadReady(generation, res));
                    });
                if let Err(e) = worker {
                    let _ = tx.send(Cmd::LoadReady(generation, Err(e.into())));
                } else {
                    // Open the output device while stream resolution is running.
                    let _ = ensure_output(&mut stream);
                }
            }
            Ok(Cmd::Play) => {
                if let Some(s) = &sink {
                    s.play();
                }
            }
            Ok(Cmd::Pause) => {
                if let Some(s) = &sink {
                    s.pause();
                }
            }
            Ok(Cmd::Seek(secs)) => {
                let Some(buf) = active_buf.clone() else {
                    continue;
                };
                seek_seq += 1;
                let seq = seek_seq;
                let req_gen = state.generation.load(Ordering::Acquire);
                let stx = tx.clone();
                let st = state.clone();
                std::thread::Builder::new()
                    .name("gatefold-seek".into())
                    .spawn(move || {
                        let res = (|| -> Result<BuiltDecoder> {
                            let Some(bytes) = buf.snapshot_when_ready(&st, req_gen) else {
                                bail!("Seek unavailable");
                            };
                            let len = bytes.len() as u64;
                            let mut dec = Decoder::builder()
                                .with_data(Cursor::new(bytes))
                                .with_byte_len(len)
                                .with_seekable(true)
                                .build()?;
                            let dur = dec
                                .total_duration()
                                .map(|d| d.as_secs_f32())
                                .unwrap_or(secs);
                            let clamped = secs.clamp(0., dur.max(0.));
                            dec.try_seek(Duration::from_secs_f32(clamped))
                                .map_err(|e| anyhow::anyhow!("{e}"))?;
                            Ok(BuiltDecoder::Seeked(dec, (clamped * 1000.) as u64, None))
                        })();
                        let _ = stx.send(Cmd::SeekReady(req_gen, seq, res));
                    })
                    .ok();
            }
            Ok(Cmd::Volume(v)) => {
                volume = v;
                if let Some(s) = &sink {
                    s.set_volume(v);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, Write},
        net::TcpListener,
    };
    fn stream(url: String, len: Option<u64>, profile: usize) -> ResolvedStream {
        serde_json::from_value(serde_json::json!({
            "url":url,"content_length":len,"bitrate":128000,"format_label":"128 KBPS M4A",
            "duration_secs":30.0,"profile_index":profile,"user_agent":"Gatefold-test",
            "chunk_bytes":524288,"fetched_at":0
        }))
        .unwrap()
    }
    #[test]
    fn frozen_buffer_reads_seeks_and_shares_storage() {
        let state = Arc::new(AudioState::new());
        let buf = SharedBuf::new(6);
        let mut reader = StreamReader {
            buf: buf.clone(),
            pos: 0,
            state: state.clone(),
            generation: 0,
        };
        buf.push(b"abc");
        let mut first = [0; 2];
        reader.read_exact(&mut first).unwrap();
        assert_eq!(&first, b"ab");
        buf.push(b"def");
        buf.finish(None);
        let a = buf.snapshot_when_ready(&state, 0).unwrap();
        let b = buf.snapshot_when_ready(&state, 0).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(reader.seek(SeekFrom::End(-2)).unwrap(), 4);
        reader.read_exact(&mut first).unwrap();
        assert_eq!(&first, b"ef");
        state.generation.store(1, Ordering::Release);
        assert!(reader.read(&mut first).is_err());
        let short = SharedBuf::new(10);
        short.push(b"abc");
        short.finish(None);
        assert!(short.snapshot_when_ready(&state, 1).is_none());
    }
    #[test]
    fn refuses_incompatible_resume() {
        let a = stream("https://example.com/a?itag=140&lmt=9".into(), Some(15), 0);
        let mut b = stream("https://example.com/b?lmt=9&itag=140".into(), Some(15), 1);
        assert!(same_encoding(&a, &b));
        b.url.push('1');
        assert!(!same_encoding(&a, &b));
        b.url = a.url.clone();
        b.content_length = Some(16);
        assert!(!same_encoding(&a, &b));
    }

    #[test]
    fn ordered_parallel_and_sequential_downloads_resume_exactly() {
        // The server returns synthetic data. A failed tail must be requested
        // again starting at the precise end of the contiguous prefix.
        for (size, head, profile, known, fail_tail) in [
            (1_600_001, 0, 0, true, false),
            (1_600_001, 1_600_000, 0, true, false),
            (4_300_001, 4_299_999, 1, true, false),
            (4_300_001, 4_300_001, 1, true, false),
            (4_200_000, 96 * 1024, 0, true, false),
            (4_300_001, 96 * 1024, 1, true, false),
            (1_500_001, 96 * 1024, 0, true, true),
            (1_400_001, 0, 2, true, false),
            (1_200_001, 0, 0, false, false),
        ] {
            let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/audio", server.local_addr().unwrap());
            let source = stream(url, known.then_some(size as u64), profile);
            let buf = SharedBuf::new(source.content_length.unwrap_or(0));
            buf.push(&data[..head]);
            let state = AudioState::new();
            let client = reqwest::blocking::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(3))
                .build()
                .unwrap();
            std::thread::scope(|s| {
                let (done, stop) = mpsc::channel::<()>();
                server.set_nonblocking(true).unwrap();
                let data = &data;
                let worker = s.spawn(move || {
                    let mut failed = false;
                    let mut count = 0;
                    while stop.try_recv() == Err(mpsc::TryRecvError::Empty) {
                        let Ok((mut socket, _)) = server.accept() else {
                            std::thread::sleep(Duration::from_millis(1));
                            continue;
                        };
                        socket.set_nonblocking(false).unwrap();
                        socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                        let range = BufReader::new(&socket).lines()
                            .map_while(Result::ok).take_while(|l| !l.is_empty())
                            .find_map(|l| l.to_ascii_lowercase().strip_prefix("range: bytes=").map(str::to_owned))
                            .unwrap();
                        let (lo, hi) = range.split_once('-').unwrap();
                        let lo = lo.parse::<usize>().unwrap();
                        let hi = hi.parse::<usize>().unwrap().min(size - 1);
                        assert!(lo >= head && lo <= hi, "invalid range {lo}-{hi}");
                        count += 1;
                        if fail_tail && lo > head && !failed {
                            failed = true;
                            socket.write_all(b"HTTP/1.1 503 Busy\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                            continue;
                        }
                        write!(socket, "HTTP/1.1 206 Partial Content\r\n\
                            Content-Range: bytes {lo}-{hi}/{size}\r\n\
                            Content-Length: {}\r\nConnection: close\r\n\r\n", hi - lo + 1).unwrap();
                        socket.write_all(&data[lo..=hi]).unwrap();
                    }
                    count
                });
                let request = Download {
                    state: &state,
                    generation: 0,
                    buf: &buf,
                    client: &client,
                };
                request
                    .run("test", AudioQuality::Auto, source, head as u64)
                    .unwrap();
                done.send(()).unwrap();
                let count = worker.join().unwrap();
                if profile < 2 && known && !fail_tail {
                    let expected = match size - head {
                        0 => 0,
                        1..=1_048_576 => 1,
                        1_048_577..=4_194_303 => 2,
                        _ => 3,
                    };
                    assert_eq!(count, expected);
                } else {
                    assert!(count >= 3);
                }
            });
            buf.finish(None);
            assert!(buf.snapshot_when_ready(&state, 0).unwrap().as_ref() == data);
        }
    }
}
