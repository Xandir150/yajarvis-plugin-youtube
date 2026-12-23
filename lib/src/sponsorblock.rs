//! SponsorBlock integration: privacy-preserving SHA-256 prefix lookup, live config, and skip/mute planning.
use jarvis_home_common::{Host, bytes};
use reqwest::{StatusCode, Url};
use ring::digest::{SHA256, digest};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

pub const DEFAULT_API_URL: &str = "https://sponsor.ajay.app";
const CACHE_TTL: Duration = Duration::from_secs(3600);
const CACHE_LIMIT: usize = 64;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_RESPONSE_BYTES: usize = 256 << 10;
const MERGE_GAP_SEC: f64 = 0.5;
const PREFIX_HEX_LEN: usize = 5;
const USER_AGENT: &str = "YaJarvis-YouTube-SponsorBlock/1.0";

/// Action configured by the user for a single SponsorBlock category.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum CategoryMode {
    #[default]
    Off,
    Mute,
    Skip,
}

impl CategoryMode {
    fn from_setting(value: Option<&Value>, allow_mute: bool) -> Self {
        let raw = value
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_lowercase();
        match raw.as_str() {
            "пропускать" | "skip" => Self::Skip,
            "приглушать" | "mute" if allow_mute => Self::Mute,
            _ => Self::Off,
        }
    }

    fn as_code(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Mute => "mute",
            Self::Skip => "skip",
        }
    }
}

/// Only categories applicable to audio-only playback on a smart speaker.
/// Excluded as non-applicable: `poi_highlight` (timeline jump), `chapter` (visual chapters),
/// `exclusive_access` (full-video visual label).
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub enabled: bool,
    pub api_url: String,
    pub min_duration: f64,
    pub sponsor: CategoryMode,
    pub selfpromo: CategoryMode,
    pub interaction: CategoryMode,
    pub music_offtopic: CategoryMode,
    pub intro: CategoryMode,
    pub outro: CategoryMode,
    pub preview: CategoryMode,
    pub hook: CategoryMode,
    pub filler: CategoryMode,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            api_url: DEFAULT_API_URL.into(),
            min_duration: 1.0,
            sponsor: CategoryMode::Skip,
            selfpromo: CategoryMode::Skip,
            interaction: CategoryMode::Off,
            music_offtopic: CategoryMode::Skip,
            intro: CategoryMode::Off,
            outro: CategoryMode::Off,
            preview: CategoryMode::Off,
            hook: CategoryMode::Off,
            filler: CategoryMode::Off,
        }
    }
}

