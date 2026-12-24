mod account;
mod media;
mod player_script;
mod remote;
pub mod sponsorblock;

use account::{Account, COOKIES};
use base64::{Engine, engine::general_purpose::STANDARD};
use jarvis_home_common::{Host, load, normal, random, save, text};
use remote::{
    Playlist, Remote, SearchFilter, SearchItem, SearchPage, Stream, Track,
    normalize_playlist_id, playlist_id_from_url, valid_id, video_id,
};
use reqwest::header::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    sync::{Mutex as AsyncMutex, Notify, OnceCell, oneshot},
    task::JoinHandle,
};

const HISTORY: &str = "youtube-progress.json";
const LIBRARY_CACHE_TTL: Duration = Duration::from_secs(300);
// Leave time for account refresh and the response within the 30-second music RPC.
const LIBRARY_FETCH_TIMEOUT: Duration = Duration::from_secs(24);

#[derive(Default)]
struct LibraryCache {
    liked: Option<(Instant, Vec<Track>)>,
    playlists: Option<(Instant, Vec<Playlist>)>,
    items: BTreeMap<String, (Instant, Vec<Track>)>,
}

impl LibraryCache {
    fn clear(&mut self) {
        self.liked = None;
        self.playlists = None;
        self.items.clear();
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    track: Track,
    pos: f64,
    dur: f64,
    updated: String,
    complete: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    Loading,
    Buffering,
    Playing,
    Paused,
}

#[derive(Default)]
struct State {
    phase: Phase,
    generation: u64,
    track: Track,
    pos: f64,
    stream: Option<Stream>,
    queue: VecDeque<Track>,
    related: VecDeque<Track>,
    history: BTreeMap<String, Saved>,
    liked_ids: HashSet<String>,
    liked_loaded: bool,
    saved: Option<Instant>,
    proposal: Option<(Instant, VecDeque<Track>)>,
    personal: bool,
    repeat: bool,
    repeat_all: bool,
    playlist: bool,
    paused_seek: bool,
    played: VecDeque<Track>,
    error: String,
    task: Option<JoinHandle<()>>,
}

impl State {
    // Append only. The user can move or remove tracks while a mix is loading.
    fn append_related(&mut self, items: Vec<Track>, seen: &mut HashSet<String>) -> usize {
        seen.insert(self.track.id.clone());
        seen.extend(self.queue.iter().chain(&self.related).map(|t| t.id.clone()));
        let before = self.related.len();
        for t in items {
            if self.queue.len() + self.related.len() >= 50 { break; }
            if !self.history.contains_key(&t.id) && seen.insert(t.id.clone()) {
                self.related.push_back(t);
            }
        }
        self.related.len() - before
    }

    fn repeat_mode(&self) -> &'static str {
        if self.repeat { "one" } else if self.repeat_all { "all" } else { "off" }
    }

    fn set_repeat(&mut self, args: &Value) {
        self.repeat_all = args["mode"] == "all";
        self.repeat = match args["mode"].as_str() {
            Some(mode) => mode == "one",
            None => args["on"].as_bool().unwrap_or(!self.repeat),
        };
        // A temporary loop must not turn a radio session into a finite playlist.
        if !self.repeat_all && !self.playlist {
            self.played.clear();
        }
    }

    fn remember_current(&mut self) {
        if !self.track.id.is_empty() && (self.playlist || self.repeat_all || !self.queue.is_empty()) {
            self.played.push_back(self.track.clone());
        }
    }

    fn advance_queue(&mut self) -> Option<Track> {
        if self.queue.is_empty() && !self.repeat_all {
            return None;
        }
        self.remember_current();
        if self.queue.is_empty() {
            if !self.playlist && !self.related.is_empty() {
                return self.related.pop_front();
            }
            self.queue = std::mem::take(&mut self.played);
        }
        self.queue.pop_front()
    }

    // Indices refer to the displayed prefix of the queue, followed by radio picks.
    fn edit_queue(&mut self, op: &str, args: &Value, radio: bool) -> Result<Track, String> {
        let changed = "Очередь уже изменилась";
        let index = |field: &str| args[field].as_u64().and_then(|v| usize::try_from(v).ok()).ok_or(changed);
        let from = index("index")?;
        let to = if op == "queue_move" { index("to")? } else { from };
        let get = |i| self.queue.get(i).or_else(|| {
            if radio { self.related.get(i.checked_sub(self.queue.len())?) } else { None }
        });
        let item = get(from).ok_or(changed)?;
        if args["expected"].as_str().is_some_and(|id| id != item.id)
            || (op == "queue_move" && args["target"].as_str() != Some(&get(to).ok_or(changed)?.id))
        {
            return Err(changed.into());
        }
        let count = self.queue.len();
        let item = if from < count {
            self.queue.remove(from).unwrap()
        } else {
            self.related.remove(from - count).unwrap()
        };
        if op == "queue_move" {
            if from >= count && to >= count {
                self.related.insert(to - count, item.clone());
            } else {
                // A manual move across the boundary pins the chosen order.
                while self.queue.len() < to {
                    self.queue.push_back(self.related.pop_front().unwrap());
                }
                self.queue.insert(to, item.clone());
            }
        }
        Ok(item)
    }

    fn playing(&self) -> bool {
        matches!(self.phase, Phase::Playing | Phase::Buffering)
    }
    fn dur(&self) -> f64 {
        self.stream.as_ref().map_or(0.0, |v| v.duration)
    }
    fn proposals(&self) -> bool {
        self.proposal
            .as_ref()
            .is_some_and(|(until, tracks)| Instant::now() < *until && !tracks.is_empty())
    }
    fn current(&self) -> Value {
        let active = self.phase != Phase::Idle;
        let status = match self.phase {
            Phase::Idle if !self.error.is_empty() => self.error.clone(),
            Phase::Idle => "Сейчас ничего не играет".into(),
            Phase::Loading => "Загружаю YouTube".into(),
            Phase::Paused => format!("На паузе «{}»", self.track.title),
            Phase::Playing | Phase::Buffering => format!("Играет «{}»", self.track.title),
        };
        json!({
            "playing":self.playing(), "active":active, "paused":self.phase==Phase::Paused,
            "proposal":self.proposals(), "personal_search":self.personal, "repeat":self.repeat,
            "cur":self.track, "pos":(self.pos*10.0).round()/10.0, "status":status
        })
    }
    fn snapshot(&self, radio: bool) -> Value {
        let active = self.phase != Phase::Idle;
        let next: Vec<_> = self
            .queue
            .iter()
            .chain(self.related.iter().filter(|_| radio))
            .take(50)
            .collect();
        let mut history: Vec<_> = self.history.values().collect();
        history.sort_by_key(|entry| std::cmp::Reverse(&entry.updated));
        let history: Vec<_> = history
            .iter()
            .take(30)
            .map(|entry| {
                let mut item = json!(entry.track);
                if let Some(obj) = item.as_object_mut()
                    && !entry.updated.is_empty()
                {
                    obj.insert("Updated".into(), json!(entry.updated));
                }
                item
            })
            .collect();
        let liked = active && self.liked_ids.contains(&self.track.id);
        let liked_ids: Vec<_> = self.liked_ids.iter().cloned().collect();
        json!({
            "source":"youtube", "playing":self.playing(), "paused":self.phase==Phase::Paused,
            "loading":matches!(self.phase, Phase::Loading | Phase::Buffering), "track":if active{self.track.clone()}else{Track::default()},
            "pos":if active{self.pos}else{0.0}, "dur":if active{self.dur()}else{0.0},
            "client":self.stream.as_ref().map_or("",|v|v.client), "next":next, "queue":self.queue.len(),
            "radio":radio, "can_reorder":true, "repeat_mode":self.repeat_mode(), "repeat":self.repeat, "liked":liked, "liked_ids":liked_ids, "history":history, "error":self.error
        })
    }
}

pub struct Youtube {
    host: Arc<Host>,
    account: Arc<Account>,
    remote: Arc<Remote>,
    sponsorblock: Arc<sponsorblock::SponsorBlock>,
    state: Mutex<State>,
    ready: OnceCell<()>,
    request: AsyncMutex<()>,
    library_cache: AsyncMutex<LibraryCache>,
    save_lock: Arc<AsyncMutex<()>>,
    wake: Notify,
    closed: AtomicBool,
    gain: AtomicU32,
    music_first: AtomicBool,
}

impl Youtube {
    pub fn new(host: Host) -> Self {
        let host = Arc::new(host);
        Self {
            remote: Arc::new(Remote::new(host.clone())),
            account: Arc::new(Account::new(host.clone())),
            sponsorblock: Arc::new(sponsorblock::SponsorBlock::new(
                host.clone(),
                sponsorblock::Config { enabled: false, ..Default::default() },
            )),
            host,
            state: Mutex::default(),
            ready: OnceCell::default(),
            request: AsyncMutex::default(),
            library_cache: AsyncMutex::default(),
            save_lock: Arc::new(AsyncMutex::default()),
            wake: Notify::new(),
            closed: AtomicBool::new(false),
            gain: AtomicU32::new(0.475f32.to_bits()),
            music_first: AtomicBool::new(false),
        }
    }

    pub fn configure(&self, settings: &serde_json::Map<String, Value>) {
        self.sponsorblock.configure(settings);
        self.music_first.store(settings.get("music_first").and_then(Value::as_bool).unwrap_or(false), Ordering::Release);
    }

    async fn init(&self) -> Result<(), String> {
        self.ready
            .get_or_try_init(|| async {
                let marker = self.host.data.join(".migrated");
                if !marker.is_file() {
                    for name in [COOKIES, HISTORY] {
                        let path = self.host.data.join(name);
                        if path.exists() {
                            continue;
                        }
                        let raw =
                            (self.host.services)("legacy".into(), json!({"name":name})).await?;
                        if let Some(encoded) = raw.as_str() {
                            save(
                                &path,
                                &STANDARD
                                    .decode(encoded)
                                    .map_err(|_| "Повреждены данные YouTube")?,
                            )?;
                        }
                    }
                    save(&marker, b"rust\n")?;
                }
                let history_path = self.host.data.join(HISTORY);
                let history = if history_path.is_file() {
                    load(&history_path).unwrap_or_else(|e| {
                        log::warn!("YouTube: {e}");
                        Value::Null
                    })
                } else {
                    Value::Null
                };
                self.state.lock().unwrap().history =
                    serde_json::from_value(history).unwrap_or_default();
                Ok(())
            })
            .await
            .map(|_| ())
    }

    pub fn watch(self: &Arc<Self>) {
        let warm_weak = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(10)).await;
            if let Some(service) = warm_weak.upgrade()
                && !service.closed.load(Ordering::Acquire)
            {
                service.remote.warm_background().await;
            }
        });
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut last = Value::Null;
            loop {
                let Some(service) = weak.upgrade() else { break };
                if service.closed.load(Ordering::Acquire) {
                    break;
                }
                let (mut state, playing) = {
                    let st = service.state.lock().unwrap();
                    (st.current(), st.playing())
                };
                state["pos"] = state["pos"].as_f64().unwrap_or_default().floor().into();
                if state != last {
                    if state["playing"] == true && last["playing"] != true {
                        service.event("music.play", Value::Null).await;
                    }
                    service.event("music.state", state.clone()).await;
                    last = state;
                }
                if playing {
                    tokio::select! {
                        _ = service.wake.notified() => {}
                        _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                    }
                } else {
                    tokio::select! {
                        _ = service.wake.notified() => {}
                        _ = tokio::time::sleep(Duration::from_secs(1800)) => {
                            service.remote.evict_idle(Duration::from_secs(1800)).await;
                        }
                    }
                }
            }
        });
    }

    pub fn volume(&self, input: &Value) -> Value {
        if let Some(value) = input["v"].as_f64().filter(|v| (0.0..=1.0).contains(v)) {
            self.gain.store((value as f32).to_bits(), Ordering::Relaxed);
        }
        true.into()
    }

    pub async fn stop(&self) {
        self.closed.store(true, Ordering::Release);
        self.wake.notify_one();
        self.account.close();
        self.halt(false).await;
        self.emit_state().await;
        self.host.close();
    }

    async fn event(&self, method: &str, value: Value) {
        let _ = (self.host.services)(method.into(), value).await;
    }

    async fn emit_state(&self) {
        let state = self.state.lock().unwrap().current();
        self.event("music.state", state).await;
    }

    fn record_progress(&self, state: &mut State, complete: bool) -> Option<Vec<u8>> {
        if !valid_id(&state.track.id) || state.pos <= 0.0 {
            return None;
        }
        state.saved = Some(Instant::now());
        let previous = state.history.get(&state.track.id);
        if previous.is_some_and(|entry| entry.complete)
            && !complete
            && state.pos >= state.dur() - 20.0
        {
            return None;
        }
        let mut track = state.track.clone();
        if let Some(prev) = previous {
            if needs_title(&track) && !needs_title(&prev.track) {
                track.title = prev.track.title.clone();
            }
            if track.author.is_empty() && !prev.track.author.is_empty() {
                track.author = prev.track.author.clone();
            }
        }
        let entry = Saved {
            track,
            pos: state.pos,
            dur: state.dur(),
            updated: jiff::Timestamp::now().to_string(),
            complete,
        };
        state.history.insert(entry.track.id.clone(), entry);
        if state.history.len() > 100 {
            if let Some(id) = state
                .history
                .iter()
                .min_by_key(|(_, item)| &item.updated)
                .map(|(id, _)| id.clone())
            {
                state.history.remove(&id);
            }
        }
        match serde_json::to_vec(&state.history) {
            Ok(data) => Some(data),
            Err(error) => {
                log::warn!("YouTube: сохранить позицию: {error}");
                None
            }
        }
    }

    fn persist_progress_bg(self: &Arc<Self>, bytes: Vec<u8>) {
        let Ok(guard) = self.save_lock.clone().try_lock_owned() else {
            return;
        };
        let path = self.host.data.join(HISTORY);
        tokio::spawn(async move {
            let _guard = guard;
            if let Err(error) = tokio::task::spawn_blocking(move || save(&path, &bytes))
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
            {
                log::warn!("YouTube: сохранить позицию: {error}");
            }
        });
    }

    async fn persist_progress_sync(&self, bytes: Vec<u8>) {
        let _guard = self.save_lock.lock().await;
        let path = self.host.data.join(HISTORY);
        if let Err(error) = tokio::task::spawn_blocking(move || save(&path, &bytes))
            .await
            .unwrap_or_else(|e| Err(e.to_string()))
        {
            log::warn!("YouTube: сохранить позицию: {error}");
        }
    }

    async fn halt(&self, pause: bool) -> (bool, u64) {
        let (active, generation, task, save_bytes) = {
            let mut state = self.state.lock().unwrap();
            let active = state.phase != Phase::Idle;
            let save_bytes = if active {
                self.record_progress(&mut state, false)
            } else {
                None
            };
            state.generation = state.generation.wrapping_add(1);
            if pause && (state.stream.is_some() || valid_id(&state.track.id)) && active {
                state.phase = Phase::Paused;
            } else {
                state.phase = Phase::Idle;
                state.stream = None;
                state.track = Track::default();
                state.pos = 0.0;
            }
            if !pause {
                state.proposal = None;
                state.paused_seek = false;
                state.error.clear();
            }
            (active, state.generation, state.task.take(), save_bytes)
        };
        self.wake.notify_one();
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
        if let Some(bytes) = save_bytes {
            self.persist_progress_sync(bytes).await;
        }
        (active, generation)
    }

    async fn halt_transition(self: &Arc<Self>, pos: f64) -> u64 {
        let (generation, task, save_bytes) = {
            let mut state = self.state.lock().unwrap();
            let save_bytes = if state.phase != Phase::Idle {
                self.record_progress(&mut state, false)
            } else {
                None
            };
            state.generation = state.generation.wrapping_add(1);
            state.phase = Phase::Buffering;
            state.pos = pos;
            state.error.clear();
            (state.generation, state.task.take(), save_bytes)
        };
        self.wake.notify_one();
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
        if let Some(bytes) = save_bytes {
            self.persist_progress_bg(bytes);
        }
        generation
    }

    async fn radio(&self) -> bool {
        self.host
            .config()
            .await
            .ok()
            .is_some_and(|config| config["radio_off"] != true)
    }

    async fn search(&self, query: &str, personal: bool) -> Result<Vec<Track>, String> {
        let query = query.trim();
        if query.len() > 2048 {
            return Err("Слишком длинный запрос".into());
        }
        if query.is_empty() {
            return Err("Что включить?".into());
        }
        if let Some(id) = video_id(query).or_else(|| valid_id(query).then(|| query.into())) {
            return Ok(vec![Track::from_id(id)]);
        }
        if self.music_first.load(Ordering::Acquire) {
            match self.remote.search_music(query).await {
                Ok(results) if !results.is_empty() => return Ok(results),
                Ok(_) => {}
                Err(error) => log::debug!("YouTube: поиск в YouTube Music не удался: {error}"),
            }
        }
        if personal {
            let headers = self.account.web_headers();
            if !headers.is_empty() {
                match self.remote.search(query, headers).await {
                    Ok(results) if !results.is_empty() => return Ok(results),
                    Ok(_) => {}
                    Err(error) => log::debug!("YouTube: персональный поиск не удался: {error}"),
                }
            }
        }
        let auth = if self.account.is_signed_in().await {
            self.auth_headers().await.unwrap_or_default()
        } else {
            HeaderMap::new()
        };
        self.remote.search(query, auth).await
    }

    async fn lookup_known_track(&self, id: &str) -> Option<Track> {
        let mut out = Track::from_id(id.to_string());
        let merge = |dst: &mut Track, src: &Track| {
            if needs_title(dst) && !needs_title(src) {
                dst.title = src.title.clone();
            }
            if dst.author.is_empty() && !src.author.is_empty() {
                dst.author = src.author.clone();
            }
        };
        {
            let state = self.state.lock().unwrap();
            if state.track.id == id {
                merge(&mut out, &state.track);
            }
            for t in state.queue.iter().chain(state.related.iter()) {
                if t.id == id {
                    merge(&mut out, t);
                }
            }
            if let Some(saved) = state.history.get(id) {
                merge(&mut out, &saved.track);
            }
        }
        if needs_title(&out) || out.author.is_empty() {
            let cache = self.library_cache.lock().await;
            if let Some((_, liked)) = &cache.liked {
                for t in liked {
                    if t.id == id {
                        merge(&mut out, t);
                    }
                }
            }
            for (_, (_, list)) in &cache.items {
                for t in list {
                    if t.id == id {
                        merge(&mut out, t);
                    }
                }
            }
        }
        (!needs_title(&out) || !out.author.is_empty()).then_some(out)
    }

    async fn resolve(&self, track: Track, prefer_tv: bool) -> Result<(Track, Stream), String> {
        let auth = match self.account.headers(false).await {
            Ok(headers) => headers,
            Err(error) => {
                log::warn!("YouTube: не удалось получить токен аккаунта ({error}), пробую без авторизации");
                HeaderMap::new()
            }
        };
        let (mut info, stream) = if !auth.is_empty() {
            match self.remote.resolve(&track.id, auth, true).await {
                Ok(value) => value,
                Err(error) => {
                    log::warn!("YouTube: авторизованный TVHTML5 не сработал ({error}), пробую резервный путь");
                    match self.remote.resolve(&track.id, HeaderMap::new(), prefer_tv).await {
                        Ok(value) => value,
                        Err(_) => return Err(error),
                    }
                }
            }
        } else {
            self.remote.resolve(&track.id, HeaderMap::new(), prefer_tv).await?
        };
        if needs_title(&info) && !needs_title(&track) {
            info.title = track.title;
        }
        if info.author.is_empty() && !track.author.is_empty() {
            info.author = track.author;
        }
        if needs_title(&info) || info.author.is_empty() {
            if let Some(known) = self.lookup_known_track(&info.id).await {
                if needs_title(&info) && !needs_title(&known) {
                    info.title = known.title;
                }
                if info.author.is_empty() && !known.author.is_empty() {
                    info.author = known.author;
                }
            }
        }
        if (needs_title(&info) || info.author.is_empty())
            && let Ok(meta) = self.remote.oembed(&info.id).await
        {
            if needs_title(&info) && !needs_title(&meta) {
                info.title = meta.title;
            }
            if info.author.is_empty() && !meta.author.is_empty() {
                info.author = meta.author;
            }
        }
        if info.title.trim().is_empty() {
            info.title = info.id.clone();
        }
        Ok((info, stream))
    }

    fn launch(
        self: &Arc<Self>,
        generation: u64,
        tracks: Vec<Track>,
        start: f64,
        stream: Option<Stream>,
        keep_playing: bool,
        from_search: bool,
        manual_seek: bool,
    ) -> oneshot::Receiver<Result<Track, String>> {
        let (notify, result) = oneshot::channel();
        let mut state = self.state.lock().unwrap();
        if state.generation != generation || self.closed.load(Ordering::Acquire) {
            let _ = notify.send(Err("Воспроизведение отменено".into()));
            return result;
        }
        state.phase = if keep_playing {
            Phase::Buffering
        } else {
            Phase::Loading
        };
        state.track = tracks.first().cloned().unwrap_or_default();
        state.stream = stream.clone();
        state.pos = start;
        state.error.clear();
        state.saved = None;
        self.wake.notify_one();
        let service = self.clone();
        state.task = Some(tokio::spawn(async move {
            service
                .run(
                    generation,
                    tracks,
                    start,
                    stream,
                    keep_playing,
                    from_search,
                    manual_seek,
                    notify,
                )
                .await;
        }));
        result
    }

    async fn run(
        self: Arc<Self>,
        generation: u64,
        tracks: Vec<Track>,
        mut start: f64,
        mut stream: Option<Stream>,
        mut keep_playing: bool,
        mut from_search: bool,
        mut manual_seek: bool,
        notify: oneshot::Sender<Result<Track, String>>,
    ) {
        let mut notify = Some(notify);
        self.emit_state().await;
        let mut pending: VecDeque<_> = tracks.into();
        let mut last = String::new();
        let mut retries = 0;
        let mut preplay_skips = 0usize;
        let mut force_tv = false;
        let mut finished_selection = None;
        while let Some(track) = pending.pop_front() {
            let reused_stream = stream.is_some();
            let resolved = if let Some(ready) = stream.take() {
                Ok((track.clone(), ready))
            } else {
                self.resolve(track.clone(), force_tv).await
            };
            let (track, source) = match resolved {
                Ok(value) => value,
                Err(e) => {
                    last = e;
                    force_tv = false;
                    if pending.is_empty()
                        && preplay_skips < 5
                        && let Some(next) = self.pop_next_queued(generation)
                    {
                        preplay_skips += 1;
                        pending.push_back(next);
                    }
                    continue;
                }
            };
            if from_search {
                pending.clear();
                from_search = false;
            }
            if source.duration > 0.0 {
                start = start.min((source.duration - 0.1).max(0.0));
            }
            let client = match self.host.client().await {
                Ok(client) => client,
                Err(e) => {
                    last = e;
                    break;
                }
            };
            let radio = self.radio().await;
            let needs_related = {
                let mut state = self.state.lock().unwrap();
                if state.generation != generation {
                    return;
                }
                state.track = track.clone();
                state.stream = Some(source.clone());
                state.pos = start;
                state.phase = if keep_playing {
                    Phase::Buffering
                } else {
                    Phase::Loading
                };
                self.wake.notify_one();
                state.personal |= interesting("", &track);
                if !radio || state.personal || state.playlist {
                    state.related.clear();
                } else if !pending.is_empty() {
                    state.related = pending.clone();
                }
                radio
                    && !state.repeat_all
                    && !state.personal
                    && !state.playlist
                    && state.queue.len() + state.related.len() < 50
            };
            let loud = source
                .loudness_db
                .map(|v| format!(", loudness {v:+.1} дБ"))
                .unwrap_or_default();
            let avail = if source.available_summary.is_empty() {
                String::new()
            } else {
                format!(" [форматы: {}]", source.available_summary)
            };
            log::info!(
                "YouTube: аудио {} Opus itag={} {} кбит/с 48 кГц стерео{}{}",
                source.client,
                source.itag,
                source.bitrate / 1000,
                loud,
                avail
            );
            let repeat_source = source.clone();
            let mut sent = false;
            struct AbortOnDrop(Option<JoinHandle<()>>);
            impl Drop for AbortOnDrop {
                fn drop(&mut self) {
                    if let Some(task) = self.0.take() {
                        task.abort();
                    }
                }
            }
            let manual_seek_pos = if manual_seek { Some(start) } else { None };
            manual_seek = false;
            let (sb_guard, sb_task) =
                self.sponsorblock
                    .attach(&track.id, !keep_playing, manual_seek_pos);
            let _sb_task_guard = AbortOnDrop(sb_task);
            // The audio task owns aplay. Dropping it on pause or stop closes the pipe and kills the child.
            let helper = media::mini1_helper(&self.host.data);
            let outcome = media::play(
                client,
                source,
                start,
                helper.as_deref(),
                &self.host.services,
                Some(sb_guard),
                |pos| {
                    let (first, save_bytes) = {
                        let mut state = self.state.lock().unwrap();
                        if state.generation != generation {
                            return;
                        }
                        let first = !sent;
                        sent = true;
                        state.phase = Phase::Playing;
                        state.pos = pos;
                        let save_bytes = if state
                            .saved
                            .is_none_or(|when| when.elapsed() >= Duration::from_secs(30))
                        {
                            self.record_progress(&mut state, false)
                        } else {
                            None
                        };
                        (first, save_bytes)
                    };
                    if let Some(bytes) = save_bytes {
                        self.persist_progress_bg(bytes);
                    }
                    if first {
                        self.wake.notify_one();
                        if !self.state.lock().unwrap().liked_loaded {
                            let service = self.clone();
                            tokio::spawn(async move {
                                service.ensure_liked_loaded().await;
                            });
                        }
                        if needs_related {
                            let service = self.clone();
                            let seed = track.id.clone();
                            tokio::spawn(async move {
                                service.fill_related(generation, seed).await;
                            });
                        }
                        if let Some(notify) = notify.take() {
                            let _ = notify.send(Ok(track.clone()));
                        }
                    }
                },
                || f32::from_bits(self.gain.load(Ordering::Relaxed)),
            )
            .await;
            match outcome {
                Err(error) => {
                    last = error.to_string();
                    log::warn!("YouTube: воспроизведение {last}");
                    let (retry, next_force_tv) = should_retry_playback(
                        sent,
                        reused_stream,
                        force_tv,
                        retries as u8,
                        &repeat_source.client,
                        &last,
                    );
                    if retry {
                        retries += 1;
                        if sent {
                            start = self.state.lock().unwrap().pos;
                        }
                        if repeat_source.client == "ANDROID_VR" && last.contains("(403") {
                            log::warn!("YouTube: ANDROID_VR отдал 403 (вероятно нужен PO-токен), переключаюсь на TVHTML5");
                        }
                        if repeat_source.client != "ANDROID_VR" && last.contains("(403") {
                            self.remote.invalidate_player_cache();
                        }
                        force_tv = next_force_tv;
                        keep_playing = true;
                        pending.push_front(track.clone());
                        continue;
                    }
                    if sent {
                        break;
                    }
                    force_tv = false;
                    if pending.is_empty()
                        && preplay_skips < 5
                        && let Some(next) = self.pop_next_queued(generation)
                    {
                        preplay_skips += 1;
                        pending.push_back(next);
                    }
                    continue;
                }
                Ok(()) => {
                    last.clear();
                    retries = 0;
                    preplay_skips = 0;
                    start = 0.0;
                    force_tv = false;
                    keep_playing = true;
                }
            }
            let (save_bytes, repeat_now) = {
                let mut state = self.state.lock().unwrap();
                if state.generation != generation {
                    return;
                }
                if let Some(stream) = state.stream.as_ref().filter(|st| st.duration > 0.0) {
                    state.pos = stream.duration;
                }
                (self.record_progress(&mut state, true), state.repeat)
            };
            if let Some(bytes) = save_bytes {
                self.persist_progress_sync(bytes).await;
            }
            // The shared list may have been edited while playing, even on repeat.
            pending.clear();
            if repeat_now {
                if repeat_source.ready.elapsed() < Duration::from_secs(1800) {
                    stream = Some(repeat_source);
                }
                keep_playing = false;
                pending.push_front(track);
                continue;
            }
            let radio = self.radio().await;
            let (next, related_end, candidates) = {
                let mut state = self.state.lock().unwrap();
                if state.generation != generation {
                    return;
                }
                if let Some(next) = state.advance_queue() {
                    (Some(next), false, VecDeque::new())
                } else if state.playlist {
                    break;
                } else if state.personal {
                    (None, true, VecDeque::new())
                } else if radio {
                    (
                        None,
                        false,
                        std::mem::take(&mut state.related),
                    )
                } else {
                    (None, false, VecDeque::new())
                }
            };
            if let Some(next) = next {
                pending.push_front(next);
                continue;
            }
            if related_end {
                finished_selection = Some(track.id.clone());
            } else if radio {
                if !candidates.is_empty() {
                    pending = candidates;
                    continue;
                }
                match self.related(&track.id).await {
                    Ok(related) if !related.is_empty() => {
                        pending = related.into();
                        continue;
                    }
                    _ => {}
                }
            }
            break;
        }
        {
            let mut state = self.state.lock().unwrap();
            if state.generation != generation {
                return;
            }
            state.phase = Phase::Idle;
            state.task.take();
            state.related.clear();
            state.error = last.clone();
        }
        self.wake.notify_one();
        if let Some(notify) = notify {
            let _ = notify.send(Err(if last.is_empty() {
                "YouTube ничего не нашёл".into()
            } else {
                last
            }));
        }
        self.emit_state().await;
        if let Some(id) = finished_selection {
            self.event("music.related_end", id.into()).await;
        }
    }

    async fn fill_related(&self, generation: u64, seed: String) {
        // Publish the first page immediately. Supplement short pages using
        // only mixes from this queue, never the home recommendations feed.
        let mut seen = HashSet::new();
        let mut queried = HashSet::new();
        let valid = |s: &State| {
            s.track.id == seed && !s.playlist && !s.personal && !s.repeat_all
                && ((s.generation == generation && s.playing())
                    || (s.generation == generation.wrapping_add(1) && s.phase == Phase::Paused))
        };
        for page in 0..5 {
            let id = {
                let state = self.state.lock().unwrap();
                if !valid(&state) || state.related.len() + state.queue.len() >= 50 { return; }
                seen.extend(state.queue.iter().chain(&state.related).map(|t| t.id.clone()));
                if page == 0 && state.related.is_empty() {
                    seed.clone()
                } else if let Some(t) = state.related.iter().rev().find(|t| !queried.contains(&t.id)) {
                    t.id.clone()
                } else {
                    return;
                }
            };
            queried.insert(id.clone());
            let items = if id == seed {
                self.related(&id).await
            } else {
                self.remote.mix(&id, self.account.web_headers()).await
            };
            let Ok(items) = items else { return };
            let mut state = self.state.lock().unwrap();
            if !valid(&state) { return; }
            if state.append_related(items, &mut seen) > 0 {
                self.wake.notify_one();
            }
        }
    }

    async fn related(&self, id: &str) -> Result<Vec<Track>, String> {
        let auth = self.account.web_headers();
        let tracks = match self.remote.related(id, auth.clone()).await {
            Ok(tracks) => tracks,
            Err(_) if !auth.is_empty() => self.remote.related(id, HeaderMap::new()).await?,
            Err(error) => return Err(error),
        };
        let state = self.state.lock().unwrap();
        Ok(tracks
            .into_iter()
            .filter(|t| !state.history.contains_key(&t.id))
            .take(50)
            .collect())
    }

    fn pop_next_queued(&self, generation: u64) -> Option<Track> {
        let mut state = self.state.lock().unwrap();
        if state.generation == generation {
            state.queue.pop_front()
        } else {
            None
        }
    }

    async fn launch_query(self: &Arc<Self>, op: &str, args: &Value) -> Result<Value, String> {
        let lock = self.request.lock().await;
        let query = text(&args["query"]);
        let (tracks, start) = match op {
            "play" => {
                if let Some(pid) = playlist_id_from_url(&query) {
                    drop(lock);
                    let res = self.play_playlist_op(&json!({"id": pid})).await?;
                    return Ok(res["track"].clone());
                }
                let tracks = self.search(&query, false).await?;
                self.state.lock().unwrap().personal = false;
                (tracks, 0.0)
            }
            "play_id" => {
                let id = text(&args["id"]);
                let id = video_id(&id)
                    .or_else(|| valid_id(&id).then_some(id))
                    .ok_or("Неверный ID видео YouTube")?;
                let mut track = Track {
                    id: id.clone(),
                    title: text(&args["title"]).trim().to_string(),
                    author: text(&args["author"]).trim().to_string(),
                };
                if track.title == track.id {
                    track.title.clear();
                }
                if (needs_title(&track) || track.author.is_empty())
                    && let Some(known) = self.lookup_known_track(&id).await
                {
                    if needs_title(&track) && !needs_title(&known) {
                        track.title = known.title;
                    }
                    if track.author.is_empty() && !known.author.is_empty() {
                        track.author = known.author;
                    }
                }
                self.state.lock().unwrap().personal = false;
                (vec![track], 0.0)
            }
            "queue_play" => {
                let radio = self.radio().await;
                let mut state = self.state.lock().unwrap();
                let track = state.edit_queue(op, args, radio)?;
                state.remember_current();
                (vec![track], 0.0)
            }
            "next" => {
                let radio = self.radio().await;
                let (queued, seed, radio) = {
                    let mut state = self.state.lock().unwrap();
                    let radio = radio && !state.playlist;
                    let next = state.advance_queue().or_else(|| {
                        if radio {
                            state.related.pop_front()
                        } else {
                            None
                        }
                    });
                    (next, state.track.id.clone(), radio)
                };
                let tracks = if let Some(next) = queued {
                    vec![next]
                } else if valid_id(&seed) && radio {
                    self.related(&seed).await?
                } else {
                    return Err("В очереди ничего нет".into());
                };
                (tracks, 0.0)
            }
            "resume_saved" => {
                let query = query.to_lowercase();
                let state = self.state.lock().unwrap();
                let entry = state
                    .history
                    .values()
                    .filter(|entry| {
                        !entry.complete
                            && entry.pos > 0.0
                            && (query.is_empty()
                                || entry.track.title.to_lowercase().contains(&query)
                                || entry.track.author.to_lowercase().contains(&query))
                    })
                    .max_by_key(|entry| &entry.updated)
                    .ok_or("Сохранённая позиция не найдена")?;
                (vec![entry.track.clone()], entry.pos)
            }
            _ => return Err("Неизвестная команда YouTube".into()),
        };
        if tracks.is_empty() {
            return Err("YouTube ничего не нашёл".into());
        }
        let from_search = op == "play" && tracks.len() > 1;
        let (_, generation) = self.halt(false).await;
        if !matches!(op, "next" | "queue_play") {
            let mut state = self.state.lock().unwrap();
            if state.generation == generation {
                state.played.clear();
                state.playlist = false;
                state.repeat_all = false;
                state.queue.clear();
                state.related.clear();
            }
        }
        let finished = self.launch(
            generation,
            tracks.into_iter().take(12).collect(),
            start,
            None,
            false,
            from_search,
            false,
        );
        drop(lock);
        let track = finished.await.map_err(|_| "Воспроизведение отменено")??;
        if op == "resume_saved" {
            Ok(format!("Продолжаю «{}» с сохранённого места.", track.title).into())
        } else {
            Ok(json!(track))
        }
    }

    async fn change_position(self: &Arc<Self>, op: &str, args: &Value) -> Result<Value, String> {
        let lock = self.request.lock().await;
        let (track, pos, stream, paused) = {
            let state = self.state.lock().unwrap();
            if state.phase == Phase::Idle {
                return Err("Сейчас ничего не играет".into());
            }
            if op == "resume" && state.phase != Phase::Paused {
                return Ok(Value::Null);
            }
            let delta = args["delta"].as_f64().unwrap_or(0.0);
            let position = if args["abs"] == true {
                delta
            } else {
                state.pos + delta
            };
            let max = if state.dur() > 0.0 {
                (state.dur() - 0.1).max(0.0)
            } else {
                f64::MAX
            };
            (
                state.track.clone(),
                position.clamp(0.0, max),
                state.stream.clone(),
                state.phase == Phase::Paused,
            )
        };
        if paused && op == "seek" {
            let (_, generation) = self.halt(true).await;
            let save_bytes = {
                let mut state = self.state.lock().unwrap();
                if state.generation == generation {
                    state.pos = pos;
                    state.paused_seek = true;
                    self.record_progress(&mut state, false)
                } else {
                    None
                }
            };
            if let Some(bytes) = save_bytes {
                self.persist_progress_sync(bytes).await;
            }
        } else {
            let manual_seek = {
                let mut state = self.state.lock().unwrap();
                let was_paused_seek = std::mem::take(&mut state.paused_seek);
                op == "seek" || (op == "resume" && was_paused_seek)
            };
            let generation = self.halt_transition(pos).await;
            let stream = stream.filter(|st| st.ready.elapsed() < Duration::from_secs(1800));
            let started = self.launch(generation, vec![track], pos, stream, true, false, manual_seek);
            drop(lock);
            match tokio::time::timeout(Duration::from_millis(1200), started).await {
                Ok(Ok(Ok(_))) | Ok(Err(_)) | Err(_) => {}
                Ok(Ok(Err(err))) => {
                    if self.state.lock().unwrap().generation == generation {
                        return Err(err);
                    }
                }
            }
        }
        Ok(Value::Null)
    }

    async fn proposal(self: &Arc<Self>, op: &str, args: &Value) -> Result<Value, String> {
        let lock = self.request.lock().await;
        if op == "respond" {
            let reply = text(&args["text"]).to_lowercase();
            let words: Vec<_> = reply
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty())
                .collect();
            let clean = words.join(" ");
            let answer = {
                let mut state = self.state.lock().unwrap();
                if !state.proposals() || words.len() > 8 || words.is_empty() {
                    return Ok(json!({"ok":false}));
                }
                if ["отмена", "отбой", "забей", "не включай", "не сейчас"]
                    .iter()
                    .any(|w| clean.contains(w))
                {
                    state.proposal = None;
                    return Ok(json!({"ok":true,"answer":"Ладно, оставляю на паузе."}));
                }
                if ["нет", "дальше", "следующий", "другое", "неа"]
                    .iter()
                    .any(|w| words.contains(w))
                    && !["почему нет", "почему бы и нет"].contains(&clean.as_str())
                {
                    let (until, items) = state.proposal.as_mut().unwrap();
                    items.pop_front();
                    *until = Instant::now() + Duration::from_secs(180);
                    let answer = items
                        .front()
                        .map(describe)
                        .unwrap_or_else(|| "Варианты закончились. Назови другую тему.".into());
                    return Ok(json!({"ok":true,"answer":answer}));
                }
                if (words.contains(&"не") && !clean.contains("не против"))
                    || !words.iter().any(|w| {
                        [
                            "да",
                            "давай",
                            "ага",
                            "включай",
                            "погнали",
                            "окей",
                            "согласен",
                            "можно",
                        ]
                        .contains(w)
                    }) && !["не против", "почему нет", "почему бы и нет"]
                        .contains(&clean.as_str())
                {
                    return Ok(json!({"ok":false}));
                }
                state.proposal.take().unwrap().1.pop_front().unwrap()
            };
            let (_, generation) = self.halt(false).await;
            {
                let mut state = self.state.lock().unwrap();
                if state.generation == generation {
                    state.queue.clear();
                    state.played.clear();
                    state.playlist = false;
                    state.repeat_all = false;
                    state.related.clear();
                }
            }
            let started = self.launch(generation, vec![answer], 0.0, None, false, false, false);
            drop(lock);
            let track = started.await.map_err(|_| "Воспроизведение отменено")??;
            return Ok(json!({"ok":true,"answer":format!("Включил «{}».",track.title)}));
        }
        let generation = self.state.lock().unwrap().generation;
        let items = if op == "related" {
            let expected = text(&args["expected"]);
            let id = {
                let state = self.state.lock().unwrap();
                if !expected.is_empty() && (state.track.id != expected || state.phase != Phase::Idle) {
                    return Ok(Value::Null);
                }
                state.track.id.clone()
            };
            if !valid_id(&id) {
                return Err("Нет текущего видео YouTube".into());
            }
            self.related(&id).await?
        } else {
            let query = text(&args["query"]);
            let headers = self.account.headers(false).await?;
            let feed = self
                .remote
                .recommendations(headers)
                .await
                .unwrap_or_default();
            let (mut candidates, unplayed) = {
                let state = self.state.lock().unwrap();
                let unplayed: Vec<_> = feed
                    .into_iter()
                    .filter(|track| !state.history.contains_key(&track.id))
                    .collect();
                let matched: Vec<_> = unplayed
                    .iter()
                    .filter(|track| interesting(&query, track))
                    .cloned()
                    .collect();
                (matched, unplayed)
            };
            if candidates.is_empty() && !unplayed.is_empty() && genre_terms(&query).is_none() {
                candidates = unplayed;
            }
            if candidates.is_empty() {
                candidates = self.search(&query, true).await?;
            }
            candidates
        };
        if op == "related" && args["play"] == true {
            let mut iter = items.into_iter();
            let first = iter.next().ok_or("Подходящих видео YouTube нет")?;
            let rest: VecDeque<Track> = iter.collect();
            let (_, generation) = self.halt(false).await;
            {
                let mut state = self.state.lock().unwrap();
                if state.generation == generation {
                    state.personal = false;
                    state.proposal = None;
                    state.played.clear();
                    state.queue.clear();
                    state.playlist = false;
                    state.repeat_all = false;
                    state.related = rest;
                }
            }
            let started = self.launch(generation, vec![first], 0.0, None, false, false, false);
            drop(lock);
            let track = started.await.map_err(|_| "Воспроизведение отменено")??;
            return Ok(json!({"track": track}));
        }
        let Some(first) = items.first() else {
            return Err("Подходящих видео YouTube нет".into());
        };
        let answer = describe(first);
        if self.state.lock().unwrap().generation != generation {
            return Ok(Value::Null);
        }
        let (_, generation) = self.halt(true).await;
        let mut state = self.state.lock().unwrap();
        if state.generation != generation {
            return Err("Подбор отменён".into());
        }
        state.personal = true;
        state.proposal = Some((Instant::now() + Duration::from_secs(180), items.into()));
        Ok(answer.into())
    }

    pub async fn music(self: &Arc<Self>, input: Value) -> Result<Value, String> {
        self.init().await?;
        let op = input["op"].as_str().unwrap_or_default();
        let result = self.command(op, &input["args"]).await;
        let state = self.state.lock().unwrap().current();
        match result {
            Ok(value) => Ok(json!({"value":value,"state":state})),
            Err(error) => {
                Ok(json!({"error":error,"login":remote::login_required(&error),"state":state}))
            }
        }
    }

    async fn command(self: &Arc<Self>, op: &str, args: &Value) -> Result<Value, String> {
        match op {
            "state" => Ok(Value::Null),
            "snapshot" => {
                let radio = self.radio().await;
                Ok(self.state.lock().unwrap().snapshot(radio))
            }
            "play" | "play_id" | "queue_play" | "next" | "resume_saved" => self.launch_query(op, args).await,
            "library" => self.load_library(
                args["refresh"] == true,
                args["offset"].as_u64().unwrap_or(0) as usize,
                Self::page_limit(args),
            ).await,
            "playlist_items" => {
                let raw_id = text(&args["id"]);
                let id = normalize_playlist_id(&raw_id).unwrap_or_else(|| raw_id.trim().to_string());
                let tracks = self
                    .load_playlist_items(&id, args["refresh"] == true)
                    .await?;
                let offset = args["offset"].as_u64().unwrap_or(0) as usize;
                let limit = Self::page_limit(args);
                let total = tracks.len();
                Ok(json!({"id": id, "tracks": Self::page_tracks(tracks, offset, limit), "total": total}))
            }
            "play_liked" => self.play_liked_op(args).await,
            "play_playlist" => self.play_playlist_op(args).await,
            "enqueue" => {
                let _lock = self.request.lock().await;
                let id = text(&args["id"]);
                let mut track = if valid_id(&id) {
                    Track { id, ..Default::default() }
                } else {
                    self.search(&text(&args["query"]), false)
                        .await?
                        .into_iter()
                        .next()
                        .ok_or("YouTube ничего не нашёл")?
                };
                let hint_title = text(&args["title"]).trim().to_string();
                let hint_author = text(&args["author"]).trim().to_string();
                if needs_title(&track) && !hint_title.is_empty() && hint_title != track.id {
                    track.title = hint_title;
                }
                if track.author.is_empty() && !hint_author.is_empty() {
                    track.author = hint_author;
                }
                if (needs_title(&track) || track.author.is_empty())
                    && let Some(known) = self.lookup_known_track(&track.id).await
                {
                    if needs_title(&track) && !needs_title(&known) {
                        track.title = known.title;
                    }
                    if track.author.is_empty() && !known.author.is_empty() {
                        track.author = known.author;
                    }
                }
                if (needs_title(&track) || track.author.is_empty())
                    && let Ok(meta) = self.remote.oembed(&track.id).await
                {
                    if needs_title(&track) && !needs_title(&meta) {
                        track.title = meta.title;
                    }
                    if track.author.is_empty() && !meta.author.is_empty() {
                        track.author = meta.author;
                    }
                }
                if track.title.is_empty() {
                    track.title = track.id.clone();
                }
                let mut state = self.state.lock().unwrap();
                if state.queue.len() >= 100 {
                    return Err("Очередь заполнена".into());
                }
                state.queue.push_back(track.clone());
                Ok(json!(track))
            }
            "like" => self.like_op(args).await,
            "dislike" => self.dislike_op(args).await,
            "search" => self.search_op(args).await,
            "suggest" => self.suggest_op(args).await,
            "unqueue" | "queue_move" => {
                let _lock = self.request.lock().await;
                let radio = self.radio().await;
                self.state.lock().unwrap().edit_queue(op, args, radio)?;
                Ok(Value::Null)
            }
            "stop" | "pause" => Ok(self.halt(op == "pause").await.0.into()),
            "resume" | "seek" => self.change_position(op, args).await,
            "propose" | "related" | "respond" => self.proposal(op, args).await,
            "radio_reset" => {
                let mut state = self.state.lock().unwrap();
                state.queue.clear();
                state.related.clear();
                state.personal = false;
                Ok(Value::Null)
            }
            "repeat" => {
                let mut state = self.state.lock().unwrap();
                state.set_repeat(args);
                self.wake.notify_one();
                Ok(state.repeat.into())
            }
            "warm" => {
                self.remote.warm().await?;
                Ok(Value::Null)
            }
            "cookies_set" => {
                self.account
                    .set_cookies(&self.remote, args["cookies"].as_str().unwrap_or_default())
                    .await?;
                self.account.clear_profile_cache().await;
                self.library_cache.lock().await.clear();
                let mut state = self.state.lock().unwrap();
                state.liked_ids.clear();
                state.liked_loaded = false;
                self.wake.notify_one();
                Ok(Value::Null)
            }
            "cookies_clear" => {
                self.account.clear_cookies()?;
                self.account.clear_profile_cache().await;
                self.library_cache.lock().await.clear();
                let mut state = self.state.lock().unwrap();
                state.liked_ids.clear();
                state.liked_loaded = false;
                self.wake.notify_one();
                Ok(Value::Null)
            }
            "account" => {
                Ok(json!({"set":self.account.has_cookies(),"account":self.account.state(&self.remote).await?}))
            }
            "account_begin" => self.account.begin(&self.remote).await,
            "account_logout" => {
                self.account.logout().await?;
                let _ = self.account.clear_cookies();
                self.library_cache.lock().await.clear();
                let mut state = self.state.lock().unwrap();
                state.liked_ids.clear();
                state.liked_loaded = false;
                self.wake.notify_one();
                Ok(Value::Null)
            }
            _ => Err("Неизвестная команда плеера".into()),
        }
    }

    async fn auth_headers(&self) -> Result<HeaderMap, String> {
        if !self.account.is_signed_in().await {
            return Ok(HeaderMap::new());
        }
        self.account.headers(false).await
    }

    async fn load_library(&self, refresh: bool, offset: usize, limit: usize) -> Result<Value, String> {
        let headers = self.auth_headers().await?;
        if headers.is_empty() {
            return Ok(json!({"signed_in": false, "liked": [], "playlists": []}));
        }
        let (cached_liked, cached_playlists) = if refresh {
            (None, None)
        } else {
            let cache = self.library_cache.lock().await;
            (
                cache
                    .liked
                    .as_ref()
                    .filter(|(at, _)| at.elapsed() < LIBRARY_CACHE_TTL)
                    .map(|(_, v)| v.clone()),
                cache
                    .playlists
                    .as_ref()
                    .filter(|(at, _)| at.elapsed() < LIBRARY_CACHE_TTL)
                    .map(|(_, v)| v.clone()),
            )
        };

        let liked_fut = async {
            match cached_liked {
                Some(v) => Ok(v),
                None => self.fetch_liked_tracks(headers.clone()).await,
            }
        };
        let playlists_fut = async {
            match cached_playlists {
                Some(v) => Ok(v),
                None => self.remote.playlists(headers.clone()).await,
            }
        };
        let (liked_res, playlists_res) = tokio::join!(liked_fut, playlists_fut);

        if let Err(ref e) = liked_res
            && e.contains("войти заново")
        {
            return Err(e.clone());
        }
        if let Err(ref e) = playlists_res
            && e.contains("войти заново")
        {
            return Err(e.clone());
        }

        let mut error = String::new();
        let liked = match liked_res {
            Ok(v) => {
                {
                    let mut st = self.state.lock().unwrap();
                    st.liked_ids = v.iter().map(|t| t.id.clone()).collect();
                    st.liked_loaded = true;
                    self.wake.notify_one();
                }
                let mut cache = self.library_cache.lock().await;
                cache.liked = Some((Instant::now(), v.clone()));
                v
            }
            Err(e) => {
                error = e;
                Vec::new()
            }
        };
        let playlists = match playlists_res {
            Ok(v) => {
                let mut cache = self.library_cache.lock().await;
                cache.playlists = Some((Instant::now(), v.clone()));
                v
            }
            Err(e) => {
                if error.is_empty() {
                    error = e;
                }
                Vec::new()
            }
        };
        if !error.is_empty() && liked.is_empty() && playlists.is_empty() {
            return Err(error);
        }
        let liked_total = liked.len();
        let liked = liked.into_iter().skip(offset).take(limit.max(1)).collect::<Vec<_>>();
        let mut out = json!({
            "signed_in": true,
            "liked": liked,
            "liked_total": liked_total,
            "playlists": playlists
        });
        if !error.is_empty() {
            out["error"] = error.into();
        }
        Ok(out)
    }

    async fn load_playlist_items(&self, id: &str, refresh: bool) -> Result<Vec<Track>, String> {
        let id = normalize_playlist_id(id)
            .ok_or("Неверный ID плейлиста YouTube")?;
        if !refresh {
            let cache = self.library_cache.lock().await;
            if let Some((at, tracks)) = cache.items.get(&id)
                && at.elapsed() < LIBRARY_CACHE_TTL
            {
                return Ok(tracks.clone());
            }
        }
        let headers = self.auth_headers().await.unwrap_or_default();
        let tracks = tokio::time::timeout(
            LIBRARY_FETCH_TIMEOUT,
            self.remote.playlist_tracks(&id, headers),
        )
        .await
        .map_err(|_| "YouTube не успел загрузить все страницы плейлиста")??;
        let mut cache = self.library_cache.lock().await;
        if cache.items.len() >= 24 {
            cache.items.clear();
        }
        cache
            .items
            .insert(id, (Instant::now(), tracks.clone()));
        Ok(tracks)
    }

    /// Ядро до 0.11.3 не листает списки и `limit` не передаёт: ему отдаём сразу всё, как раньше.
    fn page_limit(args: &Value) -> usize {
        args["limit"].as_u64().map_or(1000, |n| n as usize)
    }

    fn page_tracks(tracks: Vec<Track>, offset: usize, limit: usize) -> Vec<Track> {
        tracks.into_iter().skip(offset).take(limit.max(1)).collect()
    }

    async fn fetch_liked_tracks(&self, headers: HeaderMap) -> Result<Vec<Track>, String> {
        tokio::time::timeout(LIBRARY_FETCH_TIMEOUT, self.remote.liked_tracks(headers))
            .await
            .map_err(|_| "YouTube не успел загрузить все страницы лайков")?
    }

    async fn play_liked_op(self: &Arc<Self>, args: &Value) -> Result<Value, String> {
        let lock = self.request.lock().await;
        let headers = self.auth_headers().await?;
        if headers.is_empty() {
            return Err("Чтобы слушать лайки, войдите в аккаунт YouTube в настройках.".into());
        }
        let cached = {
            let cache = self.library_cache.lock().await;
            cache
                .liked
                .as_ref()
                .filter(|(at, _)| at.elapsed() < LIBRARY_CACHE_TTL)
                .map(|(_, v)| v.clone())
        };
        let tracks = match cached {
            Some(v) => v,
            None => {
                let fresh = self.fetch_liked_tracks(headers).await?;
                {
                    let mut st = self.state.lock().unwrap();
                    st.liked_ids = fresh.iter().map(|t| t.id.clone()).collect();
                    st.liked_loaded = true;
                    self.wake.notify_one();
                }
                self.library_cache.lock().await.liked = Some((Instant::now(), fresh.clone()));
                fresh
            }
        };
        if tracks.is_empty() {
            return Err("В аккаунте YouTube пока нет понравившихся видео".into());
        }
        let index = args["index"].as_u64().unwrap_or(0) as usize;
        let shuffle = args["shuffle"] == true;
        let queue = args["queue"] == true;
        let (started, count) = self.play_track_list(lock, tracks, index, shuffle, queue).await?;
        Ok(json!({"track": started, "count": count}))
    }

    async fn play_playlist_op(self: &Arc<Self>, args: &Value) -> Result<Value, String> {
        let lock = self.request.lock().await;
        let raw_id = text(&args["id"]).trim().to_string();
        let raw_query = text(&args["query"]).trim().to_string();
        let index = args["index"].as_u64().unwrap_or(0) as usize;
        let shuffle = args["shuffle"] == true;
        let queue = args["queue"] == true;

        let id = normalize_playlist_id(&raw_id)
            .or_else(|| normalize_playlist_id(&raw_query))
            .unwrap_or_default();

        if !id.is_empty() {
            let tracks = self.load_playlist_items(&id, false).await?;
            if tracks.is_empty() {
                return Err("Плейлист пуст или недоступен".into());
            }
            let title = {
                let cache = self.library_cache.lock().await;
                cache
                    .playlists
                    .as_ref()
                    .and_then(|(_, pls)| pls.iter().find(|p| p.id == id))
                    .map(|p| p.title.clone())
                    .unwrap_or_default()
            };
            let (started, count) = self
                .play_track_list(lock, tracks, index, shuffle, queue)
                .await?;
            return Ok(json!({"track": started, "count": count, "playlist": title}));
        }

        if raw_query.is_empty() {
            return Err("Укажите название плейлиста".into());
        }

        let headers = self.auth_headers().await.unwrap_or_default();
        if !headers.is_empty() {
            let saved = {
                let cache = self.library_cache.lock().await;
                cache
                    .playlists
                    .as_ref()
                    .filter(|(at, _)| at.elapsed() < LIBRARY_CACHE_TTL)
                    .map(|(_, v)| v.clone())
            };
            let saved = match saved {
                Some(v) => v,
                None => match self.remote.playlists(headers.clone()).await {
                    Ok(v) => {
                        self.library_cache.lock().await.playlists =
                            Some((Instant::now(), v.clone()));
                        v
                    }
                    Err(_) => Vec::new(),
                },
            };
            if let Some(matched) = match_saved_playlist(&saved, &raw_query).cloned() {
                if let Ok(tracks) = self.load_playlist_items(&matched.id, false).await
                    && !tracks.is_empty()
                {
                    let (started, count) = self
                        .play_track_list(lock, tracks, index, shuffle, queue)
                        .await?;
                    return Ok(json!({
                        "track": started,
                        "count": count,
                        "playlist": matched.title
                    }));
                }
            }
        }

        if let Ok(found) = self.remote.search_playlists(&raw_query, HeaderMap::new()).await {
            for pl in found.into_iter().take(3) {
                if let Ok(tracks) = self.load_playlist_items(&pl.id, false).await
                    && !tracks.is_empty()
                {
                    let (started, count) = self
                        .play_track_list(lock, tracks, index, shuffle, queue)
                        .await?;
                    return Ok(json!({
                        "track": started,
                        "count": count,
                        "playlist": pl.title
                    }));
                }
            }
        }

        let tracks = self.search(&format!("{raw_query} плейлист"), false).await?;
        if tracks.is_empty() {
            return Err("Плейлист не найден на YouTube".into());
        }
        let (started, count) = self
            .play_track_list(lock, tracks, index, shuffle, queue)
            .await?;
        Ok(json!({"track": started, "count": count, "playlist": ""}))
    }

    async fn play_track_list(
        self: &Arc<Self>,
        lock: tokio::sync::MutexGuard<'_, ()>,
        mut tracks: Vec<Track>,
        start_index: usize,
        shuffle: bool,
        enqueue_only: bool,
    ) -> Result<(Track, usize), String> {
        if tracks.is_empty() {
            return Err("В списке нет доступных треков".into());
        }
        let mut played = VecDeque::new();
        if shuffle {
            shuffle_tracks(&mut tracks);
        } else if start_index > 0 {
            if start_index >= tracks.len() {
                return Err("Трек не найден в списке".into());
            }
            played.extend(tracks.drain(..start_index));
        }
        tracks.truncate(100);
        if enqueue_only {
            let first = tracks[0].clone();
            let mut state = self.state.lock().unwrap();
            let avail = 100usize.saturating_sub(state.queue.len());
            if avail == 0 {
                return Err("Очередь заполнена".into());
            }
            let added = tracks.len().min(avail);
            for t in tracks.into_iter().take(added) {
                state.queue.push_back(t);
            }
            return Ok((first, added));
        }
        let total = tracks.len();
        let first = tracks.remove(0);
        let (_, generation) = self.halt(false).await;
        {
            let mut state = self.state.lock().unwrap();
            if state.generation == generation {
                state.personal = false;
                state.related.clear();
                state.playlist = true;
                state.played = played;
                state.queue = tracks.into();
            }
        }
        let finished = self.launch(generation, vec![first], 0.0, None, false, false, false);
        drop(lock);
        let started = finished.await.map_err(|_| "Воспроизведение отменено")??;
        Ok((started, total))
    }

    async fn ensure_liked_loaded(&self) {
        if self.state.lock().unwrap().liked_loaded {
            return;
        }
        let Ok(headers) = self.auth_headers().await else {
            return;
        };
        if headers.is_empty() {
            return;
        }
        let cached = {
            let cache = self.library_cache.lock().await;
            cache
                .liked
                .as_ref()
                .filter(|(at, _)| at.elapsed() < LIBRARY_CACHE_TTL)
                .map(|(_, v)| v.clone())
        };
        let tracks = match cached {
            Some(v) => Ok(v),
            None => self.fetch_liked_tracks(headers).await,
        };
        if let Ok(tracks) = tracks {
            {
                let mut st = self.state.lock().unwrap();
                st.liked_ids = tracks.iter().map(|t| t.id.clone()).collect();
                st.liked_loaded = true;
                self.wake.notify_one();
            }
            self.library_cache.lock().await.liked = Some((Instant::now(), tracks));
        }
    }

    fn resolve_rating_target(&self, args: &Value) -> Result<(String, bool, bool), String> {
        let raw_id = text(&args["id"]).trim().to_string();
        if !raw_id.is_empty() {
            let id = video_id(&raw_id)
                .or_else(|| valid_id(&raw_id).then_some(raw_id))
                .ok_or("Неверный ID видео YouTube")?;
            let st = self.state.lock().unwrap();
            let is_current = st.phase != Phase::Idle && st.track.id == id;
            Ok((id, st.playing(), is_current))
        } else {
            let st = self.state.lock().unwrap();
            if st.phase != Phase::Idle && valid_id(&st.track.id) {
                Ok((st.track.id.clone(), st.playing(), true))
            } else {
                Err("Сейчас ничего не играет".into())
            }
        }
    }

    async fn like_op(&self, args: &Value) -> Result<Value, String> {
        let (id, _, _) = self.resolve_rating_target(args)?;
        let headers = self.auth_headers().await?;
        if headers.is_empty() {
            return Err("Войдите в аккаунт YouTube в настройках".into());
        }
        if args["liked"].as_bool().is_none() && !self.state.lock().unwrap().liked_loaded {
            self.ensure_liked_loaded().await;
        }
        let liked = args["liked"].as_bool().unwrap_or_else(|| {
            !self.state.lock().unwrap().liked_ids.contains(&id)
        });
        self.remote.set_like(&id, liked, headers).await?;

        let mut track = Track {
            id: id.clone(),
            title: text(&args["title"]).trim().to_string(),
            author: text(&args["author"]).trim().to_string(),
        };
        if track.title == track.id {
            track.title.clear();
        }
        if (needs_title(&track) || track.author.is_empty())
            && let Some(known) = self.lookup_known_track(&id).await
        {
            if needs_title(&track) && !needs_title(&known) {
                track.title = known.title;
            }
            if track.author.is_empty() && !known.author.is_empty() {
                track.author = known.author;
            }
        }
        if (needs_title(&track) || track.author.is_empty())
            && let Ok(meta) = self.remote.oembed(&id).await
        {
            if needs_title(&track) && !needs_title(&meta) {
                track.title = meta.title;
            }
            if track.author.is_empty() && !meta.author.is_empty() {
                track.author = meta.author;
            }
        }
        if track.title.is_empty() {
            track.title = id.clone();
        }

        {
            let mut st = self.state.lock().unwrap();
            if liked {
                st.liked_ids.insert(id.clone());
            } else {
                st.liked_ids.remove(&id);
            }
            st.liked_loaded = true;
            self.wake.notify_one();
        }
        {
            let mut cache = self.library_cache.lock().await;
            if liked {
                cache.liked = None;
            } else if let Some((_, list)) = cache.liked.as_mut() {
                list.retain(|t| t.id != id);
            }
        }
        Ok(json!({"id": id, "liked": liked, "track": track}))
    }

    async fn dislike_op(self: &Arc<Self>, args: &Value) -> Result<Value, String> {
        let (id, was_playing, is_current) = self.resolve_rating_target(args)?;
        let headers = self.auth_headers().await?;
        if headers.is_empty() {
            return Err("Войдите в аккаунт YouTube в настройках".into());
        }
        self.remote.set_rating(&id, "dislike", headers).await?;
        {
            let mut st = self.state.lock().unwrap();
            st.liked_ids.remove(&id);
            self.wake.notify_one();
        }
        {
            let mut cache = self.library_cache.lock().await;
            if let Some((at, list)) = cache.liked.as_mut() {
                list.retain(|t| t.id != id);
                *at = Instant::now();
            }
        }
        if is_current && was_playing {
            let _ = self.launch_query("next", &Value::Null).await;
        }
        Ok(json!({"id": id, "disliked": true}))
    }

    async fn suggest_op(&self, args: &Value) -> Result<Value, String> {
        let query = text(&args["query"]).trim().to_string();
        if query.is_empty() {
            return Ok(json!({"query": "", "suggestions": []}));
        }
        if query.chars().count() > 512 {
            return Err("Слишком длинный запрос".into());
        }
        let suggestions = self.remote.suggest(&query).await?;
        Ok(json!({"query": query, "suggestions": suggestions}))
    }

    async fn search_op(&self, args: &Value) -> Result<Value, String> {
        let query = text(&args["query"]).trim().to_string();
        let continuation = text(&args["continuation"]).trim().to_string();
        if query.is_empty() && continuation.is_empty() {
            return Err("Введите запрос для поиска".into());
        }
        if query.len() > 2048 || continuation.len() > 8192 {
            return Err("Слишком длинный запрос".into());
        }
        if args["type"] == "music" || args["sort"] == "music" {
            if continuation.is_empty() && (video_id(&query).is_some() || playlist_id_from_url(&query).is_some()) {
                return Err("Для поиска музыки введите название трека или исполнителя.".into());
            }
            let page = self.remote.search_songs(&query, &continuation).await?;
            return Ok(json!({
                "query": query, "music_only": true, "items": page.items,
                "continuation": page.continuation, "chips": [], "correction": page.correction
            }));
        }
        let kind = match text(&args["type"]).trim() {
            "playlist" => "playlist",
            "shorts" => "shorts",
            "all" => "all",
            _ => "video",
        };
        if continuation.is_empty()
            && let Some(id) = video_id(&query).or_else(|| valid_id(&query).then(|| query.clone()))
        {
            let mut track = self
                .lookup_known_track(&id)
                .await
                .unwrap_or_else(|| Track::from_id(id.clone()));
            if (needs_title(&track) || track.author.is_empty())
                && let Ok(meta) = self.remote.oembed(&id).await
            {
                if needs_title(&track) && !needs_title(&meta) {
                    track.title = meta.title;
                }
                if track.author.is_empty() && !meta.author.is_empty() {
                    track.author = meta.author;
                }
            }
            if track.title.is_empty() {
                track.title = id.clone();
            }
            return Ok(json!({
                "query": query,
                "items": [SearchItem {
                    kind: "video".into(),
                    id: id.clone(),
                    title: track.title,
                    author: track.author,
                    thumb: format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg"),
                    ..Default::default()
                }],
                "continuation": "",
                "chips": [],
                "correction": Value::Null,
                "blurred": false
            }));
        }
        if continuation.is_empty()
            && let Some(pid) = playlist_id_from_url(&query)
        {
            let title = self
                .library_cache
                .lock()
                .await
                .playlists
                .as_ref()
                .and_then(|(_, list)| list.iter().find(|p| p.id == pid).map(|p| p.title.clone()))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Плейлист YouTube".into());
            return Ok(json!({
                "query": query,
                "items": [SearchItem {
                    kind: "playlist".into(),
                    id: pid,
                    title,
                    ..Default::default()
                }],
                "continuation": "",
                "chips": [],
                "correction": Value::Null,
                "blurred": false
            }));
        }
        let filter = SearchFilter {
            kind: kind.to_string(),
            sort: text(&args["sort"]).trim().to_string(),
            date: text(&args["date"]).trim().to_string(),
            duration: text(&args["duration"]).trim().to_string(),
            live: args["live"] == true,
            hd: args["hd"] == true,
            subtitles: args["subtitles"] == true,
            raw_params: text(&args["params"]).trim().to_string(),
            continuation,
        };
        let has_matching = |page: &SearchPage| {
            if filter.kind == "playlist" {
                !page.items.is_empty()
            } else {
                page.items.iter().any(|i| i.kind == "video")
            }
        };
        let personal = self.account.web_headers();
        let page = if !personal.is_empty() {
            match self.remote.search_filtered(&query, &filter, personal).await {
                Ok(found) if has_matching(&found) => found,
                first => {
                    let auth = self.auth_headers().await.unwrap_or_default();
                    if !auth.is_empty() {
                        match self.remote.search_filtered(&query, &filter, auth).await {
                            Ok(found) if !found.items.is_empty() => found,
                            _ => first?,
                        }
                    } else {
                        first?
                    }
                }
            }
        } else {
            let auth = self.auth_headers().await.unwrap_or_default();
            self.remote
                .search_filtered(&query, &filter, auth)
                .await?
        };
        Ok(json!({
            "query": query,
            "items": page.items,
            "continuation": page.continuation,
            "chips": page.chips,
            "correction": page.correction,
            "blurred": page.blurred
        }))
    }
}