impl Config {
    pub fn from_settings(settings: &Map<String, Value>) -> Self {
        let enabled = settings
            .get("sb_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let api_url = settings
            .get("sb_api_url")
            .and_then(Value::as_str)
            .and_then(normalize_api_url)
            .unwrap_or_else(|| {
                if let Some(raw) = settings.get("sb_api_url").and_then(Value::as_str)
                    && !raw.trim().is_empty()
                {
                    log::warn!("SponsorBlock: некорректный URL сервера «{raw}», использую {DEFAULT_API_URL}");
                }
                DEFAULT_API_URL.into()
            });
        let min_duration = settings
            .get("sb_min_duration")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 30.0))
            .unwrap_or(1.0);
        let cat = |key: &str, default: CategoryMode, allow_mute: bool| -> CategoryMode {
            if settings.contains_key(key) {
                CategoryMode::from_setting(settings.get(key), allow_mute)
            } else {
                default
            }
        };
        Self {
            enabled,
            api_url,
            min_duration,
            sponsor: cat("sb_cat_sponsor", CategoryMode::Skip, true),
            selfpromo: cat("sb_cat_selfpromo", CategoryMode::Skip, true),
            interaction: cat("sb_cat_interaction", CategoryMode::Off, true),
            music_offtopic: cat("sb_cat_music_offtopic", CategoryMode::Skip, false),
            intro: cat("sb_cat_intro", CategoryMode::Off, false),
            outro: cat("sb_cat_outro", CategoryMode::Off, false),
            preview: cat("sb_cat_preview", CategoryMode::Off, false),
            hook: cat("sb_cat_hook", CategoryMode::Off, false),
            filler: cat("sb_cat_filler", CategoryMode::Off, false),
        }
    }

    pub fn mode_for(&self, category: &str) -> CategoryMode {
        if !self.enabled {
            return CategoryMode::Off;
        }
        match category {
            "sponsor" => self.sponsor,
            "selfpromo" => self.selfpromo,
            "interaction" => self.interaction,
            "music_offtopic" => self.music_offtopic,
            "intro" => self.intro,
            "outro" => self.outro,
            "preview" => self.preview,
            "hook" => self.hook,
            "filler" => self.filler,
            _ => CategoryMode::Off,
        }
    }

    pub fn active_categories(&self) -> Vec<&'static str> {
        if !self.enabled {
            return Vec::new();
        }
        let all: [(&'static str, CategoryMode); 9] = [
            ("sponsor", self.sponsor),
            ("selfpromo", self.selfpromo),
            ("interaction", self.interaction),
            ("music_offtopic", self.music_offtopic),
            ("intro", self.intro),
            ("outro", self.outro),
            ("preview", self.preview),
            ("hook", self.hook),
            ("filler", self.filler),
        ];
        all.into_iter()
            .filter_map(|(name, mode)| (mode != CategoryMode::Off).then_some(name))
            .collect()
    }

    pub fn active_action_types(&self) -> Vec<&'static str> {
        if !self.enabled {
            return Vec::new();
        }
        let modes = [
            self.sponsor,
            self.selfpromo,
            self.interaction,
            self.music_offtopic,
            self.intro,
            self.outro,
            self.preview,
            self.hook,
            self.filler,
        ];
        // Запрашиваем оба типа: большинство сегментов в базе имеют actionType="skip",
        // а при режиме «Приглушать» мы локально заглушаем их звук.
        if modes.iter().any(|m| *m != CategoryMode::Off) {
            vec!["skip", "mute"]
        } else {
            Vec::new()
        }
    }

    fn cache_fingerprint(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            self.api_url,
            self.sponsor.as_code(),
            self.selfpromo.as_code(),
            self.interaction.as_code(),
            self.music_offtopic.as_code(),
            self.intro.as_code(),
            self.outro.as_code(),
            self.preview.as_code(),
            self.hook.as_code(),
            self.filler.as_code(),
        )
    }
}

pub fn normalize_api_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Some(DEFAULT_API_URL.into());
    }
    let url = Url::parse(trimmed).ok()?;
    if !matches!(url.scheme(), "https" | "http") {
        return None;
    }
    if url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    Some(url.as_str().trim_end_matches('/').to_string())
}

pub fn sha256_prefix(video_id: &str) -> String {
    let hash = digest(&SHA256, video_id.as_bytes());
    hex::encode(&hash.as_ref()[..3])[..PREFIX_HEX_LEN].to_string()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub uuid: String,
    pub category: String,
    pub action_type: String,
    pub start: f64,
    pub end: f64,
    pub votes: i64,
    pub locked: i64,
}

#[derive(Debug, PartialEq)]
pub enum Action {
    None,
    Mute,
    Skip { uuids: Vec<String>, to: f64 },
}

#[derive(Deserialize)]
struct ApiVideoEntry {
    #[serde(rename = "videoID", default)]
    video_id: String,
    #[serde(default)]
    segments: Vec<ApiSegment>,
}

#[derive(Deserialize)]
struct ApiSegment {
    #[serde(default)]
    segment: Vec<f64>,
    #[serde(rename = "UUID", default)]
    uuid: String,
    #[serde(default)]
    category: String,
    #[serde(rename = "actionType", default = "default_action")]
    action_type: String,
    #[serde(default)]
    locked: i64,
    #[serde(default)]
    votes: i64,
}

fn default_action() -> String {
    "skip".into()
}

pub fn parse_prefix_response(body: &[u8], target_video_id: &str) -> Result<Vec<Segment>, String> {
    let entries: Vec<ApiVideoEntry> =
        serde_json::from_slice(body).map_err(|_| "некорректный JSON от SponsorBlock".to_string())?;
    let mut segments = Vec::new();
    for entry in entries {
        if entry.video_id != target_video_id {
            continue;
        }
        for raw in entry.segments {
            if raw.segment.len() != 2 {
                continue;
            }
            let start = raw.segment[0];
            let end = raw.segment[1];
            if !start.is_finite() || !end.is_finite() || start < 0.0 || end <= start {
                continue;
            }
            if !matches!(raw.action_type.as_str(), "skip" | "mute") {
                continue;
            }
            if raw.votes < 0 && raw.locked == 0 {
                continue;
            }
            let uuid = if raw.uuid.is_empty() {
                format!("{}:{start:.2}-{end:.2}", raw.category)
            } else {
                raw.uuid
            };
            segments.push(Segment {
                uuid,
                category: raw.category,
                action_type: raw.action_type,
                start,
                end,
                votes: raw.votes,
                locked: raw.locked,
            });
        }
    }
    segments.sort_by(|a, b| a.start.total_cmp(&b.start));
    Ok(segments)
}

/// Evaluate which SponsorBlock action (if any) applies at playback timestamp `pos`.
/// - Respects live `config` (toggling off or changing categories applies immediately).
/// - Merges adjacent/overlapping `skip` intervals so multi-category ad blocks jump once.
/// - `skip` takes precedence over `mute`.
pub fn decide_action(
    pos: f64,
    duration: f64,
    segments: &[Segment],
    skipped: &HashSet<String>,
    config: &Config,
) -> Action {
    if !config.enabled || !pos.is_finite() || pos < 0.0 || segments.is_empty() {
        return Action::None;
    }

    // Fast path: avoid allocating skip_spans on frames outside any segment.
    if !segments.iter().any(|seg| pos >= seg.start && pos < seg.end) {
        return Action::None;
    }

    let mut skip_spans: Vec<(&Segment, f64)> = Vec::new();
    let mut mute_active = false;

    for seg in segments {
        let mode = config.mode_for(&seg.category);
        if mode == CategoryMode::Off {
            continue;
        }
        let end = if duration > 0.0 {
            seg.end.min(duration)
        } else {
            seg.end
        };
        if end <= seg.start || (end - seg.start) < config.min_duration {
            continue;
        }
        // Only apply action types matching what the user configured (API may return both skip & mute).
        let effective = match (mode, seg.action_type.as_str()) {
            (CategoryMode::Skip, "skip") => CategoryMode::Skip,
            (CategoryMode::Skip, "mute") => CategoryMode::Mute,
            (CategoryMode::Mute, "skip") | (CategoryMode::Mute, "mute") => CategoryMode::Mute,
            _ => CategoryMode::Off,
        };
        match effective {
            CategoryMode::Skip => {
                if !skipped.contains(&seg.uuid) {
                    skip_spans.push((seg, end));
                }
            }
            CategoryMode::Mute => {
                if pos >= seg.start && pos < end {
                    mute_active = true;
                }
            }
            CategoryMode::Off => {}
        }
    }

    // Check if `pos` falls inside any skip span; if so, merge chained/overlapping spans.
    let mut hit_idx = None;
    for (idx, (seg, end)) in skip_spans.iter().enumerate() {
        if pos >= seg.start && pos < *end {
            hit_idx = Some(idx);
            break;
        }
    }
    if let Some(start_idx) = hit_idx {
        let (_, mut max_end) = skip_spans[start_idx];
        let mut uuids = vec![skip_spans[start_idx].0.uuid.clone()];
        let mut changed = true;
        while changed {
            changed = false;
            for (seg, end) in &skip_spans {
                if !uuids.contains(&seg.uuid)
                    && seg.start <= max_end + MERGE_GAP_SEC
                    && *end > max_end
                {
                    max_end = *end;
                    uuids.push(seg.uuid.clone());
                    changed = true;
                } else if !uuids.contains(&seg.uuid)
                    && seg.start <= max_end + MERGE_GAP_SEC
                    && seg.start >= skip_spans[start_idx].0.start
                    && *end <= max_end
                {
                    uuids.push(seg.uuid.clone());
                }
            }
        }
        return Action::Skip { uuids, to: max_end };
    }

    if mute_active {
        Action::Mute
    } else {
        Action::None
    }
}