fn needs_title(track: &Track) -> bool {
    let t = track.title.trim();
    t.is_empty() || t == track.id
}

fn shuffle_tracks(tracks: &mut [Track]) {
    if tracks.len() < 2 {
        return;
    }
    for i in (1..tracks.len()).rev() {
        let j = match random::<8>() {
            Ok(bytes) => (u64::from_le_bytes(bytes) as usize) % (i + 1),
            Err(_) => break,
        };
        tracks.swap(i, j);
    }
}

pub(crate) fn match_saved_playlist<'a>(
    playlists: &'a [Playlist],
    query: &str,
) -> Option<&'a Playlist> {
    let q = normal(query);
    if q.is_empty() {
        return None;
    }
    if let Some(exact) = playlists.iter().find(|p| normal(&p.title) == q) {
        return Some(exact);
    }
    let q_words: Vec<&str> = q.split_whitespace().collect();
    let mut best: Option<(usize, &Playlist)> = None;
    for p in playlists {
        let title = normal(&p.title);
        if title.is_empty() {
            continue;
        }
        let matched = title.contains(&q)
            || (!q_words.is_empty()
                && q_words.iter().all(|w| {
                    title
                        .split_whitespace()
                        .any(|tw| tw == *w || (w.chars().count() >= 3 && tw.starts_with(w)))
                }));
        if matched {
            let diff = title.len().abs_diff(q.len());
            if best.is_none_or(|(best_diff, _)| diff < best_diff) {
                best = Some((diff, p));
            }
        }
    }
    best.map(|(_, p)| p)
}