/// Shared live view of SponsorBlock settings and segments for the currently playing track.
/// Uses atomic fast-paths so 20 ms Opus frames do zero heap allocations outside active segments.
#[derive(Clone)]
pub struct TrackGuard {
    video_id: String,
    config: Arc<RwLock<Config>>,
    config_version: Arc<AtomicU64>,
    cached_version: u64,
    cached_config: Config,
    has_segments: Arc<AtomicBool>,
    segments: Arc<RwLock<Arc<[Segment]>>>,
    skipped: HashSet<String>,
    skipped_store: Arc<Mutex<(String, HashSet<String>)>>,
    /// Matches ajayyy/SponsorBlock (`seekingListener` recalculates from where the seek landed):
    /// once segments are available, only segments strictly containing this seek timestamp
    /// remain suppressed; segments starting at or after `seek_pos` are re-armed for auto-skip.
    pending_manual_seek: Option<f64>,
}

impl TrackGuard {
    pub fn action_at(&mut self, pos: f64, duration: f64) -> Action {
        if !self.has_segments.load(Ordering::Acquire) {
            return Action::None;
        }
        let version = self.config_version.load(Ordering::Acquire);
        if version != self.cached_version {
            if let Ok(cfg) = self.config.read() {
                self.cached_config = cfg.clone();
                self.cached_version = version;
            }
        }
        if !self.cached_config.enabled {
            return Action::None;
        }
        let segs = self.segments.read().unwrap().clone();
        if let Some(seek_pos) = self.pending_manual_seek.take() {
            self.skipped.clear();
            for seg in segs.iter() {
                let end = if duration > 0.0 { seg.end.min(duration) } else { seg.end };
                if seg.start < seek_pos && seek_pos < end {
                    self.skipped.insert(seg.uuid.clone());
                }
            }
            if let Ok(mut store) = self.skipped_store.lock()
                && store.0 == self.video_id
            {
                store.1 = self.skipped.clone();
            }
        }
        decide_action(pos, duration, &segs, &self.skipped, &self.cached_config)
    }

    pub fn mark_skipped(&mut self, uuids: &[String]) {
        for uuid in uuids {
            self.skipped.insert(uuid.clone());
        }
        if let Ok(mut store) = self.skipped_store.lock()
            && store.0 == self.video_id
        {
            for uuid in uuids {
                store.1.insert(uuid.clone());
            }
        }
    }
}

pub struct SponsorBlock {
    host: Arc<Host>,
    config: Arc<RwLock<Config>>,
    config_version: Arc<AtomicU64>,
    cache: Mutex<BTreeMap<String, (Instant, String, Arc<[Segment]>)>>,
    /// Remembers already-skipped segment UUIDs for the current video so seeking back lets the user watch them.
    skipped_store: Arc<Mutex<(String, HashSet<String>)>>,
}

impl SponsorBlock {
    pub fn new(host: Arc<Host>, config: Config) -> Self {
        Self {
            host,
            config: Arc::new(RwLock::new(config)),
            config_version: Arc::new(AtomicU64::new(1)),
            cache: Mutex::default(),
            skipped_store: Arc::new(Mutex::default()),
        }
    }

    pub fn configure(&self, settings: &Map<String, Value>) {
        let next = Config::from_settings(settings);
        if let Ok(mut guard) = self.config.write() {
            let url_changed = guard.api_url != next.api_url;
            *guard = next;
            self.config_version.fetch_add(1, Ordering::Release);
            if url_changed && let Ok(mut cache) = self.cache.lock() {
                cache.clear();
            }
        }
    }

    pub fn config(&self) -> Config {
        self.config.read().unwrap().clone()
    }

    /// Create a live guard for a track and optionally spawn a non-blocking background fetch.
    /// - `reset_skipped = false` on pause/resume keeps already-skipped segments watchable.
    /// - `manual_seek_pos = Some(pos)` matches ajayyy/SponsorBlock: only segments strictly
    ///   containing `pos` (`start < pos < end`) stay suppressed; seeking back before a segment
    ///   re-arms auto-skip for it.
    pub fn attach(
        self: &Arc<Self>,
        video_id: &str,
        reset_skipped: bool,
        manual_seek_pos: Option<f64>,
    ) -> (TrackGuard, Option<tokio::task::JoinHandle<()>>) {
        let initial_skipped = if let Ok(mut store) = self.skipped_store.lock() {
            if reset_skipped || store.0 != video_id {
                store.0 = video_id.to_string();
                store.1.clear();
            }
            store.1.clone()
        } else {
            HashSet::new()
        };
        let empty: Arc<[Segment]> = Arc::from([]);
        let segments = Arc::new(RwLock::new(empty));
        let has_segments = Arc::new(AtomicBool::new(false));
        let version = self.config_version.load(Ordering::Acquire);
        let cfg = self.config();
        let guard = TrackGuard {
            video_id: video_id.to_string(),
            config: self.config.clone(),
            config_version: self.config_version.clone(),
            cached_version: version,
            cached_config: cfg.clone(),
            has_segments: has_segments.clone(),
            segments: segments.clone(),
            skipped: initial_skipped,
            skipped_store: self.skipped_store.clone(),
            pending_manual_seek: manual_seek_pos.filter(|p| p.is_finite() && *p >= 0.0),
        };
        if !cfg.enabled || !crate::remote::valid_id(video_id) || cfg.active_categories().is_empty() {
            return (guard, None);
        }
        let fp = cfg.cache_fingerprint();
        if let Ok(cache) = self.cache.lock()
            && let Some((at, cached_fp, cached_segs)) = cache.get(video_id)
            && at.elapsed() < CACHE_TTL
            && cached_fp == &fp
        {
            let non_empty = !cached_segs.is_empty();
            *segments.write().unwrap() = cached_segs.clone();
            has_segments.store(non_empty, Ordering::Release);
            return (guard, None);
        }
        let service = self.clone();
        let vid = video_id.to_string();
        let handle = tokio::spawn(async move {
            match service.fetch_segments(&vid, &cfg).await {
                Ok(found) => {
                    let count = found.len();
                    let shared: Arc<[Segment]> = Arc::from(found);
                    if count > 0 {
                        log::info!("SponsorBlock: загружено {count} сегм. для {vid}");
                    }
                    *segments.write().unwrap() = shared.clone();
                    has_segments.store(count > 0, Ordering::Release);
                    if let Ok(mut cache) = service.cache.lock() {
                        if cache.len() >= CACHE_LIMIT
                            && let Some(oldest) = cache
                                .iter()
                                .min_by_key(|(_, (at, _, _))| *at)
                                .map(|(k, _)| k.clone())
                        {
                            cache.remove(&oldest);
                        }
                        cache.insert(vid, (Instant::now(), fp, shared));
                    }
                }
                Err(err) => {
                    log::warn!("SponsorBlock: {err}");
                }
            }
        });
        (guard, Some(handle))
    }