fn genre_terms(query: &str) -> Option<&'static [&'static str]> {
    let query = query.to_lowercase();
    for (want, terms) in [
        (
            &["стендап", "standup"][..],
            &["стендап", "standup", "stand up"][..],
        ),
        (&["апвоут", "upvote"][..], &["апвоут", "upvote"][..]),
        (
            &["музык", "песн", "трек", "рок"][..],
            &[
                "музык",
                "music",
                "альбом",
                "playlist",
                "концерт",
                "official audio",
            ][..],
        ),
    ] {
        if want.iter().any(|word| query.contains(word)) {
            return Some(terms);
        }
    }
    None
}

fn interesting(query: &str, track: &Track) -> bool {
    let title = format!("{} {}", track.title, track.author).to_lowercase();
    if let Some(terms) = genre_terms(query) {
        return terms.iter().any(|term| title.contains(term));
    }
    [
        "подкаст",
        "podcast",
        "интервью",
        "лекция",
        "история",
        "аудиокниг",
        "стендап",
        "разбор",
        "апвоут",
    ]
    .iter()
    .any(|word| title.contains(word))
}

fn describe(track: &Track) -> String {
    format!("Нашёл на YouTube «{}». Послушаем?", track.title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_core_without_paging_gets_the_whole_list() {
        assert_eq!(Youtube::page_limit(&json!({"id": "PL1"})), 1000);
        assert_eq!(Youtube::page_limit(&json!({"limit": 50})), 50);
    }

    #[test]
    fn mix_topup_preserves_manual_edits_excludes_duplicates_and_caps_the_queue() {
        let t = |i: usize| Track { id: i.to_string(), ..Default::default() };
        let mut s = State { track: t(0), ..State::default() };
        s.queue.push_back(t(1));
        let mut seen = HashSet::new();
        assert_eq!(s.append_related((0..20).map(t).collect(), &mut seen), 18);
        s.related.pop_front();
        s.related.swap(0, 1);
        assert_eq!(s.append_related((0..75).map(t).collect(), &mut seen), 32);
        assert_eq!(s.related.len() + s.queue.len(), 50);
        assert_eq!(s.related[0].id, "4");
        assert!(!s.related.iter().any(|t| t.id == "2"));
    }

    #[test]
    fn cycling_repeat_keeps_radio_and_plays_the_displayed_order() {
        let t = |id: &str| Track { id: id.into(), ..Default::default() };
        let mut s = State { track: t("a"), ..State::default() };
        s.related.extend([t("b"), t("c")]);
        s.set_repeat(&json!({"mode":"all"}));
        s.set_repeat(&json!({"mode":"one"}));
        assert_eq!(s.repeat_mode(), "one");
        s.set_repeat(&json!({"mode":"off"}));
        assert!(!s.playlist && !s.repeat_all && !s.repeat);
        assert!(s.queue.is_empty());
        assert_eq!(s.snapshot(true)["next"][0]["ID"], "b");
        s.set_repeat(&json!({"mode":"all"}));
        for id in ["b", "c", "a", "b"] {
            s.track = s.advance_queue().unwrap();
            assert_eq!(s.track.id, id);
        }
        s.set_repeat(&json!({"mode":"off"}));
        assert_eq!(s.advance_queue().unwrap().id, "c");
        assert!(s.advance_queue().is_none());
        assert!(!s.playlist);
    }

    #[test]
    fn playlist_wraps_only_in_repeat_all_and_returns_fifty_rows() {
        let mut s = State { playlist: true, ..State::default() };
        let track = |id: usize| Track { id: id.to_string(), ..Default::default() };
        s.track = track(0);
        s.queue.extend((1..=53).map(track));
        assert_eq!(s.snapshot(true)["next"].as_array().unwrap().len(), 50);
        for id in 1..=53 {
            s.track = s.advance_queue().unwrap();
            assert_eq!(s.track.id, id.to_string());
        }
        assert!(s.advance_queue().is_none());
        s.repeat_all = true;
        assert_eq!(s.advance_queue().unwrap().id, "0");
        assert_eq!(s.queue.len(), 53);
        assert!(s.played.is_empty());
    }

    #[test]
    fn queue_edits_validate_both_ids_and_preserve_order() {
        let mut s = State::default();
        let track = |id: &str| Track { id: id.into(), ..Default::default() };
        s.queue.extend([track("a"), track("b")]);
        s.related.extend([track("c"), track("d")]);
        let args = json!({"index":3,"expected":"d","to":2,"target":"c"});
        assert!(s.edit_queue("queue_move", &args, false).is_err());
        s.edit_queue("queue_move", &args, true).unwrap();
        assert!(s.edit_queue("queue_move", &args, true).is_err());
        assert_eq!(s.related[0].id, "d");
        s.edit_queue("queue_move", &json!({"index":0,"expected":"a","to":3,"target":"c"}), true).unwrap();
        assert_eq!(s.queue.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["b","d","c","a"]);
        assert!(s.edit_queue("unqueue", &json!({"index":0,"expected":"a"}), true).is_err());
        assert_eq!(s.edit_queue("queue_play", &json!({"index":1,"expected":"d"}), true).unwrap().id, "d");
        assert_eq!(s.queue.len(), 3);
    }

    #[tokio::test]
    #[ignore = "live YouTube music recommendations"]
    async fn public_music_queue() {
        let id = std::env::var("YOUTUBE_TEST_TRACK").unwrap_or_else(|_| "dQw4w9WgXcQ".into());
        assert!(valid_id(&id));
        let host = Host::new(
            Arc::new(|_, _| Box::pin(async { Ok(json!({})) })),
            std::env::temp_dir().join(format!("jarvis-yt-mix-{}", std::process::id())),
        );
        let yt = Youtube::new(host);
        {
            let mut s = yt.state.lock().unwrap();
            s.phase = Phase::Playing;
            s.track = Track::from_id(id.clone());
        }
        yt.fill_related(0, id.clone()).await;
        let s = yt.state.lock().unwrap();
        let unique: HashSet<_> = s.related.iter().map(|t| t.id.as_str()).collect();
        eprintln!("Mix returned {} unique tracks", unique.len());
        assert!((1..=50).contains(&unique.len()));
        assert_eq!(unique.len(), s.related.len());
        assert!(!unique.contains(id.as_str()));
        assert!(s.related.iter().all(|t| !t.title.to_lowercase().contains("#shorts")));
    }

    #[tokio::test]
    #[ignore = "live YouTube probe"]
    async fn public_audio() {
        check_public_audio(true).await;
    }

    #[tokio::test]
    #[ignore = "live YouTube playback from an empty player"]
    async fn public_audio_default_route() {
        check_public_audio(false).await;
    }

    async fn check_public_audio(prewarm: bool) {
        let data = std::env::temp_dir().join(format!(
            "jarvis-yt-probe-{}-{prewarm}-{}", std::process::id(), jarvis_home_common::now()
        ));
        std::fs::create_dir(&data).unwrap();
        let host = Arc::new(Host::new(
            Arc::new(|_, _| Box::pin(async { Ok(json!({})) })),
            data.clone(),
        ));
        let remote = Remote::new(host.clone());
        if prewarm {
            remote.warm().await.unwrap();
        }
        let (_, source) = remote
            .resolve("jNQXAC9IVRw", HeaderMap::new(), false)
            .await
            .unwrap();
        let mut bytes = 0;
        if prewarm {
            assert_eq!(source.client, "TVHTML5");
        }
        eprintln!("Source {} itag {}", source.client, source.itag);
        let mut audio = media::Audio::open(host.client().await.unwrap(), source, 0.0, 1.0)
            .await
            .unwrap();
        while bytes < 96000 {
            let Some((_, pcm)) = audio.next(1.0).await.unwrap() else {
                break;
            };
            bytes += pcm.len();
        }
        assert!(bytes >= 96000);
        drop(remote);
        drop(host);
        let _ = std::fs::remove_file(data.join("player-cache.json.gz"));
        let _ = std::fs::remove_dir(data);
    }

    #[tokio::test]
    async fn isolated_player_extracts_signature_and_rate_functions() {
        let fixture = r#"(function(){
            function makeUrl(url, key, sig) {
                let params = new Map([[key, sig]]);
                params.set("alr", "yes");
                return new Wrapped(params);
            }
            function Wrapped(params) { this.params = params; }
            Wrapped.prototype.set = function(k,v) { this.params.set(k,v); };
            Wrapped.prototype.get = function(k) { return this.params.get(k); };
            Wrapped.prototype.transform = function() {
                for (const k of ["s","n"]) {
                    const v=this.get(k);
                    if (v) this.set(k,v.split("").reverse().join(""));
                }
            };
            var config={signatureTimestamp:12345};
        }).call(this);"#;
        let prepared = Arc::new(player_script::Prepared::new(fixture.to_owned()).unwrap());
        assert_eq!(prepared.timestamp, 12345);
        assert_eq!(
            prepared.decode("abc".into(), "xyz".into()).await.unwrap(),
            ("cba".into(), "zyx".into())
        );
    }

    #[tokio::test]
    async fn repeat_command_toggles_and_persists_in_state() {
        let host = Host::new(
            Arc::new(|_, _| Box::pin(async { Ok(json!({})) })),
            std::env::temp_dir().join("jarvis-yt-repeat-test"),
        );
        let yt = Arc::new(Youtube::new(host));
        assert_eq!(yt.state.lock().unwrap().current()["repeat"], false);
        assert_eq!(yt.state.lock().unwrap().snapshot(true)["repeat"], false);

        assert_eq!(yt.command("repeat", &json!({"on": true})).await.unwrap(), json!(true));
        assert_eq!(yt.state.lock().unwrap().current()["repeat"], true);
        assert_eq!(yt.state.lock().unwrap().snapshot(false)["repeat"], true);

        // Pausing / halting playback must preserve repeat setting.
        let _ = yt.halt(false).await;
        assert_eq!(yt.state.lock().unwrap().current()["repeat"], true);

        // Omitting `on` toggles repeat off.
        assert_eq!(yt.command("repeat", &json!({})).await.unwrap(), json!(false));
        assert_eq!(yt.state.lock().unwrap().current()["repeat"], false);
    }

    #[tokio::test]
    async fn buffering_transition_keeps_playing_track_and_related() {
        let host = Host::new(
            Arc::new(|_, _| Box::pin(async { Ok(json!({})) })),
            std::env::temp_dir().join("jarvis-yt-buffering-test"),
        );
        let yt = Arc::new(Youtube::new(host));
        {
            let mut st = yt.state.lock().unwrap();
            st.phase = Phase::Playing;
            st.track = Track {
                id: "dQw4w9WgXcQ".into(),
                title: "Test Track".into(),
                author: "Tester".into(),
            };
            st.stream = Some(Stream {
                url: reqwest::Url::parse("https://rr1---sn-test.googlevideo.com/videoplayback")
                    .unwrap(),
                agent: "test",
                client: "TVHTML5",
                length: 1000,
                duration: 120.0,
                ready: Instant::now(),
                itag: 251,
                bitrate: 160_000,
                loudness_db: None,
                available_summary: String::new(),
            });
            st.related.push_back(Track {
                id: "jNQXAC9IVRw".into(),
                title: "Next Related".into(),
                author: "Someone".into(),
            });
        }

        let gen_after = yt.halt_transition(42.0).await;
        assert_eq!(gen_after, 1);

        let cur = yt.state.lock().unwrap().current();
        assert_eq!(cur["playing"], true);
        assert_eq!(cur["active"], true);
        assert_eq!(cur["paused"], false);

        let snap = yt.state.lock().unwrap().snapshot(true);
        assert_eq!(snap["playing"], true);
        assert_eq!(snap["paused"], false);
        assert_eq!(snap["loading"], true);
        assert_eq!(snap["pos"], 42.0);
        assert_eq!(snap["track"]["ID"], "dQw4w9WgXcQ");
        assert_eq!(snap["next"][0]["ID"], "jNQXAC9IVRw");
    }

    #[tokio::test]
    async fn pause_during_buffering_without_stream_stays_paused() {
        let host = Host::new(
            Arc::new(|_, _| Box::pin(async { Ok(json!({})) })),
            std::env::temp_dir().join("jarvis-yt-pause-buffer-test"),
        );
        let yt = Arc::new(Youtube::new(host));
        {
            let mut st = yt.state.lock().unwrap();
            st.phase = Phase::Buffering;
            st.track = Track {
                id: "dQw4w9WgXcQ".into(),
                title: "Test Track".into(),
                author: "Tester".into(),
            };
            st.pos = 15.0;
            st.stream = None;
        }

        let (was_active, _) = yt.halt(true).await;
        assert!(was_active);
        let cur = yt.state.lock().unwrap().current();
        assert_eq!(cur["paused"], true);
        assert_eq!(cur["active"], true);
        assert_eq!(cur["cur"]["ID"], "dQw4w9WgXcQ");
    }

    #[tokio::test]
    async fn saved_playlist_matching_shuffle_and_signed_out_guards() {
        let pls = vec![
            Playlist {
                id: "PL1".into(),
                title: "Lo-Fi Beats".into(),
                ..Default::default()
            },
            Playlist {
                id: "PL2".into(),
                title: "Музыка в машину".into(),
                ..Default::default()
            },
            Playlist {
                id: "PL3".into(),
                title: "Synthwave 2026".into(),
                ..Default::default()
            },
            Playlist {
                id: "PL4".into(),
                title: "Музыка".into(),
                ..Default::default()
            },
        ];
        assert_eq!(
            match_saved_playlist(&pls, "lo-fi beats").map(|p| p.id.as_str()),
            Some("PL1")
        );
        assert_eq!(
            match_saved_playlist(&pls, "lo fi").map(|p| p.id.as_str()),
            Some("PL1")
        );
        assert_eq!(
            match_saved_playlist(&pls, "в машину").map(|p| p.id.as_str()),
            Some("PL2")
        );
        assert_eq!(
            match_saved_playlist(&pls, "synth").map(|p| p.id.as_str()),
            Some("PL3")
        );
        assert_eq!(
            match_saved_playlist(&pls, "музыка").map(|p| p.id.as_str()),
            Some("PL4")
        );
        assert!(match_saved_playlist(&pls, "макробер музыка").is_none());
        assert!(match_saved_playlist(&pls, "джаз").is_none());

        let mut tracks: Vec<Track> = (0..10)
            .map(|i| Track {
                id: format!("id_{i}"),
                title: format!("Title {i}"),
                author: String::new(),
            })
            .collect();
        shuffle_tracks(&mut tracks);
        let mut ids: Vec<String> = tracks.iter().map(|t| t.id.clone()).collect();
        ids.sort();
        assert_eq!(
            ids,
            (0..10).map(|i| format!("id_{i}")).collect::<Vec<_>>()
        );

        let dir = std::env::temp_dir().join("jarvis-yt-lib-guard-test");
        let _ = std::fs::remove_dir_all(&dir);
        let host = Host::new(
            Arc::new(|method, _| {
                Box::pin(async move {
                    if method == "config.get" {
                        Ok(json!({"auth": {"refresh": "", "name": ""}}))
                    } else {
                        Ok(json!({}))
                    }
                })
            }),
            dir,
        );
        let yt = Arc::new(Youtube::new(host));
        let lib = yt.command("library", &json!({})).await.unwrap();
        assert_eq!(lib["signed_in"], false);

        let err = yt.command("play_liked", &json!({})).await.unwrap_err();
        assert!(err.contains("войдите"), "{err}");

        let bad_pl = yt
            .command("playlist_items", &json!({"id": "bad/id"}))
            .await
            .unwrap_err();
        assert!(bad_pl.contains("Неверный ID"), "{bad_pl}");
    }

    #[tokio::test]
    async fn preserves_known_titles_in_play_id_and_tracks_liked_ids_in_snapshot() {
        let dir = std::env::temp_dir().join("jarvis-yt-like-meta-test");
        let _ = std::fs::remove_dir_all(&dir);
        let host = Host::new(
            Arc::new(|method, _| {
                Box::pin(async move {
                    if method == "config.get" {
                        Ok(json!({"auth": {"refresh": "", "name": ""}}))
                    } else {
                        Ok(json!({}))
                    }
                })
            }),
            dir,
        );
        let yt = Arc::new(Youtube::new(host));
        {
            let mut cache = yt.library_cache.lock().await;
            cache.liked = Some((
                Instant::now(),
                vec![Track {
                    id: "s0lMgCAmlgY".into(),
                    title: "ЗОМБИ".into(),
                    author: "Джарахов".into(),
                }],
            ));
            let mut st = yt.state.lock().unwrap();
            st.liked_ids.insert("s0lMgCAmlgY".into());
            st.liked_loaded = true;
            st.phase = Phase::Playing;
            st.track = Track {
                id: "s0lMgCAmlgY".into(),
                title: "ЗОМБИ".into(),
                author: "Джарахов".into(),
            };
        }
        let known = yt.lookup_known_track("s0lMgCAmlgY").await.unwrap();
        assert_eq!(known.title, "ЗОМБИ");
        assert_eq!(known.author, "Джарахов");

        let snap = yt.state.lock().unwrap().snapshot(true);
        assert_eq!(snap["liked"], true);
        assert_eq!(snap["liked_ids"], json!(["s0lMgCAmlgY"]));

        // When recording progress with missing title while history has real title, real title survives.
        {
            let mut st = yt.state.lock().unwrap();
            st.pos = 12.0;
            yt.record_progress(&mut st, false);
            st.track = Track {
                id: "s0lMgCAmlgY".into(),
                title: "s0lMgCAmlgY".into(),
                author: String::new(),
            };
            st.pos = 25.0;
            yt.record_progress(&mut st, false);
            let saved = &st.history["s0lMgCAmlgY"];
            assert_eq!(saved.track.title, "ЗОМБИ");
            assert_eq!(saved.track.author, "Джарахов");
        }
    }

    #[tokio::test]
    async fn switching_tracks_clears_stale_related_while_transition_preserves_it() {
        let dir = std::env::temp_dir().join("jarvis-yt-related-clear-test");
        let _ = std::fs::remove_dir_all(&dir);
        let host = Host::new(Arc::new(|_, _| Box::pin(async { Ok(json!({})) })), dir);
        let yt = Arc::new(Youtube::new(host));
        {
            let mut st = yt.state.lock().unwrap();
            st.phase = Phase::Playing;
            st.track = Track {
                id: "music000001".into(),
                title: "Music".into(),
                author: "Artist".into(),
            };
            st.related.push_back(Track {
                id: "music000002".into(),
                title: "Next Music".into(),
                author: "Artist".into(),
            });
        }
        // Seek/resume transition keeps existing related recommendations intact.
        let _ = yt.halt_transition(10.0).await;
        assert_eq!(yt.state.lock().unwrap().related.len(), 1);

        // Switching to a new track via play_id/play/resume resets related before launching.
        let (_, generation) = yt.halt(false).await;
        {
            let mut st = yt.state.lock().unwrap();
            if st.generation == generation {
                st.related.clear();
            }
        }
        assert!(yt.state.lock().unwrap().related.is_empty());
    }

    #[test]
    fn retries_403_via_tvhtml5_without_infinite_loop() {
        // Byte-0 403 on ANDROID_VR must switch to TVHTML5 immediately.
        assert_eq!(
            should_retry_playback(false, false, false, 0, "ANDROID_VR", "YouTube не отдал звук (403 Forbidden)"),
            (true, true)
        );
        // Byte-0 403 on TVHTML5 retries at most once (invalidating player cache), then stops.
        assert_eq!(
            should_retry_playback(false, false, true, 0, "TVHTML5", "YouTube не отдал звук (403 Forbidden)"),
            (true, true)
        );
        assert_eq!(
            should_retry_playback(false, false, true, 1, "TVHTML5", "YouTube не отдал звук (403 Forbidden)"),
            (false, false)
        );
        // Mid-stream 403 resumes up to retries < 3 and switches ANDROID_VR -> TVHTML5.
        assert_eq!(
            should_retry_playback(true, false, false, 0, "ANDROID_VR", "403 Forbidden"),
            (true, true)
        );
        assert_eq!(
            should_retry_playback(true, false, true, 3, "TVHTML5", "403 Forbidden"),
            (false, false)
        );
    }
}

fn should_retry_playback(
    sent: bool,
    reused_stream: bool,
    force_tv: bool,
    retries: u8,
    client: &str,
    err: &str,
) -> (bool, bool) {
    let is_403 = err.contains("(403") || err.contains("403 Forbidden");
    let transient = is_403 || err.contains("оборвалось");
    if retries >= 3 || !transient {
        return (false, false);
    }
    if sent || reused_stream {
        return (true, force_tv || client == "ANDROID_VR");
    }
    if is_403 {
        if client == "ANDROID_VR" && !force_tv {
            return (true, true);
        }
        if client == "TVHTML5" && retries == 0 {
            return (true, true);
        }
    }
    (false, false)
}