    async fn fetch_segments(&self, video_id: &str, cfg: &Config) -> Result<Vec<Segment>, String> {
        let categories = cfg.active_categories();
        let actions = cfg.active_action_types();
        if categories.is_empty() || actions.is_empty() {
            return Ok(Vec::new());
        }
        let prefix = sha256_prefix(video_id);
        let cats_json = serde_json::to_string(&categories).map_err(|e| e.to_string())?;
        let acts_json = serde_json::to_string(&actions).map_err(|e| e.to_string())?;
        let mut url = Url::parse(&format!("{}/api/skipSegments/{prefix}", cfg.api_url))
            .map_err(|_| "неверный URL SponsorBlock".to_string())?;
        url.query_pairs_mut()
            .append_pair("service", "YouTube")
            .append_pair("categories", &cats_json)
            .append_pair("actionTypes", &acts_json);

        // Reuse the core-routed HTTP client so requests share the connection pool and respect VPN settings.
        let client = self.host.client().await?;
        let response = client
            .get(url)
            .header(reqwest::header::USER_AGENT, USER_AGENT)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| format!("запрос не выполнен: {e}"))?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(Vec::new());
        }
        if !response.status().is_success() {
            return Err(format!("сервер вернул HTTP {}", response.status().as_u16()));
        }
        let body = bytes(response, MAX_RESPONSE_BYTES).await?;
        parse_prefix_response(&body, video_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn api_url_validation_rejects_credentials_and_queries() {
        assert_eq!(normalize_api_url("https://sponsor.ajay.app/"), Some("https://sponsor.ajay.app".into()));
        assert_eq!(normalize_api_url("http://192.168.1.10:8080/sb/"), Some("http://192.168.1.10:8080/sb".into()));
        assert_eq!(normalize_api_url(""), Some(DEFAULT_API_URL.into()));
        assert_eq!(normalize_api_url("ftp://sponsor.ajay.app"), None);
        assert_eq!(normalize_api_url("https://user:pass@sponsor.ajay.app"), None);
        assert_eq!(normalize_api_url("https://sponsor.ajay.app?x=1"), None);
        assert_eq!(normalize_api_url("not a url"), None);
    }

    #[test]
    fn sha256_prefix_matches_sponsorblock_spec() {
        assert_eq!(sha256_prefix("dQw4w9WgXcQ"), "5f6b0");
    }

    #[test]
    fn parse_filters_invalid_other_videos_and_downvoted() {
        let body = serde_json::to_vec(&json!([
            {
                "videoID": "OTHERVIDEO1",
                "segments": [{
                    "UUID": "other",
                    "category": "sponsor",
                    "actionType": "skip",
                    "segment": [10.0, 30.0],
                    "votes": 5,
                    "locked": 1
                }]
            },
            {
                "videoID": "dQw4w9WgXcQ",
                "segments": [
                    {"UUID": "good", "category": "sponsor", "actionType": "skip", "segment": [20.0, 40.0], "votes": 0, "locked": 0},
                    {"UUID": "bad-votes", "category": "sponsor", "actionType": "skip", "segment": [50.0, 60.0], "votes": -2, "locked": 0},
                    {"UUID": "locked-neg", "category": "intro", "actionType": "skip", "segment": [0.0, 5.0], "votes": -1, "locked": 1},
                    {"UUID": "full-label", "category": "exclusive_access", "actionType": "full", "segment": [0.0, 0.0], "votes": 1, "locked": 0},
                    {"UUID": "poi", "category": "poi_highlight", "actionType": "poi", "segment": [15.0, 15.0], "votes": 1, "locked": 0},
                    {"UUID": "chapter", "category": "chapter", "actionType": "chapter", "segment": [0.0, 100.0], "votes": 1, "locked": 0},
                    {"UUID": "backwards", "category": "sponsor", "actionType": "skip", "segment": [30.0, 20.0], "votes": 1, "locked": 0},
                    {"UUID": "mute-ok", "category": "selfpromo", "actionType": "mute", "segment": [70.0, 80.0], "votes": 1, "locked": 0}
                ]
            }
        ])).unwrap();
        let segs = parse_prefix_response(&body, "dQw4w9WgXcQ").unwrap();
        let ids: Vec<&str> = segs.iter().map(|s| s.uuid.as_str()).collect();
        assert_eq!(ids, vec!["locked-neg", "good", "mute-ok"]);
    }

    #[test]
    fn merges_overlapping_skip_segments_and_prevents_repeat_skip() {
        let cfg = Config {
            intro: CategoryMode::Skip,
            ..Config::default()
        };
        let segs = vec![
            Segment { uuid: "a".into(), category: "sponsor".into(), action_type: "skip".into(), start: 10.0, end: 25.0, votes: 1, locked: 0 },
            Segment { uuid: "b".into(), category: "selfpromo".into(), action_type: "skip".into(), start: 25.3, end: 40.0, votes: 1, locked: 0 },
            Segment { uuid: "c".into(), category: "sponsor".into(), action_type: "skip".into(), start: 50.0, end: 50.4, votes: 1, locked: 0 },
        ];
        assert_eq!(decide_action(5.0, 120.0, &segs, &HashSet::new(), &cfg), Action::None);
        assert_eq!(
            decide_action(12.0, 120.0, &segs, &HashSet::new(), &cfg),
            Action::Skip { uuids: vec!["a".into(), "b".into()], to: 40.0 }
        );
        // Tiny segment < min_duration (1.0s) is ignored.
        assert_eq!(decide_action(50.1, 120.0, &segs, &HashSet::new(), &cfg), Action::None);

        let mut skipped = HashSet::new();
        skipped.insert("a".into());
        skipped.insert("b".into());
        assert_eq!(decide_action(12.0, 120.0, &segs, &skipped, &cfg), Action::None);
    }

    #[test]
    fn mute_mode_and_disable_switch_work_immediately() {
        let mut cfg = Config {
            sponsor: CategoryMode::Mute,
            ..Config::default()
        };
        let segs = vec![
            Segment { uuid: "s1".into(), category: "sponsor".into(), action_type: "skip".into(), start: 10.0, end: 20.0, votes: 1, locked: 0 },
        ];
        assert_eq!(decide_action(12.0, 120.0, &segs, &HashSet::new(), &cfg), Action::Mute);
        assert_eq!(decide_action(20.0, 120.0, &segs, &HashSet::new(), &cfg), Action::None);
        cfg.enabled = false;
        assert_eq!(decide_action(12.0, 120.0, &segs, &HashSet::new(), &cfg), Action::None);
    }

    #[test]
    fn mute_only_config_still_fetches_skip_segments_to_mute_locally() {
        let cfg = Config {
            sponsor: CategoryMode::Mute,
            selfpromo: CategoryMode::Off,
            music_offtopic: CategoryMode::Off,
            ..Config::default()
        };
        assert_eq!(cfg.active_categories(), vec!["sponsor"]);
        assert_eq!(cfg.active_action_types(), vec!["skip", "mute"]);
    }

    #[test]
    fn skipped_segments_persist_across_seeks_and_reset_on_replay_or_new_track() {
        let host = Arc::new(Host::new(
            Arc::new(|_, _| Box::pin(async { Ok(Value::Null) })),
            std::env::temp_dir(),
        ));
        let sb = Arc::new(SponsorBlock::new(host, Config::default()));
        let segs: Arc<[Segment]> = Arc::from(vec![Segment {
            uuid: "ad-1".into(),
            category: "sponsor".into(),
            action_type: "skip".into(),
            start: 100.0,
            end: 150.0,
            votes: 5,
            locked: 0,
        }]);
        sb.cache.lock().unwrap().insert(
            "dQw4w9WgXcQ".into(),
            (Instant::now(), sb.config().cache_fingerprint(), segs.clone()),
        );
        sb.cache.lock().unwrap().insert(
            "SEgk9DWN0z8".into(),
            (Instant::now(), sb.config().cache_fingerprint(), segs),
        );

        // First play skips the segment.
        let (mut g1, _) = sb.attach("dQw4w9WgXcQ", true, None);
        let Action::Skip { uuids, to } = g1.action_at(102.0, 300.0) else {
            panic!("expected skip on first play");
        };
        assert_eq!(uuids, vec!["ad-1"]);
        assert_eq!(to, 150.0);
        g1.mark_skipped(&uuids);

        // Manual seek strictly inside the same segment plays through (no repeat skip).
        let (mut g2, _) = sb.attach("dQw4w9WgXcQ", false, Some(125.0));
        assert_eq!(g2.action_at(125.0, 300.0), Action::None);
        assert_eq!(g2.action_at(140.0, 300.0), Action::None);

        // Resume inside that segment without seeking keeps it watchable.
        let (mut g2_resume, _) = sb.attach("dQw4w9WgXcQ", false, None);
        assert_eq!(g2_resume.action_at(130.0, 300.0), Action::None);

        // Manual seek back BEFORE the same segment re-arms auto-skip (exact browser behavior).
        let (mut g2_before, _) = sb.attach("dQw4w9WgXcQ", false, Some(95.0));
        assert_eq!(g2_before.action_at(95.0, 300.0), Action::None);
        assert!(matches!(g2_before.action_at(100.0, 300.0), Action::Skip { .. }));

        // Manual seek to exact segment start (100.0) also auto-skips.
        let (mut g2_edge, _) = sb.attach("dQw4w9WgXcQ", false, Some(100.0));
        assert!(matches!(g2_edge.action_at(100.0, 300.0), Action::Skip { .. }));

        // Seeking into the segment again after re-skip lets the user watch it again.
        let (mut g2_rewatch, _) = sb.attach("dQw4w9WgXcQ", false, Some(100.5));
        assert_eq!(g2_rewatch.action_at(100.5, 300.0), Action::None);

        // Replay / fresh play (reset_skipped = true) skips again.
        let (mut g3, _) = sb.attach("dQw4w9WgXcQ", true, None);
        assert!(matches!(g3.action_at(102.0, 300.0), Action::Skip { .. }));

        // Switching to a different video clears skipped segments even if reset_skipped = false.
        let (mut g4, _) = sb.attach("SEgk9DWN0z8", false, None);
        assert!(matches!(g4.action_at(102.0, 300.0), Action::Skip { .. }));

        // Browser-style manual seek right after start (even for a never-skipped segment) plays through.
        let (mut g5, _) = sb.attach("SEgk9DWN0z8", true, Some(100.001));
        assert_eq!(g5.action_at(100.001, 300.0), Action::None);
        assert_eq!(g5.action_at(120.0, 300.0), Action::None);

        // Manual seek right BEFORE segment start still auto-skips upon entering it.
        let (mut g6, _) = sb.attach("SEgk9DWN0z8", false, Some(99.5));
        assert_eq!(g6.action_at(99.5, 300.0), Action::None);
        assert!(matches!(g6.action_at(100.0, 300.0), Action::Skip { .. }));

        // Manual seek to exact start (0.0) of a start-of-video segment still auto-skips.
        let start_segs: Arc<[Segment]> = Arc::from(vec![Segment {
            uuid: "intro-0".into(),
            category: "intro".into(),
            action_type: "skip".into(),
            start: 0.0,
            end: 15.0,
            votes: 3,
            locked: 0,
        }]);
        sb.config.write().unwrap().intro = CategoryMode::Skip;
        sb.config_version.fetch_add(1, Ordering::Release);
        sb.cache.lock().unwrap().insert(
            "INTROVID001".into(),
            (Instant::now(), sb.config().cache_fingerprint(), start_segs),
        );
        let (mut g7, _) = sb.attach("INTROVID001", true, None);
        assert!(matches!(g7.action_at(0.0, 300.0), Action::Skip { .. }));
    }

    #[test]
    fn settings_parser_respects_defaults_and_russian_labels() {
        assert!(!Config::from_settings(&Map::new()).enabled); // включает сам пользователь
        let mut map = Map::new();
        map.insert("sb_enabled".into(), json!(true));
        map.insert("sb_cat_sponsor".into(), json!("Приглушать"));
        map.insert("sb_cat_music_offtopic".into(), json!("Приглушать")); // mute disallowed -> Off
        map.insert("sb_cat_filler".into(), json!("Пропускать"));
        map.insert("sb_min_duration".into(), json!(2.5));
        let cfg = Config::from_settings(&map);
        assert_eq!(cfg.sponsor, CategoryMode::Mute);
        assert_eq!(cfg.selfpromo, CategoryMode::Skip); // default preserved
        assert_eq!(cfg.music_offtopic, CategoryMode::Off);
        assert_eq!(cfg.filler, CategoryMode::Skip);
        assert!((cfg.min_duration - 2.5).abs() < 1e-6);
    }
}
