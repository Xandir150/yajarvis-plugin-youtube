use crate::player_script::{Prepared, Scripts};
use base64::{Engine, engine::general_purpose::STANDARD};
use jarvis_home_common::{Host, json as response_json};
use reqwest::{Client, Url, header::HeaderMap};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub const WEB_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/132.0 Safari/537.36";
pub const WEB_VERSION: &str = "2.20261112.01.00";
pub const TV_AGENT: &str = "Mozilla/5.0 (SMART-TV; Linux; Tizen 2.4.0) AppleWebKit/538.1 (KHTML, like Gecko) Version/2.4.0 TV Safari/538.1";
const TV_VERSION: &str = "4.20240101";
const TV_BROWSE_VERSION: &str = "7.20260114.12.00";
const WEB_REMIX_VERSION: &str = "1.20260114.01.00";
const VR_VERSION: &str = "1.65.10";
const VR_AGENT: &str = "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    #[serde(rename = "ID", alias = "id", default)]
    pub id: String,
    #[serde(rename = "Title", alias = "title", default)]
    pub title: String,
    #[serde(rename = "Author", alias = "author", default)]
    pub author: String,
}
impl Track {
    pub fn from_id(id: String) -> Self {
        Self {
            id,
            ..Default::default()
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Playlist {
    #[serde(rename = "ID", alias = "id", default)]
    pub id: String,
    #[serde(rename = "Title", alias = "title", default)]
    pub title: String,
    #[serde(
        rename = "Count",
        alias = "count",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub count: String,
    #[serde(
        rename = "Thumb",
        alias = "thumb",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub thumb: String,
}
fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchItem {
    pub kind: String,
    #[serde(rename = "ID", alias = "id", default)]
    pub id: String,
    #[serde(rename = "Title", alias = "title", default)]
    pub title: String,
    #[serde(rename = "Author", alias = "author", default)]
    pub author: String,
    #[serde(
        rename = "Duration",
        alias = "duration",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub duration: String,
    #[serde(
        rename = "Views",
        alias = "views",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub views: String,
    #[serde(
        rename = "Published",
        alias = "published",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub published: String,
    #[serde(
        rename = "Count",
        alias = "count",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub count: String,
    #[serde(
        rename = "Thumb",
        alias = "thumb",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub thumb: String,
    #[serde(
        rename = "Description",
        alias = "description",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub description: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_short: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchChip {
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub params: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub continuation: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub selected: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchCorrection {
    pub kind: String,
    pub query: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub original: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchPage {
    pub items: Vec<SearchItem>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub continuation: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chips: Vec<SearchChip>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correction: Option<SearchCorrection>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub blurred: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchFilter {
    pub kind: String,
    pub sort: String,
    pub date: String,
    pub duration: String,
    pub live: bool,
    pub hd: bool,
    pub subtitles: bool,
    pub raw_params: String,
    pub continuation: String,
}

pub(crate) fn encode_search_params(f: &SearchFilter) -> Option<String> {
    let raw = f.raw_params.trim();
    if !raw.is_empty() {
        return Some(raw.to_string());
    }

    let mut buf = Vec::new();
    let sort_code = match f.sort.as_str() {
        "rating" => Some(1u8),
        "date" => Some(2u8),
        "views" => Some(3u8),
        _ => None,
    };
    if let Some(code) = sort_code {
        buf.push(0x08);
        buf.push(code);
    }

    let mut sub = Vec::new();
    if let Some(date_code) = match f.date.as_str() {
        "hour" => Some(1u8),
        "today" => Some(2u8),
        "week" => Some(3u8),
        "month" => Some(4u8),
        "year" => Some(5u8),
        _ => None,
    } {
        sub.push(0x08);
        sub.push(date_code);
    }
    if let Some(type_code) = match f.kind.as_str() {
        "video" => Some(1u8),
        "playlist" => Some(3u8),
        "shorts" => Some(9u8),
        _ => None,
    } {
        sub.push(0x10);
        sub.push(type_code);
    }
    if f.kind != "playlist" {
        if let Some(dur_code) = match f.duration.as_str() {
            "short" => Some(1u8),
            "long" => Some(2u8),
            "medium" => Some(3u8),
            _ => None,
        } {
            sub.push(0x18);
            sub.push(dur_code);
        }
        if f.hd {
            sub.push(0x20);
            sub.push(1u8);
        }
        if f.subtitles {
            sub.push(0x28);
            sub.push(1u8);
        }
        if f.live {
            sub.push(0x40);
            sub.push(1u8);
        }
    }

    if !sub.is_empty() {
        buf.push(0x12);
        buf.push(sub.len() as u8);
        buf.extend_from_slice(&sub);
    }
    if buf.is_empty() {
        None
    } else {
        Some(STANDARD.encode(&buf))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountProfile {
    pub name: String,
    pub handle: String,
    pub email: String,
}

impl AccountProfile {
    pub fn is_empty(&self) -> bool {
        self.name.is_empty() && self.handle.is_empty() && self.email.is_empty()
    }

    pub fn merge_missing(&mut self, other: AccountProfile) {
        if self.name.is_empty() {
            self.name = other.name;
        }
        if self.handle.is_empty() {
            self.handle = other.handle;
        }
        if self.email.is_empty() {
            self.email = other.email;
        }
        self.normalize();
    }

    pub fn normalize(&mut self) {
        self.name = self.name.trim().to_string();
        self.handle = self.handle.trim().to_string();
        self.email = self.email.trim().to_string();
        if self.handle.contains('@') && !self.handle.starts_with('@') {
            if self.email.is_empty() {
                self.email = std::mem::take(&mut self.handle);
            } else {
                self.handle.clear();
            }
        }
        if self.email.starts_with('@') {
            if self.handle.is_empty() {
                self.handle = std::mem::take(&mut self.email);
            } else {
                self.email.clear();
            }
        }
    }
}

#[derive(Clone)]
pub struct Stream {
    pub url: Url,
    pub agent: &'static str,
    pub client: &'static str,
    pub length: u64,
    pub duration: f64,
    pub ready: Instant,
    pub itag: u64,
    pub bitrate: u64,
    pub loudness_db: Option<f32>,
    pub available_summary: String,
}

fn is_studio_audio_candidate(query_lower: &str, track: &Track) -> bool {
    let title = track.title.to_lowercase();
    let author = track.author.to_lowercase();
    let live_asked = ["live", "concert", "концерт", "cover", "кавер", "remix", "ремикс", "bass boosted", "slowed", "8d"]
        .iter()
        .any(|k| query_lower.contains(k));
    if !live_asked
        && ["live", "концерт", "cover", "кавер", "remix", "ремикс", "bass boosted", "slowed", "8d audio"]
            .iter()
            .any(|k| title.contains(k))
    {
        return false;
    }
    let studio = author.trim().ends_with("- topic")
        || title.contains("official audio")
        || title.contains("официальное аудио")
        || title.contains("(audio)")
        || author.contains("vevo");
    if !studio {
        return false;
    }
    let haystack = format!("{title} {author}");
    let mut has_long_word = false;
    let mut matched = false;
    for w in query_lower.split(|c: char| !c.is_alphanumeric()) {
        if w.chars().count() >= 3 {
            has_long_word = true;
            if haystack.contains(w) {
                matched = true;
                break;
            }
        }
    }
    matched || !has_long_word
}

fn promote_studio_audio(query: &str, tracks: &mut [Track]) {
    if tracks.len() < 2 {
        return;
    }
    let ql = query.trim().to_lowercase();
    if is_studio_audio_candidate(&ql, &tracks[0]) {
        return;
    }
    let limit = tracks.len().min(6);
    if let Some(idx) = (1..limit).find(|&i| is_studio_audio_candidate(&ql, &tracks[i])) {
        tracks[..=idx].rotate_right(1);
    }
}
pub struct Remote {
    host: Arc<Host>,
    scripts: Scripts,
    visitor: Mutex<Option<(Instant, String)>>,
}
impl Remote {
    pub fn new(host: Arc<Host>) -> Self {
        let scripts = Scripts::with_cache(host.data.join("player-cache.json.gz"));
        Self {
            host,
            scripts,
            visitor: Default::default(),
        }
    }
    pub fn invalidate_player_cache(&self) {
        self.scripts.invalidate();
    }
    pub async fn warm(&self) -> Result<(), String> {
        self.scripts
            .get(&self.host.client().await?)
            .await
            .map(|_| ())
    }
    pub async fn warm_background(&self) {
        if let Ok(client) = self.host.client().await {
            self.scripts.warm_background(client);
        }
    }
    pub async fn evict_idle(&self, idle: Duration) {
        self.scripts.evict_if_idle(idle).await;
    }
    pub async fn search(&self, query: &str, headers: HeaderMap) -> Result<Vec<Track>, String> {
        let bearer = has_bearer(&headers);
        let web_headers = if bearer { HeaderMap::new() } else { headers.clone() };
        let mut body = json!({"context":{"client":web()},"query":query});
        let client = self.host.client().await?;
        for filter in [false, true] {
            if filter {
                body["params"] = "EgIQAQ==".into();
            }
            let data = post(&client, "search", WEB_AGENT, &body, web_headers.clone()).await?;
            self.note_visitor(&data);
            let section = &data["contents"]["twoColumnSearchResultsRenderer"]["primaryContents"]["sectionListRenderer"]
                ["contents"];
            let mut result = vec![];
            organic(section, &mut result, &mut HashSet::new(), 0);
            if !result.is_empty() {
                promote_studio_audio(query, &mut result);
                return Ok(result);
            }
        }
        if bearer
            && let Ok(data) = self.post_client("search", json!({"query": query}), headers).await
        {
            self.note_visitor(&data);
            let mut result = vec![];
            organic(&data["contents"], &mut result, &mut HashSet::new(), 0);
            if !result.is_empty() {
                promote_studio_audio(query, &mut result);
                return Ok(result);
            }
        }
        let music = self.search_music(query).await?;
        if !music.is_empty() {
            return Ok(music);
        }
        let visitor = self.cached_visitor().unwrap_or_default();
        let vr_body = json!({"context":{"client":vr_client(&visitor)},"query":query});
        if let Ok(data) = post(&client, "search", VR_AGENT, &vr_body, HeaderMap::new()).await {
            self.note_visitor(&data);
            let mut result = vec![];
            organic(&data["contents"], &mut result, &mut HashSet::new(), 0);
            if !result.is_empty() {
                promote_studio_audio(query, &mut result);
                return Ok(result);
            }
        }
        Ok(vec![])
    }

    /// Общий поиск YouTube Music: треки и клипы без обзоров и геймплея.
    pub async fn search_music(&self, query: &str) -> Result<Vec<Track>, String> {
        let client = self.host.client().await?;
        for params in [None, Some("EgWKAQIQAWoKEAkQChAFEAMQBA==")] {
            let mut ytm_body = json!({"context":{"client":web_remix()},"query":query});
            if let Some(p) = params {
                ytm_body["params"] = p.into();
            }
            if let Ok(data) = post_music(&client, "search", &ytm_body, HeaderMap::new()).await {
                let mut result = vec![];
                organic(&data["contents"], &mut result, &mut HashSet::new(), 0);
                if !result.is_empty() {
                    promote_studio_audio(query, &mut result);
                    return Ok(result);
                }
            }
        }
        Ok(vec![])
    }

    pub async fn suggest(&self, query: &str) -> Result<Vec<String>, String> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let client = self.host.client().await?;
        let response = client
            .get("https://suggestqueries-clients6.youtube.com/complete/search")
            .query(&[
                ("client", "youtube"),
                ("ds", "yt"),
                ("hl", "ru"),
                ("gl", "RU"),
                ("q", trimmed),
            ])
            .header("User-Agent", WEB_AGENT)
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .map_err(|_| "Нет соединения с YouTube")?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|_| format!("YouTube suggest ответил {status}"))?;
        Ok(parse_youtube_suggestions(&body))
    }

    // Keep both pages on the Songs endpoint. A generic video search can
    // also return interviews, clips and podcasts for the very same artist.
    pub async fn search_songs(&self, query: &str, continuation: &str) -> Result<SearchPage, String> {
        let client = self.host.client().await?;
        let mut body = json!({"context": {"client": web_remix()}});
        if continuation.is_empty() {
            body["query"] = query.into();
            body["params"] = "EgWKAQIIAWoKEAkQChAFEAMQBA==".into();
        } else {
            body["continuation"] = continuation.into();
        }
        let data = post_music(&client, "search", &body, HeaderMap::new()).await?;
        Ok(parse_song_page(&data))
    }

    pub async fn search_filtered(
        &self,
        query: &str,
        filter: &SearchFilter,
        headers: HeaderMap,
    ) -> Result<SearchPage, String> {
        let bearer = has_bearer(&headers);
        let web_headers = if bearer { HeaderMap::new() } else { headers.clone() };
        let client = self.host.client().await?;

        let cont = filter.continuation.trim();
        if !cont.is_empty() {
            let body = json!({"context": {"client": web()}, "continuation": cont});
            let data = post(&client, "search", WEB_AGENT, &body, web_headers).await?;
            self.note_visitor(&data);
            return Ok(parse_search_page(&data, &filter.kind));
        }

        let params = encode_search_params(filter);
        let mut body = json!({"context":{"client":web()},"query":query});
        if let Some(ref p) = params {
            body["params"] = p.clone().into();
        }
        let data = post(&client, "search", WEB_AGENT, &body, web_headers.clone()).await?;
        self.note_visitor(&data);
        let mut page = parse_search_page(&data, &filter.kind);

        let has_video = page.items.iter().any(|item| item.kind == "video");
        let need_fallback = if filter.kind == "playlist" {
            page.items.is_empty() && filter.raw_params.trim().is_empty()
        } else {
            !has_video && filter.raw_params.trim().is_empty()
        };
        if !need_fallback {
            return Ok(page);
        }

        let saved_playlists = std::mem::take(&mut page.items);
        let mut fallback_items = Vec::new();
        let mut fallback_cont = String::new();

        if bearer {
            for use_params in [true, false] {
                if !use_params && params.is_none() {
                    continue;
                }
                let mut tv_body = json!({"query": query});
                if use_params && let Some(ref p) = params {
                    tv_body["params"] = p.clone().into();
                }
                if let Ok(tv_data) = self.post_client("search", tv_body, headers.clone()).await {
                    self.note_visitor(&tv_data);
                    let tv_page = parse_search_page(&tv_data, &filter.kind);
                    let tv_ok = if filter.kind == "playlist" {
                        !tv_page.items.is_empty()
                    } else {
                        tv_page.items.iter().any(|i| i.kind == "video")
                    };
                    if tv_ok || (fallback_items.is_empty() && !tv_page.items.is_empty()) {
                        fallback_items = tv_page.items;
                        fallback_cont = tv_page.continuation;
                    }
                    if tv_ok {
                        break;
                    }
                }
            }
        }

        let still_missing_video = if filter.kind == "playlist" {
            fallback_items.is_empty()
        } else {
            !fallback_items.iter().any(|i| i.kind == "video")
        };
        if still_missing_video && !filter.live {
            let ytm_params_list: &[Option<&str>] = if filter.kind == "playlist" {
                &[None]
            } else if filter.kind == "shorts" {
                &[None]
            } else {
                // YTM Videos tab ("EgWKAQIQAWoKEAkQChAFEAMQBA==") yields exact YouTube videos even for age-gated queries.
                &[Some("EgWKAQIQAWoKEAkQChAFEAMQBA=="), None]
            };
            for ytm_params in ytm_params_list {
                let mut ytm_body = json!({"context":{"client":web_remix()},"query":query});
                if let Some(p) = ytm_params {
                    ytm_body["params"] = (*p).into();
                }
                if let Ok(ytm_data) = post_music(&client, "search", &ytm_body, HeaderMap::new()).await {
                    let ytm_page = parse_search_page(&ytm_data, &filter.kind);
                    let ytm_ok = if filter.kind == "playlist" {
                        !ytm_page.items.is_empty()
                    } else {
                        ytm_page.items.iter().any(|i| i.kind == "video")
                    };
                    if ytm_ok {
                        fallback_items = ytm_page.items;
                        break;
                    }
                }
            }
            let still_missing = if filter.kind == "playlist" {
                fallback_items.is_empty()
            } else {
                !fallback_items.iter().any(|i| i.kind == "video")
            };
            if still_missing && filter.kind != "playlist" {
                let visitor = self.cached_visitor().unwrap_or_default();
                let vr_body = json!({"context":{"client":vr_client(&visitor)},"query":query});
                if let Ok(vr_data) = post(&client, "search", VR_AGENT, &vr_body, HeaderMap::new()).await {
                    self.note_visitor(&vr_data);
                    let vr_page = parse_search_page(&vr_data, &filter.kind);
                    if !vr_page.items.is_empty() {
                        fallback_items = vr_page.items;
                    }
                }
            }
        }

        if !fallback_items.is_empty() {
            let mut merged = fallback_items;
            let mut seen: HashSet<String> = merged
                .iter()
                .map(|i| format!("{}:{}", i.kind, i.id))
                .collect();
            for item in saved_playlists {
                if seen.insert(format!("{}:{}", item.kind, item.id)) {
                    merged.push(item);
                }
            }
            page.items = merged;
            if !fallback_cont.is_empty() {
                page.continuation = fallback_cont;
            }
        } else {
            page.items = saved_playlists;
        }
        Ok(page)
    }

    pub async fn oembed(&self, id: &str) -> Result<Track, String> {
        if !valid_id(id) {
            return Err("Неверный ID видео YouTube".into());
        }
        let client = self.host.client().await?;
        let url = format!(
            "https://www.youtube.com/oembed?url=https://www.youtube.com/watch?v={id}&format=json"
        );
        let response = client
            .get(url)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map_err(|_| "Нет соединения с YouTube")?;
        if !response.status().is_success() {
            return Err(format!("YouTube oEmbed ответил {}", response.status().as_u16()));
        }
        let data = response_json(response).await?;
        Ok(Track {
            id: id.into(),
            title: text_label(&data["title"]).trim().to_string(),
            author: text_label(&data["author_name"]).trim().to_string(),
        })
    }

    pub async fn set_like(&self, id: &str, liked: bool, headers: HeaderMap) -> Result<(), String> {
        let rating = if liked { "like" } else { "none" };
        self.set_rating(id, rating, headers).await
    }

    pub async fn set_rating(&self, id: &str, rating: &str, headers: HeaderMap) -> Result<(), String> {
        if !valid_id(id) {
            return Err("Неверный ID видео YouTube".into());
        }
        if headers.is_empty() {
            return Err("Войдите в аккаунт YouTube в настройках".into());
        }
        let endpoint = match rating {
            "like" => "like/like",
            "dislike" => "like/dislike",
            _ => "like/removelike",
        };
        let innertube_err = match self
            .post_client(endpoint, json!({"target": {"videoId": id}}), headers.clone())
            .await
        {
            Ok(data) => {
                if data["responseContext"]["mainAppWebResponseContext"]["loggedOut"] == true {
                    return Err("YouTube просит войти заново".into());
                }
                return Ok(());
            }
            Err(e) if e.contains("401") || e.contains("403") => {
                return Err("YouTube просит войти заново".into());
            }
            Err(e) => e,
        };
        if has_bearer(&headers) {
            let Some(auth) = bearer_headers(&headers) else {
                return Err(innertube_err);
            };
            let response = self
                .host
                .client()
                .await?
                .post("https://www.googleapis.com/youtube/v3/videos/rate")
                .query(&[("id", id), ("rating", rating)])
                .headers(auth)
                .header(reqwest::header::CONTENT_LENGTH, 0)
                .send()
                .await
                .map_err(|_| "Нет соединения с Google")?;
            if response.status().as_u16() == 401 {
                return Err("YouTube просит войти заново".into());
            }
            if !response.status().is_success() {
                return Err(format!(
                    "YouTube не смог обновить оценку ({})",
                    response.status().as_u16()
                ));
            }
            return Ok(());
        }
        Err(innertube_err)
    }

    pub async fn recommendations(&self, headers: HeaderMap) -> Result<Vec<Track>, String> {
        if headers.is_empty() {
            return Ok(Vec::new());
        }
        let response = self
            .browse_request(json!({"browseId": "FEwhat_to_watch"}), headers)
            .await?;
        let mut tracks = Vec::new();
        organic(&response["contents"], &mut tracks, &mut HashSet::new(), 0);
        Ok(tracks)
    }

    async fn post_client(
        &self,
        path: &str,
        mut body: Value,
        mut headers: HeaderMap,
    ) -> Result<Value, String> {
        let client = self.host.client().await?;
        if has_bearer(&headers) {
            headers.insert(
                "X-YouTube-Client-Name",
                reqwest::header::HeaderValue::from_static("7"),
            );
            headers.insert(
                "X-YouTube-Client-Version",
                reqwest::header::HeaderValue::from_static(TV_BROWSE_VERSION),
            );
            headers.insert(
                "Origin",
                reqwest::header::HeaderValue::from_static("https://www.youtube.com"),
            );
            if let Some(obj) = body.as_object_mut() {
                obj.insert(
                    "context".into(),
                    json!({"client": {"clientName": "TVHTML5", "clientVersion": TV_BROWSE_VERSION, "hl": "ru", "gl": "RU", "platform": "TV", "deviceMake": "Samsung", "deviceModel": "SmartTV"}}),
                );
            }
            post(&client, path, TV_AGENT, &body, headers).await
        } else {
            strip_bearer(&mut headers);
            if let Some(obj) = body.as_object_mut() {
                obj.insert("context".into(), json!({"client": web()}));
            }
            post(&client, path, WEB_AGENT, &body, headers).await
        }
    }

    pub async fn browse_request(
        &self,
        body: Value,
        headers: HeaderMap,
    ) -> Result<Value, String> {
        let authed = !headers.is_empty();
        let data = self.post_client("browse", body, headers).await.map_err(|e| {
            if authed && (e.contains("401") || e.contains("403")) {
                "YouTube просит войти заново".into()
            } else {
                e
            }
        })?;
        if authed && data["responseContext"]["mainAppWebResponseContext"]["loggedOut"] == true {
            return Err("YouTube просит войти заново".into());
        }
        Ok(data)
    }

    pub async fn account_profile(&self, headers: HeaderMap) -> Result<AccountProfile, String> {
        if headers.is_empty() {
            return Ok(AccountProfile::default());
        }
        let mut profile = AccountProfile::default();
        for (endpoint, body) in [
            ("account/account_menu", json!({})),
            (
                "account/accounts_list",
                json!({"accountReadMask": {"returnOwner": true, "returnBrandAccounts": true}}),
            ),
            ("account/accounts_list", json!({})),
        ] {
            match self.post_client(endpoint, body, headers.clone()).await {
                Ok(data) => profile.merge_missing(parse_account_profile(&data)),
                Err(error) => log::debug!("YouTube: {endpoint} не вернул профиль: {error}"),
            }
            if !profile.name.is_empty() && (!profile.handle.is_empty() || !profile.email.is_empty())
            {
                break;
            }
        }
        if has_bearer(&headers)
            && (profile.name.is_empty() || profile.handle.is_empty())
            && let Ok(data) = self
                .data_api_get(
                    "channels",
                    &[("part", "snippet"), ("mine", "true")],
                    &headers,
                )
                .await
        {
            let snippet = &data["items"][0]["snippet"];
            profile.merge_missing(AccountProfile {
                name: snippet["title"].as_str().unwrap_or("").to_string(),
                handle: snippet["customUrl"].as_str().unwrap_or("").to_string(),
                email: String::new(),
            });
        }
        profile.normalize();
        Ok(profile)
    }

    async fn data_api_get(
        &self,
        path: &str,
        query: &[(&str, &str)],
        headers: &HeaderMap,
    ) -> Result<Value, String> {
        let Some(auth) = bearer_headers(headers) else {
            return Err("Нет токена YouTube".into());
        };
        let response = self
            .host
            .client()
            .await?
            .get(format!("https://www.googleapis.com/youtube/v3/{path}"))
            .query(query)
            .headers(auth)
            .send()
            .await
            .map_err(|_| "Нет соединения с Google")?;
        if matches!(response.status().as_u16(), 401) {
            return Err("YouTube просит войти заново".into());
        }
        response_json(response).await
    }

    async fn data_api_playlists(&self, headers: &HeaderMap) -> Result<Vec<Playlist>, String> {
        let data = self
            .data_api_get(
                "playlists",
                &[
                    ("part", "snippet,contentDetails"),
                    ("mine", "true"),
                    ("maxResults", "50"),
                ],
                headers,
            )
            .await?;
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for item in data["items"].as_array().into_iter().flatten() {
            let id = item["id"].as_str().unwrap_or("");
            let title = item["snippet"]["title"].as_str().unwrap_or("").trim().to_string();
            if !valid_playlist_id(id) || id.starts_with("RD") || title.is_empty() {
                continue;
            }
            if !seen.insert(id.to_string()) {
                continue;
            }
            let count = item["contentDetails"]["itemCount"]
                .as_u64()
                .map(|n| n.to_string())
                .unwrap_or_default();
            let thumb = ["medium", "high", "default"]
                .into_iter()
                .filter_map(|k| item["snippet"]["thumbnails"][k]["url"].as_str())
                .map(safe_thumb)
                .find(|s| !s.is_empty())
                .unwrap_or_default();
            out.push(Playlist {
                id: id.to_string(),
                title,
                count,
                thumb,
            });
        }
        Ok(out)
    }

    async fn data_api_playlist_items(
        &self,
        playlist_id: &str,
        headers: &HeaderMap,
    ) -> Result<Vec<Track>, String> {
        collect_playlist_pages(
            |token: Option<String>| async move {
                let mut query = vec![
                    ("part", "snippet"),
                    ("playlistId", playlist_id),
                    ("maxResults", "50"),
                ];
                if let Some(token) = token.as_deref() {
                    query.push(("pageToken", token));
                }
                self.data_api_get("playlistItems", &query, headers).await
            },
            append_data_api_tracks,
        )
        .await
    }

    pub async fn playlists(&self, headers: HeaderMap) -> Result<Vec<Playlist>, String> {
        if headers.is_empty() {
            return Err("Войдите в аккаунт YouTube в настройках".into());
        }
        let bearer = has_bearer(&headers);
        let browse_ids = if bearer {
            ["FElibrary", "FEplaylist_aggregation"]
        } else {
            ["FEplaylist_aggregation", "FElibrary"]
        };
        let mut last_err: Option<String> = None;
        for bid in browse_ids {
            match self
                .browse_request(json!({"browseId": bid}), headers.clone())
                .await
            {
                Ok(page) => {
                    let list = parse_playlists(&page);
                    if !list.is_empty() {
                        return Ok(list);
                    }
                }
                Err(e) if e.contains("войти заново") => return Err(e),
                Err(e) => last_err = Some(e),
            }
        }
        if bearer {
            match self.data_api_playlists(&headers).await {
                Ok(list) if !list.is_empty() => return Ok(list),
                Ok(_) => return Ok(Vec::new()),
                Err(e) if e.contains("войти заново") => return Err(e),
                Err(e) => {
                    if let Some(browse_err) = last_err {
                        return Err(browse_err);
                    }
                    let _ = e;
                }
            }
        }
        if let Some(err) = last_err {
            return Err(err);
        }
        Ok(Vec::new())
    }

    async fn browse_playlist_tracks(
        &self,
        playlist_id: &str,
        headers: &HeaderMap,
    ) -> Result<Vec<Track>, String> {
        let browse_id = if playlist_id.starts_with("FE") || playlist_id.starts_with("VL") {
            playlist_id.to_owned()
        } else {
            format!("VL{playlist_id}")
        };
        collect_playlist_pages(
            |token| {
                let body = match token {
                    Some(token) => json!({"continuation": token}),
                    None => json!({"browseId": browse_id}),
                };
                self.browse_request(body, headers.clone())
            },
            append_browse_playlist_tracks,
        )
        .await
    }

    pub async fn playlist_tracks(
        &self,
        playlist_id: &str,
        headers: HeaderMap,
    ) -> Result<Vec<Track>, String> {
        let playlist_id = normalize_playlist_id(playlist_id)
            .ok_or("Неверный ID плейлиста YouTube")?;
        let browse = self.browse_playlist_tracks(&playlist_id, &headers).await;
        if !has_bearer(&headers)
            || matches!(playlist_id.as_str(), "LM" | "LL")
            || browse.as_ref().is_ok_and(|tracks| !tracks.is_empty())
            || browse.as_ref().is_err_and(|e| e.contains("войти заново"))
        {
            return browse;
        }
        match self.data_api_playlist_items(&playlist_id, &headers).await {
            Ok(tracks) if !tracks.is_empty() => Ok(tracks),
            Err(e) if e.contains("войти заново") => Err(e),
            _ => browse,
        }
    }

    pub async fn liked_tracks(&self, headers: HeaderMap) -> Result<Vec<Track>, String> {
        if headers.is_empty() {
            return Err("Войдите в аккаунт YouTube в настройках".into());
        }
        self.browse_playlist_tracks("LM", &headers).await
    }

    pub async fn search_playlists(
        &self,
        query: &str,
        mut headers: HeaderMap,
    ) -> Result<Vec<Playlist>, String> {
        strip_bearer(&mut headers);
        let body = json!({
            "context": {"client": web()},
            "query": query,
            "params": "EgIQAw=="
        });
        let client = self.host.client().await?;
        let data = post(&client, "search", WEB_AGENT, &body, headers).await?;
        self.note_visitor(&data);
        let section = &data["contents"]["twoColumnSearchResultsRenderer"]["primaryContents"]
            ["sectionListRenderer"]["contents"];
        Ok(parse_playlists(section))
    }
    pub async fn mix(&self, id: &str, mut headers: HeaderMap) -> Result<Vec<Track>, String> {
        strip_bearer(&mut headers);
        let client = self.host.client().await?;
        let data = post(
            &client,
            "next",
            WEB_AGENT,
            &json!({"context":{"client":web()},"videoId":id,"playlistId":format!("RD{id}")}),
            headers.clone(),
        )
        .await?;
        self.note_visitor(&data);
        Ok(parse_mix(&data, id))
    }
    pub async fn related(&self, id: &str, mut headers: HeaderMap) -> Result<Vec<Track>, String> {
        let tracks = self.mix(id, headers.clone()).await?;
        if !tracks.is_empty() {
            return Ok(tracks);
        }
        strip_bearer(&mut headers);
        let client = self.host.client().await?;
        let fallback = post(
            &client,
            "next",
            WEB_AGENT,
            &json!({"context":{"client":web()},"videoId":id}),
            headers,
        )
        .await?;
        self.note_visitor(&fallback);
        Ok(parse_related_response(&fallback, id))
    }
    fn cached_visitor(&self) -> Option<String> {
        self.visitor
            .lock()
            .unwrap()
            .as_ref()
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(3600))
            .map(|(_, v)| v.clone())
    }
    async fn visitor(&self) -> String {
        if let Some(value) = self.cached_visitor() {
            return value;
        }
        let _ = self.search("музыка", HeaderMap::new()).await;
        self.cached_visitor().unwrap_or_default()
    }
    fn note_visitor(&self, value: &Value) {
        if let Some(visitor) = value["responseContext"]["visitorData"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 1024)
        {
            *self.visitor.lock().unwrap() = Some((Instant::now(), visitor.into()));
        }
    }
    pub async fn resolve(&self, id: &str, auth: HeaderMap, prefer_tv: bool) -> Result<(Track, Stream), String> {
        if !valid_id(id) {
            return Err("Неверный ID видео YouTube".into());
        }
        let client = self.host.client().await?;
        let visitor = if auth.is_empty() {
            self.visitor().await
        } else {
            String::new()
        };
        let mut backup = None;
        if !prefer_tv && auth.is_empty() && !self.scripts.has_warm_cache() {
            self.scripts.warm_background(client.clone());
            match vr(&client, id, &visitor).await {
                Ok(value) => return Ok(value),
                Err(error) => {
                    log::debug!("YouTube: быстрый плеер ANDROID_VR недоступен: {error}");
                    backup = Some(Err(error));
                }
            }
        }
        let tv=async{
            let prepared=self.scripts.get(&client).await?;
            let mut headers=auth.clone();
            if let Ok(value) = reqwest::header::HeaderValue::from_str(&visitor) && !visitor.is_empty() {
                headers.insert("X-Goog-Visitor-Id", value);
            }
            headers.insert("X-YouTube-Client-Name",reqwest::header::HeaderValue::from_static("7"));
            headers.insert("X-YouTube-Client-Version",reqwest::header::HeaderValue::from_static(TV_VERSION));
            headers.insert("Origin",reqwest::header::HeaderValue::from_static("https://www.youtube.com"));
            let body = tv_player_body(id, &visitor, prepared.timestamp);
            let start=Instant::now();
            let data=post(&client,"player",TV_AGENT,&body,headers).await?;
            formats(&data,id,"TVHTML5",TV_AGENT,Some(&prepared),start+ad_wait(&data)).await
        }.await;
        match tv {
            Ok(v) => Ok(v),
            Err(e) if !auth.is_empty() || login_required(&e) => Err(e),
            Err(error) => {
                log::debug!("YouTube: телевизионный плеер недоступен: {error}");
                if prefer_tv {
                    return Err(error);
                }
                match backup {
                    Some(Ok(value)) => Ok(value),
                    Some(Err(_)) => Err(error),
                    None => vr(&client, id, &visitor).await,
                }
            }
        }
    }
    pub async fn check_cookies(&self, headers: HeaderMap) -> Result<(), String> {
        let body = json!({"context":{"client":web()},"videoId":"jNQXAC9IVRw"});
        let data = post(
            &self.host.client().await?,
            "player",
            WEB_AGENT,
            &body,
            headers,
        )
        .await?;
        if data["responseContext"]["mainAppWebResponseContext"]["loggedOut"] != false {
            return Err("YouTube не принял куки аккаунта".into());
        }
        Ok(())
    }
}
fn vr_client(visitor: &str) -> Value {
    let mut client = json!({
        "clientName": "ANDROID_VR",
        "clientVersion": VR_VERSION,
        "deviceMake": "Oculus",
        "deviceModel": "Quest 3",
        "androidSdkVersion": 32,
        "osName": "Android",
        "osVersion": "12L",
        "hl": "ru",
        "gl": "RU",
    });
    if !visitor.is_empty() {
        client["visitorData"] = visitor.into();
    }
    client
}
fn vr_player_body(id: &str, visitor: &str) -> Value {
    json!({
        "context": {"client": vr_client(visitor)},
        "videoId": id,
        "contentCheckOk": true,
        "racyCheckOk": true,
    })
}
fn tv_player_body(id: &str, visitor: &str, timestamp: u32) -> Value {
    let mut context = json!({
        "clientName": "TVHTML5",
        "clientVersion": TV_VERSION,
        "deviceMake": "Samsung",
        "deviceModel": "UKS9800",
        "userAgent": TV_AGENT,
        "osName": "Tizen",
        "osVersion": "2.4.0",
        "hl": "ru",
        "gl": "RU",
    });
    if !visitor.is_empty() {
        context["visitorData"] = visitor.into();
    }
    json!({
        "context": {"client": context},
        "videoId": id,
        "contentCheckOk": true,
        "racyCheckOk": true,
        "playbackContext": {
            "contentPlaybackContext": {
                "html5Preference": "HTML5_PREF_WANTS",
                "signatureTimestamp": timestamp,
            }
        },
    })
}
async fn vr(client: &Client, id: &str, visitor: &str) -> Result<(Track, Stream), String> {
    let body = vr_player_body(id, visitor);
    let data = post(client, "player", VR_AGENT, &body, HeaderMap::new()).await?;
    formats(&data, id, "ANDROID_VR", VR_AGENT, None, Instant::now()).await
}
fn web() -> Value {
    json!({"clientName":"WEB","clientVersion":WEB_VERSION,"hl":"ru","gl":"RU"})
}
fn web_remix() -> Value {
    json!({"clientName":"WEB_REMIX","clientVersion":WEB_REMIX_VERSION,"hl":"ru","gl":"RU"})
}
fn has_bearer(headers: &HeaderMap) -> bool {
    headers
        .get(reqwest::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("Bearer "))
}
fn bearer_headers(headers: &HeaderMap) -> Option<HeaderMap> {
    let value = headers.get(reqwest::header::AUTHORIZATION)?;
    if !value.to_str().ok().is_some_and(|v| v.starts_with("Bearer ")) {
        return None;
    }
    let mut out = HeaderMap::new();
    out.insert(reqwest::header::AUTHORIZATION, value.clone());
    Some(out)
}
fn strip_bearer(headers: &mut HeaderMap) {
    if has_bearer(headers) {
        headers.remove(reqwest::header::AUTHORIZATION);
    }
}
async fn post(
    client: &Client,
    path: &str,
    agent: &str,
    body: &Value,
    headers: HeaderMap,
) -> Result<Value, String> {
    let response = client
        .post(format!(
            "https://www.youtube.com/youtubei/v1/{path}?prettyPrint=false"
        ))
        .header("User-Agent", agent)
        .headers(headers)
        .json(body)
        .send()
        .await
        .map_err(|_| "Нет соединения с YouTube")?;
    response_json(response).await
}
async fn post_music(
    client: &Client,
    path: &str,
    body: &Value,
    mut headers: HeaderMap,
) -> Result<Value, String> {
    strip_bearer(&mut headers);
    headers.remove(reqwest::header::ORIGIN);
    headers.remove("X-Origin");
    headers.remove("X-YouTube-Client-Name");
    headers.remove("X-YouTube-Client-Version");
    if headers.get(reqwest::header::AUTHORIZATION).is_some_and(|v| v.as_bytes().starts_with(b"SAPISIDHASH")) {
        headers.remove(reqwest::header::AUTHORIZATION);
        headers.remove(reqwest::header::COOKIE);
    }
    let response = client
        .post(format!(
            "https://music.youtube.com/youtubei/v1/{path}?prettyPrint=false"
        ))
        .header("User-Agent", WEB_AGENT)
        .header("Origin", "https://music.youtube.com")
        .headers(headers)
        .json(body)
        .send()
        .await
        .map_err(|_| "Нет соединения с YouTube")?;
    response_json(response).await
}
fn label(v: &Value) -> String {
    if let Some(s) = v.as_str().or_else(|| v["simpleText"].as_str()) {
        return s.chars().take(300).collect();
    }
    v["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r["text"].as_str())
        .flat_map(str::chars)
        .take(300)
        .collect()
}
pub fn safe_thumb(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return String::new();
    }
    let Ok(url) = Url::parse(trimmed) else {
        return String::new();
    };
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return String::new();
    }
    let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
        return String::new();
    };
    if matches!(
        host.as_str(),
        "i.ytimg.com" | "i9.ytimg.com" | "yt3.ggpht.com" | "lh3.googleusercontent.com"
    ) || host.ends_with(".ytimg.com")
        || host.ends_with(".ggpht.com")
        || host.ends_with(".googleusercontent.com")
    {
        trimmed.to_string()
    } else {
        String::new()
    }
}
fn collect_thumb_candidates(value: &Value, out: &mut Vec<(String, i64)>, depth: u8) {
    if depth > 10 {
        return;
    }
    match value {
        Value::Array(list) => {
            for item in list {
                collect_thumb_candidates(item, out, depth + 1);
            }
        }
        Value::Object(map) => {
            if let Some(url) = map.get("url").and_then(Value::as_str) {
                let clean = safe_thumb(url);
                if !clean.is_empty() {
                    let width = map.get("width").and_then(Value::as_i64).unwrap_or(0);
                    out.push((clean, width));
                }
            }
            for key in [
                "thumbnail",
                "thumbnails",
                "thumbnailRenderer",
                "musicThumbnailRenderer",
                "playlistVideoThumbnailRenderer",
                "playlistCustomThumbnailRenderer",
                "header",
                "tileHeaderRenderer",
                "contentImage",
                "collectionThumbnailViewModel",
                "primaryThumbnail",
                "thumbnailViewModel",
                "image",
                "sources",
            ] {
                if let Some(child) = map.get(key) {
                    collect_thumb_candidates(child, out, depth + 1);
                }
            }
        }
        _ => {}
    }
}
fn thumb_url(item: &Value) -> String {
    let mut candidates = Vec::new();
    collect_thumb_candidates(item, &mut candidates, 0);
    candidates
        .into_iter()
        .min_by_key(|(_, width)| {
            if *width <= 0 {
                10_000
            } else {
                (*width - 360).abs()
            }
        })
        .map(|(url, _)| url)
        .unwrap_or_default()
}
// Shorts can use ordinary playlist video renderers. Only trust explicit
// markers or a portrait video thumbnail, never the length of a song alone.
fn shorts_metadata(value: &Value, depth: u8) -> bool {
    if depth > 12 { return false; }
    match value {
        Value::Array(items) => items.iter().any(|v| shorts_metadata(v, depth + 1)),
        Value::Object(map) => {
            if let (Some(w), Some(h), Some(url)) = (value["width"].as_u64(), value["height"].as_u64(), value["url"].as_str())
                && w > 0 && h > w && url.contains("/vi") {
                return true;
            }
            map.iter().any(|(key, v)| match key.as_str() {
                "reelWatchEndpoint" | "shortsLockupViewModel" | "shortsVideoRenderer" => true,
                "isShort" | "isShorts" => v == true,
                "url" | "canonicalBaseUrl" => v.as_str().is_some_and(|s| s.contains("/shorts/")),
                "style" | "webPageType" | "iconType" | "badgeStyle" => v.as_str().is_some_and(|s| s.contains("SHORTS")),
                "menu" | "trackingParams" => false,
                _ => shorts_metadata(v, depth + 1),
            })
        }
        _ => false,
    }
}

fn shorts_label(title: &str, author: &str) -> bool {
    let title = title.to_lowercase();
    let author = author.to_lowercase();
    ["#shorts", "#ytshorts", "#шортс", "#youtubeshorts"].iter().any(|tag| title.contains(tag))
        || author.ends_with("_shorts") || author.ends_with(" shorts")
}

async fn collect_playlist_pages<Fut>(
    mut fetch: impl FnMut(Option<String>) -> Fut,
    mut append: impl FnMut(&Value, &mut Vec<Track>, &mut HashSet<String>) -> Option<String>,
) -> Result<Vec<Track>, String>
where
    Fut: Future<Output = Result<Value, String>> + Send,
{
    let mut tracks = Vec::new();
    let mut seen = HashSet::new();
    let mut visited = HashSet::new();
    let mut token = None;
    loop {
        let page = fetch(token).await?;
        let Some(next) = append(&page, &mut tracks, &mut seen) else {
            return Ok(tracks);
        };
        if !visited.insert(next.clone()) {
            return Err("YouTube повторил страницу плейлиста".into());
        }
        token = Some(next);
    }
}

fn append_data_api_tracks(
    page: &Value,
    out: &mut Vec<Track>,
    seen: &mut HashSet<String>,
) -> Option<String> {
    for item in page["items"].as_array().into_iter().flatten() {
        let Some(id) = item["snippet"]["resourceId"]["videoId"]
            .as_str()
            .filter(|s| valid_id(s))
        else {
            continue;
        };
        let title = item["snippet"]["title"].as_str().unwrap_or("").trim();
        if title.is_empty() || matches!(title, "Deleted video" | "Private video") {
            continue;
        }
        let author = item["snippet"]["videoOwnerChannelTitle"]
            .as_str()
            .or_else(|| item["snippet"]["channelTitle"].as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if shorts_metadata(item, 0) || shorts_label(title, &author) || !seen.insert(id.to_string()) {
            continue;
        }
        out.push(Track {
            id: id.to_string(),
            title: title.chars().take(300).collect(),
            author: author.chars().take(300).collect(),
        });
    }
    page["nextPageToken"]
        .as_str()
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
}

fn append_browse_playlist_tracks(
    page: &Value,
    tracks: &mut Vec<Track>,
    seen: &mut HashSet<String>,
) -> Option<String> {
    let content = browse_contents(page);
    organic_limit(content, tracks, seen, 0, usize::MAX);
    continuation_token(content)
}
pub(crate) fn browse_contents<'a>(root: &'a Value) -> &'a Value {
    fn find_shelf<'a>(value: &'a Value, depth: u8) -> Option<&'a Value> {
        if depth > 14 {
            return None;
        }
        match value {
            Value::Object(map) => {
                for key in [
                    "playlistVideoListRenderer",
                    "playlistVideoListContinuation",
                    "musicPlaylistShelfRenderer",
                    "musicPlaylistShelfContinuation",
                ] {
                    if let Some(hit) = map.get(key)
                        && hit.is_object()
                    {
                        return Some(hit);
                    }
                }
                for child in map.values() {
                    if let Some(hit) = find_shelf(child, depth + 1) {
                        return Some(hit);
                    }
                }
                None
            }
            Value::Array(items) => items.iter().find_map(|item| find_shelf(item, depth + 1)),
            _ => None,
        }
    }
    find_shelf(root, 0).unwrap_or(root)
}
pub(crate) fn continuation_token(root: &Value) -> Option<String> {
    fn walk(value: &Value, depth: u8) -> Option<String> {
        if depth > 14 {
            return None;
        }
        match value {
            Value::Object(map) => {
                if let Some(token) = value["continuationItemRenderer"]["continuationEndpoint"]
                    ["continuationCommand"]["token"]
                    .as_str()
                    .filter(|t| !t.is_empty())
                {
                    return Some(token.to_string());
                }
                for kind in ["nextContinuationData", "reloadContinuationData"] {
                    if let Some(token) = value[kind]["continuation"]
                        .as_str()
                        .filter(|t| !t.is_empty())
                    {
                        return Some(token.to_string());
                    }
                }
                for (key, child) in map {
                    if matches!(key.as_str(), "menu" | "navigationEndpoint" | "header") {
                        continue;
                    }
                    if let Some(token) = walk(child, depth + 1) {
                        return Some(token);
                    }
                }
                None
            }
            Value::Array(items) => items.iter().find_map(|item| walk(item, depth + 1)),
            _ => None,
        }
    }
    walk(root, 0)
}
fn is_music_only_track(track: &Track) -> bool {
    let author = track.author.to_lowercase();
    if author.ends_with(" - topic") || author.ends_with(" - тема") {
        return true;
    }
    let title = track.title.to_lowercase();
    [
        "official music video",
        "official audio",
        "lyric video",
        "official lyric",
    ]
    .iter()
    .any(|tag| title.contains(tag))
}

fn parse_mix(data: &Value, seed_id: &str) -> Vec<Track> {
    let playlist_contents =
        &data["contents"]["twoColumnWatchNextResults"]["playlist"]["playlist"]["contents"];
    let mut mix = Vec::new();
    organic_limit(
        playlist_contents,
        &mut mix,
        &mut HashSet::from([seed_id.to_owned()]),
        0,
        50,
    );
    mix
}

pub(crate) fn parse_related_response(data: &Value, seed_id: &str) -> Vec<Track> {
    let mix = parse_mix(data, seed_id);
    if !mix.is_empty() {
        return mix;
    }

    let items = &data["contents"]["twoColumnWatchNextResults"]["secondaryResults"]
        ["secondaryResults"]["results"];
    let mut videos = Vec::new();
    organic_limit(
        items,
        &mut videos,
        &mut HashSet::from([seed_id.to_owned()]),
        0,
        50,
    );
    let non_music: Vec<Track> = videos
        .iter()
        .filter(|t| !is_music_only_track(t))
        .cloned()
        .collect();
    if non_music.len() >= 3 {
        non_music
    } else {
        videos
    }
}

fn parse_ytm_meta_runs(v: &Value) -> (String, String, String) {
    let mut text = String::new();
    if let Some(runs) = v["runs"].as_array() {
        for r in runs {
            if let Some(s) = r["text"].as_str() {
                text.push_str(s);
            }
        }
    } else if let Some(s) = v.as_str().or_else(|| v["simpleText"].as_str()) {
        text.push_str(s);
    }
    let mut author = String::new();
    let mut duration = String::new();
    let mut views = String::new();
    for raw in text.split('•') {
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        let lower = part.to_lowercase();
        if matches!(
            lower.as_str(),
            "композиция"
                | "видео"
                | "песня"
                | "сингл"
                | "альбом"
                | "эпизод"
                | "подкаст"
                | "плейлист"
                | "исполнитель"
                | "song"
                | "video"
                | "single"
                | "album"
                | "episode"
                | "podcast"
                | "playlist"
                | "artist"
        ) {
            continue;
        }
        let is_dur = {
            let mut segs = part.split(':');
            let a = segs.next();
            let b = segs.next();
            let c = segs.next();
            segs.next().is_none()
                && a.is_some_and(|s| !s.is_empty() && s.bytes().all(|ch| ch.is_ascii_digit()))
                && b.is_some_and(|s| s.len() == 2 && s.bytes().all(|ch| ch.is_ascii_digit()))
                && c.is_none_or(|s| s.len() == 2 && s.bytes().all(|ch| ch.is_ascii_digit()))
        };
        if is_dur {
            if duration.is_empty() {
                duration = part.to_string();
            }
            continue;
        }
        if ["просмотр", "прослуш", "view", "play"]
            .iter()
            .any(|k| lower.contains(k))
        {
            if views.is_empty() {
                views = part.to_string();
            }
            continue;
        }
        if lower.contains("слушател")
            || lower.contains("listener")
            || (part.len() == 4 && part.bytes().all(|ch| ch.is_ascii_digit()))
        {
            continue;
        }
        if author.is_empty() {
            author = part.to_string();
        }
    }
    (author, duration, views)
}

fn ytm_card_item(item: &Value, filter_shorts: bool) -> Option<SearchItem> {
    let is_short = shorts_metadata(item, 0);
    if filter_shorts && is_short {
        return None;
    }
    let id = item["title"]["runs"][0]["navigationEndpoint"]["watchEndpoint"]["videoId"]
        .as_str()
        .or_else(|| item["onTap"]["watchEndpoint"]["videoId"].as_str())
        .or_else(|| find(item, "watchEndpoint", 0).and_then(|node| node["videoId"].as_str()))?;
    let title = label(&item["title"]);
    if !valid_id(id) || title.is_empty() {
        return None;
    }
    let (author, duration, views) = parse_ytm_meta_runs(&item["subtitle"]);
    let is_short = is_short || shorts_label(&title, &author);
    if filter_shorts && is_short {
        return None;
    }
    let mut thumb = thumb_url(item);
    if thumb.is_empty() {
        thumb = format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg");
    }
    Some(SearchItem {
        kind: "video".into(),
        id: id.into(),
        title,
        author,
        duration,
        views,
        published: String::new(),
        count: String::new(),
        thumb,
        description: String::new(),
        is_short,
    })
}

fn ytm_list_item(
    item: &Value,
    allow_video: bool,
    allow_playlist: bool,
    filter_shorts: bool,
) -> Option<SearchItem> {
    let cols = item["flexColumns"].as_array()?;
    let col0_text = &cols.first()?["musicResponsiveListItemFlexColumnRenderer"]["text"];
    let title = label(col0_text);
    if title.is_empty() {
        return None;
    }
    let (mut author, mut duration, mut views) = cols
        .get(1)
        .map_or_else(Default::default, |c| {
            parse_ytm_meta_runs(&c["musicResponsiveListItemFlexColumnRenderer"]["text"])
        });
    if let Some(col2) = cols.get(2) {
        let (a2, d2, v2) =
            parse_ytm_meta_runs(&col2["musicResponsiveListItemFlexColumnRenderer"]["text"]);
        if author.is_empty() {
            author = a2;
        }
        if duration.is_empty() {
            duration = d2;
        }
        if views.is_empty() {
            views = v2;
        }
    }
    let video_id = item["playlistItemData"]["videoId"]
        .as_str()
        .or_else(|| find(&item["overlay"], "watchEndpoint", 0).and_then(|node| node["videoId"].as_str()))
        .or_else(|| find(col0_text, "watchEndpoint", 0).and_then(|node| node["videoId"].as_str()));
    if let Some(id) = video_id.filter(|id| valid_id(id)) {
        if !allow_video {
            return None;
        }
        let is_short = shorts_metadata(item, 0) || shorts_label(&title, &author);
        if filter_shorts && is_short {
            return None;
        }
        let mut thumb = thumb_url(item);
        if thumb.is_empty() {
            thumb = format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg");
        }
        return Some(SearchItem {
            kind: "video".into(),
            id: id.into(),
            title,
            author,
            duration,
            views,
            published: String::new(),
            count: String::new(),
            thumb,
            description: String::new(),
            is_short,
        });
    }
    if allow_playlist {
        let raw_pl = item["navigationEndpoint"]["browseEndpoint"]["browseId"]
            .as_str()
            .and_then(|s| s.strip_prefix("VL"))
            .or_else(|| {
                find(item, "watchPlaylistEndpoint", 0).and_then(|node| node["playlistId"].as_str())
            })
            .unwrap_or("");
        let pid = normalize_playlist_id(raw_pl).unwrap_or_default();
        if !pid.is_empty() && !pid.starts_with("RD") && !pid.starts_with("UC") {
            return Some(SearchItem {
                kind: "playlist".into(),
                id: pid,
                title,
                author,
                duration: String::new(),
                views: String::new(),
                published: String::new(),
                count: String::new(),
                thumb: thumb_url(item),
                ..Default::default()
            });
        }
    }
    None
}

#[allow(dead_code)]
pub(crate) fn is_age_gated_search(data: &Value) -> bool {
    find(data, "backgroundPromoRenderer", 0).is_some()
}

fn organic(value: &Value, out: &mut Vec<Track>, seen: &mut HashSet<String>, depth: u8) {
    organic_limit(value, out, seen, depth, 30);
}
pub(crate) fn organic_limit(
    value: &Value,
    out: &mut Vec<Track>,
    seen: &mut HashSet<String>,
    depth: u8,
    limit: usize,
) {
    if out.len() >= limit || depth >= 16 {
        return;
    }
    match value {
        Value::Array(list) => {
            for v in list {
                organic_limit(v, out, seen, depth + 1, limit);
            }
        }
        Value::Object(_) => {
            if let Some(card) = value.get("musicCardShelfRenderer") {
                if let Some(item) = ytm_card_item(card, true)
                    && seen.insert(item.id.clone())
                {
                    out.push(Track {
                        id: item.id,
                        title: item.title,
                        author: item.author,
                    });
                }
                if let Some(contents) = card.get("contents") {
                    organic_limit(contents, out, seen, depth + 1, limit);
                }
                return;
            }
            if let Some(row) = value.get("musicResponsiveListItemRenderer") {
                if let Some(item) = ytm_list_item(row, true, false, true)
                    && seen.insert(item.id.clone())
                {
                    out.push(Track {
                        id: item.id,
                        title: item.title,
                        author: item.author,
                    });
                }
                return;
            }
            for name in [
                "videoRenderer",
                "compactVideoRenderer",
                "playlistVideoRenderer",
                "playlistPanelVideoRenderer",
                "gridVideoRenderer",
                "tileRenderer",
                "lockupViewModel",
            ] {
                let Some(item) = value.get(name) else {
                    continue;
                };
                if shorts_metadata(item, 0) { return; }
                let track = match name {
                    "lockupViewModel" if item["contentType"] == "LOCKUP_CONTENT_TYPE_VIDEO" => {
                        let meta = &item["metadata"]["lockupMetadataViewModel"];
                        let title = &meta["title"]["content"];
                        let author = label(
                            &meta["metadata"]["contentMetadataViewModel"]["metadataRows"][0]
                                ["metadataParts"][0]["text"]["content"],
                        );
                        identified(item["contentId"].as_str(), label(title), author)
                    }
                    "tileRenderer"
                        if matches!(
                            item["contentType"].as_str(),
                            None | Some("") | Some("TILE_CONTENT_TYPE_VIDEO")
                        ) && find(item, "adBadgeViewModel", 0).is_none() =>
                    {
                        let id = find(item, "watchEndpoint", 0)
                            .and_then(|node| node["videoId"].as_str());
                        let title = find(item, "tileMetadataRenderer", 0)
                            .map(|node| label(&node["title"]))
                            .unwrap_or_default();
                        let author = find(item, "lineItemRenderer", 0)
                            .map(|node| label(&node["text"]))
                            .unwrap_or_default();
                        identified(id, title, author)
                    }
                    "lockupViewModel" | "tileRenderer" => None,
                    _ => {
                        let author = ["shortBylineText", "ownerText", "longBylineText"]
                            .into_iter()
                            .map(|k| label(&item[k]))
                            .find(|s| !s.is_empty())
                            .unwrap_or_default();
                        identified(item["videoId"].as_str(), label(&item["title"]), author)
                    }
                };
                if let Some(track) = track
                    && !shorts_label(&track.title, &track.author)
                    && seen.insert(track.id.clone())
                {
                    out.push(track);
                }
                return;
            }
            for name in [
                "contents",
                "itemSectionRenderer",
                "sectionListRenderer",
                "playlistVideoListRenderer",
                "playlistVideoListContinuation",
                "shelfRenderer",
                "tvShelfRenderer",
                "musicShelfRenderer",
                "musicCardShelfRenderer",
                "tabbedSearchResultsRenderer",
                "content",
                "verticalListRenderer",
                "items",
                "richItemRenderer",
                "compactAutoplayRenderer",
                "results",
                "tvBrowseRenderer",
                "tvSurfaceContentRenderer",
                "tvPageContentRenderer",
                "gridRenderer",
                "horizontalListRenderer",
                "richGridRenderer",
                "richShelfRenderer",
                "twoColumnBrowseResultsRenderer",
                "onResponseReceivedCommands",
                "onResponseReceivedEndpoints",
                "onResponseReceivedActions",
                "appendContinuationItemsAction",
                "reloadContinuationItemsCommand",
                "continuationItems",
                "tabs",
                "tabRenderer",
            ] {
                if let Some(child) = value.get(name) {
                    organic_limit(child, out, seen, depth + 1, limit);
                }
            }
        }
        _ => {}
    }
}
fn text_label(v: &Value) -> String {
    let s = label(v);
    if !s.is_empty() {
        return s;
    }
    label(&v["content"])
}

pub(crate) fn parse_account_profile(value: &Value) -> AccountProfile {
    fn walk(
        value: &Value,
        depth: u8,
        header: &mut AccountProfile,
        selected_item: &mut AccountProfile,
        fallback_item: &mut AccountProfile,
    ) {
        if depth > 16 {
            return;
        }
        match value {
            Value::Array(list) => {
                for item in list {
                    walk(item, depth + 1, header, selected_item, fallback_item);
                }
            }
            Value::Object(map) => {
                if let Some(hdr) = map.get("activeAccountHeaderRenderer") {
                    header.merge_missing(AccountProfile {
                        name: text_label(&hdr["accountName"]),
                        handle: text_label(&hdr["channelHandle"]),
                        email: text_label(&hdr["email"]),
                    });
                }
                if let Some(hdr) = map.get("googleAccountHeaderRenderer") {
                    let name = text_label(&hdr["name"]);
                    let name = if name.is_empty() {
                        text_label(&hdr["accountName"])
                    } else {
                        name
                    };
                    header.merge_missing(AccountProfile {
                        name,
                        handle: text_label(&hdr["channelHandle"]),
                        email: text_label(&hdr["email"]),
                    });
                }
                if let Some(item) = map
                    .get("accountItemRenderer")
                    .or_else(|| map.get("accountItem"))
                {
                    let byline = text_label(&item["accountByline"]);
                    let explicit_handle = text_label(&item["channelHandle"]);
                    let explicit_email = text_label(&item["email"]);
                    let handle = if !explicit_handle.is_empty() {
                        explicit_handle
                    } else if byline.starts_with('@') {
                        byline.clone()
                    } else {
                        String::new()
                    };
                    let email = if !explicit_email.is_empty() {
                        explicit_email
                    } else if byline.contains('@') && !byline.starts_with('@') {
                        byline
                    } else {
                        String::new()
                    };
                    let mut candidate = AccountProfile {
                        name: text_label(&item["accountName"]),
                        handle,
                        email,
                    };
                    candidate.normalize();
                    if item["isSelected"] == true {
                        selected_item.merge_missing(candidate);
                    } else {
                        fallback_item.merge_missing(candidate);
                    }
                }
                if let Some(ch) = map.get("accountChannelRenderer") {
                    let mut candidate = AccountProfile {
                        name: text_label(&ch["title"]),
                        handle: text_label(&ch["channelHandle"]),
                        email: text_label(&ch["email"]),
                    };
                    candidate.normalize();
                    fallback_item.merge_missing(candidate);
                }
                for child in map.values() {
                    walk(child, depth + 1, header, selected_item, fallback_item);
                }
            }
            _ => {}
        }
    }

    let mut header = AccountProfile::default();
    let mut selected_item = AccountProfile::default();
    let mut fallback_item = AccountProfile::default();
    walk(
        value,
        0,
        &mut header,
        &mut selected_item,
        &mut fallback_item,
    );
    header.merge_missing(selected_item);
    if header.name.is_empty() || (header.handle.is_empty() && header.email.is_empty()) {
        header.merge_missing(fallback_item);
    }
    header.normalize();
    header
}

pub(crate) fn parse_playlists(value: &Value) -> Vec<Playlist> {
    fn walk(
        value: &Value,
        out: &mut Vec<Playlist>,
        seen: &mut HashSet<String>,
        depth: u8,
    ) {
        if out.len() >= 100 || depth >= 16 {
            return;
        }
        match value {
            Value::Array(list) => {
                for item in list {
                    walk(item, out, seen, depth + 1);
                }
            }
            Value::Object(map) => {
                if let Some(tile) = map.get("tileRenderer") {
                    if tile["contentType"] == "TILE_CONTENT_TYPE_PLAYLIST" {
                        let raw_id = tile["onSelectCommand"]["watchEndpoint"]["playlistId"]
                            .as_str()
                            .or_else(|| tile["onSelectCommand"]["browseEndpoint"]["browseId"].as_str())
                            .unwrap_or("");
                        let id = normalize_playlist_id(raw_id).unwrap_or_default();
                        let title = label(&tile["metadata"]["tileMetadataRenderer"]["title"]);
                        let lines0 = &tile["metadata"]["tileMetadataRenderer"]["lines"][0];
                        let count = find(lines0, "lineItemRenderer", 0)
                            .map(|n| label(&n["text"]))
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| label(lines0));
                        push_playlist(&id, title, count, thumb_url(tile), out, seen);
                    }
                    return;
                }
                for key in ["gridPlaylistRenderer", "playlistRenderer", "compactPlaylistRenderer"] {
                    if let Some(item) = map.get(key) {
                        let raw_id = item["playlistId"]
                            .as_str()
                            .or_else(|| item["navigationEndpoint"]["watchEndpoint"]["playlistId"].as_str())
                            .or_else(|| item["navigationEndpoint"]["browseEndpoint"]["browseId"].as_str())
                            .unwrap_or("");
                        let id = normalize_playlist_id(raw_id).unwrap_or_default();
                        let title = label(&item["title"]);
                        let count = ["videoCountShortText", "videoCountText"]
                            .into_iter()
                            .map(|k| label(&item[k]))
                            .find(|s| !s.is_empty())
                            .unwrap_or_default();
                        push_playlist(&id, title, count, thumb_url(item), out, seen);
                        return;
                    }
                }
                if let Some(lockup) = map.get("lockupViewModel") {
                    if lockup["contentType"] == "LOCKUP_CONTENT_TYPE_PLAYLIST" {
                        let tap = &lockup["rendererContext"]["commandContext"]["onTap"]["innertubeCommand"];
                        let id = [
                            lockup["contentId"].as_str(),
                            tap["browseEndpoint"]["browseId"].as_str(),
                            tap["watchEndpoint"]["playlistId"].as_str(),
                        ]
                        .into_iter()
                        .flatten()
                        .find_map(normalize_playlist_id)
                        .unwrap_or_default();
                        let title = label(
                            &lockup["metadata"]["lockupMetadataViewModel"]["title"]["content"],
                        );
                        let count = find(lockup, "thumbnailBadgeViewModel", 0)
                            .map(|b| label(&b["text"]))
                            .unwrap_or_default();
                        push_playlist(&id, title, count, thumb_url(lockup), out, seen);
                    }
                    return;
                }
                for child in map.values() {
                    walk(child, out, seen, depth + 1);
                }
            }
            _ => {}
        }
    }
    fn push_playlist(
        id: &str,
        title: String,
        count: String,
        thumb: String,
        out: &mut Vec<Playlist>,
        seen: &mut HashSet<String>,
    ) {
        if !valid_playlist_id(id) || id.starts_with("RD") || title.is_empty() {
            return;
        }
        if seen.insert(id.to_string()) {
            out.push(Playlist {
                id: id.to_string(),
                title,
                count,
                thumb,
            });
        }
    }
    let mut out = Vec::new();
    walk(value, &mut out, &mut HashSet::new(), 0);
    out
}

fn has_live_badge(item: &Value) -> bool {
    if item["badges"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|b| {
            matches!(
                b["metadataBadgeRenderer"]["style"].as_str(),
                Some("BADGE_STYLE_TYPE_LIVE_NOW")
            ) || label(&b["metadataBadgeRenderer"]["label"])
                .to_lowercase()
                .contains("эфир")
        })
    {
        return true;
    }
    item["thumbnailOverlays"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|o| {
            matches!(
                o["thumbnailOverlayTimeStatusRenderer"]["style"].as_str(),
                Some("LIVE")
            )
        })
}

fn extract_video_description(video: &Value) -> String {
    if let Some(snippets) = video["detailedMetadataSnippets"].as_array() {
        for entry in snippets {
            let s = label(&entry["snippetText"]);
            if !s.trim().is_empty() {
                return s.trim().to_string();
            }
        }
    }
    label(&video["descriptionSnippet"]).trim().to_string()
}

fn overlay_time_text(video: &Value) -> String {
    video["thumbnailOverlays"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|o| {
            let s = label(&o["thumbnailOverlayTimeStatusRenderer"]["text"]);
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("SHORTS") {
                None
            } else {
                Some(trimmed.to_string())
            }
        })
        .unwrap_or_default()
}

fn parse_shorts_lockup(shorts: &Value) -> Option<SearchItem> {
    let raw_id = shorts["onTap"]["innertubeCommand"]["reelWatchEndpoint"]["videoId"]
        .as_str()
        .or_else(|| {
            find(shorts, "reelWatchEndpoint", 0).and_then(|node| node["videoId"].as_str())
        })
        .or_else(|| {
            shorts["entityId"]
                .as_str()
                .and_then(|s| s.strip_prefix("shorts-shelf-item-"))
        })?;
    if !valid_id(raw_id) {
        return None;
    }
    let mut title = text_label(&shorts["overlayMetadata"]["primaryText"]);
    if title.is_empty() {
        title = text_label(&shorts["headline"]);
    }
    if title.is_empty() {
        title = shorts["accessibilityText"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_string();
    }
    if title.is_empty() {
        return None;
    }
    let secondary = shorts["overlayMetadata"]["secondRow"]["metadataParts"]
        .as_array()
        .and_then(|parts| parts.first())
        .map(|p| text_label(&p["text"]))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| text_label(&shorts["overlayMetadata"]["secondaryText"]));
    let (views, published) = if let Some((left, right)) = secondary.split_once('·') {
        (left.trim().to_string(), right.trim().to_string())
    } else {
        (secondary.trim().to_string(), String::new())
    };
    let mut thumb = thumb_url(shorts);
    if thumb.is_empty() {
        thumb = format!("https://i.ytimg.com/vi/{raw_id}/mqdefault.jpg");
    }
    Some(SearchItem {
        kind: "video".into(),
        id: raw_id.into(),
        title,
        author: String::new(),
        duration: "Shorts".into(),
        views,
        published,
        count: String::new(),
        thumb,
        description: String::new(),
        is_short: true,
    })
}

pub(crate) fn parse_search_items(
    value: &Value,
    want_kind: &str,
    out: &mut Vec<SearchItem>,
    seen: &mut HashSet<String>,
    depth: u8,
) {
    if out.len() >= 50 || depth >= 24 {
        return;
    }
    let only_shorts = want_kind == "shorts";
    let allow_video = want_kind != "playlist";
    let allow_playlist = matches!(want_kind, "playlist" | "all");
    match value {
        Value::Array(list) => {
            for item in list {
                parse_search_items(item, want_kind, out, seen, depth + 1);
            }
        }
        Value::Object(map) => {
            if let Some(card) = map.get("musicCardShelfRenderer") {
                if allow_video
                    && !only_shorts
                    && let Some(item) = ytm_card_item(card, false)
                    && seen.insert(format!("video:{}", item.id))
                {
                    out.push(item);
                }
                if let Some(contents) = card.get("contents") {
                    parse_search_items(contents, want_kind, out, seen, depth + 1);
                }
                return;
            }
            if let Some(row) = map.get("musicResponsiveListItemRenderer") {
                if let Some(item) = ytm_list_item(row, allow_video && !only_shorts, allow_playlist, false)
                {
                    let key = format!("{}:{}", item.kind, item.id);
                    if seen.insert(key) {
                        out.push(item);
                    }
                }
                return;
            }
            if let Some(shorts) = map.get("shortsLockupViewModel") {
                if allow_video
                    && let Some(item) = parse_shorts_lockup(shorts)
                    && seen.insert(format!("video:{}", item.id))
                {
                    out.push(item);
                }
                return;
            }
            if let Some(reel) = map.get("reelItemRenderer") {
                if allow_video {
                    let id = reel["videoId"].as_str().unwrap_or("");
                    let title = text_label(&reel["headline"]);
                    if valid_id(id)
                        && !title.is_empty()
                        && seen.insert(format!("video:{id}"))
                    {
                        let mut thumb = thumb_url(reel);
                        if thumb.is_empty() {
                            thumb = format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg");
                        }
                        out.push(SearchItem {
                            kind: "video".into(),
                            id: id.into(),
                            title,
                            author: String::new(),
                            duration: "Shorts".into(),
                            views: label(&reel["viewCountText"]),
                            published: String::new(),
                            count: String::new(),
                            thumb,
                            description: String::new(),
                            is_short: true,
                        });
                    }
                }
                return;
            }
            if let Some(video) = map
                .get("videoRenderer")
                .or_else(|| map.get("compactVideoRenderer"))
                .or_else(|| map.get("gridVideoRenderer"))
                .or_else(|| map.get("videoWithContextRenderer"))
                .or_else(|| map.get("playlistVideoRenderer"))
            {
                if allow_video {
                    let id = video["videoId"].as_str().unwrap_or("");
                    let title = text_label(&video["title"]);
                    if valid_id(id) && !title.is_empty() {
                        let author = ["shortBylineText", "ownerText", "longBylineText"]
                            .into_iter()
                            .map(|k| label(&video[k]))
                            .find(|s| !s.is_empty())
                            .unwrap_or_default();
                        let is_short =
                            shorts_metadata(video, 0) || shorts_label(&title, &author);
                        if only_shorts && !is_short {
                            return;
                        }
                        if seen.insert(format!("video:{id}")) {
                            let mut duration = label(&video["lengthText"]);
                            if duration.is_empty() {
                                duration = overlay_time_text(video);
                            }
                            if duration.is_empty() {
                                if is_short {
                                    duration = "Shorts".into();
                                } else if has_live_badge(video) {
                                    duration = "Эфир".into();
                                }
                            }
                            let views = ["shortViewCountText", "viewCountText"]
                                .into_iter()
                                .map(|k| label(&video[k]))
                                .find(|s| !s.is_empty())
                                .unwrap_or_default();
                            let published = label(&video["publishedTimeText"]);
                            let mut thumb = thumb_url(video);
                            if thumb.is_empty() {
                                thumb = format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg");
                            }
                            out.push(SearchItem {
                                kind: "video".into(),
                                id: id.into(),
                                title,
                                author,
                                duration,
                                views,
                                published,
                                count: String::new(),
                                thumb,
                                description: extract_video_description(video),
                                is_short,
                            });
                        }
                    }
                }
                return;
            }
            if let Some(tile) = map.get("tileRenderer") {
                if find(tile, "adBadgeViewModel", 0).is_none() {
                    let ctype = tile["contentType"].as_str().unwrap_or("");
                    if ctype == "TILE_CONTENT_TYPE_PLAYLIST" {
                        if allow_playlist && !only_shorts {
                            let raw_id = tile["onSelectCommand"]["watchEndpoint"]["playlistId"]
                                .as_str()
                                .or_else(|| {
                                    tile["onSelectCommand"]["browseEndpoint"]["browseId"].as_str()
                                })
                                .unwrap_or("");
                            let id = normalize_playlist_id(raw_id).unwrap_or_default();
                            let title =
                                label(&tile["metadata"]["tileMetadataRenderer"]["title"]);
                            if !id.is_empty()
                                && !id.starts_with("RD")
                                && !title.is_empty()
                                && seen.insert(format!("playlist:{id}"))
                            {
                                let count = find(
                                    &tile["metadata"]["tileMetadataRenderer"]["lines"][0],
                                    "lineItemRenderer",
                                    0,
                                )
                                .map(|n| label(&n["text"]))
                                .unwrap_or_default();
                                out.push(SearchItem {
                                    kind: "playlist".into(),
                                    id,
                                    title,
                                    count,
                                    thumb: thumb_url(tile),
                                    ..Default::default()
                                });
                            }
                        }
                    } else if allow_video
                        && matches!(ctype, "" | "TILE_CONTENT_TYPE_VIDEO")
                    {
                        let id = find(tile, "watchEndpoint", 0)
                            .and_then(|node| node["videoId"].as_str())
                            .unwrap_or("");
                        let title = find(tile, "tileMetadataRenderer", 0)
                            .map(|node| label(&node["title"]))
                            .unwrap_or_default();
                        let author = find(tile, "lineItemRenderer", 0)
                            .map(|node| label(&node["text"]))
                            .unwrap_or_default();
                        let is_short =
                            shorts_metadata(tile, 0) || shorts_label(&title, &author);
                        if only_shorts && !is_short {
                            return;
                        }
                        if valid_id(id)
                            && !title.is_empty()
                            && seen.insert(format!("video:{id}"))
                        {
                            let mut duration = overlay_time_text(tile);
                            if duration.is_empty() && is_short {
                                duration = "Shorts".into();
                            }
                            let mut thumb = thumb_url(tile);
                            if thumb.is_empty() {
                                thumb = format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg");
                            }
                            out.push(SearchItem {
                                kind: "video".into(),
                                id: id.into(),
                                title,
                                author,
                                duration,
                                thumb,
                                is_short,
                                ..Default::default()
                            });
                        }
                    }
                }
                return;
            }
            for key in ["playlistRenderer", "gridPlaylistRenderer", "compactPlaylistRenderer"] {
                if let Some(pl) = map.get(key) {
                    if allow_playlist && !only_shorts {
                        let raw_id = pl["playlistId"]
                            .as_str()
                            .or_else(|| pl["navigationEndpoint"]["watchEndpoint"]["playlistId"].as_str())
                            .or_else(|| pl["navigationEndpoint"]["browseEndpoint"]["browseId"].as_str())
                            .unwrap_or("");
                        let id = normalize_playlist_id(raw_id).unwrap_or_default();
                        let title = text_label(&pl["title"]);
                        if !id.is_empty()
                            && !id.starts_with("RD")
                            && !title.is_empty()
                            && seen.insert(format!("playlist:{id}"))
                        {
                            let author = ["shortBylineText", "longBylineText"]
                                .into_iter()
                                .map(|k| label(&pl[k]))
                                .find(|s| !s.is_empty())
                                .unwrap_or_default();
                            let count = ["videoCountShortText", "videoCountText"]
                                .into_iter()
                                .map(|k| label(&pl[k]))
                                .find(|s| !s.is_empty())
                                .unwrap_or_default();
                            out.push(SearchItem {
                                kind: "playlist".into(),
                                id,
                                title,
                                author,
                                count,
                                thumb: thumb_url(pl),
                                ..Default::default()
                            });
                        }
                    }
                    return;
                }
            }
            if let Some(lockup) = map.get("lockupViewModel") {
                let ctype = lockup["contentType"].as_str().unwrap_or("");
                let meta = &lockup["metadata"]["lockupMetadataViewModel"];
                let title = text_label(&meta["title"]);
                let rows = meta["metadata"]["contentMetadataViewModel"]["metadataRows"]
                    .as_array();
                let mut author = String::new();
                let mut views = String::new();
                let mut published = String::new();
                if let Some(rows) = rows {
                    if let Some(first) = rows.first() {
                        author = text_label(&first["metadataParts"][0]["text"]);
                    }
                    let mut extra = rows
                        .iter()
                        .skip(1)
                        .flat_map(|r| r["metadataParts"].as_array().into_iter().flatten())
                        .map(|p| text_label(&p["text"]))
                        .filter(|s| !s.is_empty());
                    views = extra.next().unwrap_or_default();
                    published = extra.next().unwrap_or_default();
                }
                let badge = find(lockup, "thumbnailBadgeViewModel", 0)
                    .map(|b| label(&b["text"]))
                    .unwrap_or_default();
                let tap = &lockup["rendererContext"]["commandContext"]["onTap"]["innertubeCommand"];
                let watch_vid = tap["watchEndpoint"]["videoId"].as_str();
                if ctype == "LOCKUP_CONTENT_TYPE_PLAYLIST" {
                    if allow_playlist && !only_shorts {
                        let id = [
                            lockup["contentId"].as_str(),
                            tap["browseEndpoint"]["browseId"].as_str(),
                            tap["watchEndpoint"]["playlistId"].as_str(),
                        ]
                        .into_iter()
                        .flatten()
                        .find_map(normalize_playlist_id)
                        .unwrap_or_default();
                        if !id.is_empty()
                            && !id.starts_with("RD")
                            && !title.is_empty()
                            && seen.insert(format!("playlist:{id}"))
                        {
                            out.push(SearchItem {
                                kind: "playlist".into(),
                                id,
                                title,
                                author,
                                count: badge,
                                thumb: thumb_url(lockup),
                                ..Default::default()
                            });
                        }
                    }
                } else if (ctype == "LOCKUP_CONTENT_TYPE_VIDEO"
                    || (!matches!(
                        ctype,
                        "LOCKUP_CONTENT_TYPE_PLAYLIST"
                            | "LOCKUP_CONTENT_TYPE_PODCAST"
                            | "LOCKUP_CONTENT_TYPE_ALBUM"
                            | "LOCKUP_CONTENT_TYPE_CHANNEL"
                    ) && (watch_vid.is_some_and(valid_id)
                        || lockup["contentId"].as_str().is_some_and(valid_id))))
                    && allow_video
                {
                    let id = watch_vid
                        .filter(|v| valid_id(v))
                        .or_else(|| lockup["contentId"].as_str().filter(|v| valid_id(v)))
                        .unwrap_or("");
                    let is_short =
                        shorts_metadata(lockup, 0) || shorts_label(&title, &author);
                    if only_shorts && !is_short {
                        return;
                    }
                    if valid_id(id)
                        && !title.is_empty()
                        && seen.insert(format!("video:{id}"))
                    {
                        let mut thumb = thumb_url(lockup);
                        if thumb.is_empty() {
                            thumb = format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg");
                        }
                        let duration = if badge.is_empty() && is_short {
                            "Shorts".into()
                        } else {
                            badge
                        };
                        out.push(SearchItem {
                            kind: "video".into(),
                            id: id.into(),
                            title,
                            author,
                            duration,
                            views,
                            published,
                            thumb,
                            is_short,
                            ..Default::default()
                        });
                    }
                }
                return;
            }
            for (key, child) in map {
                if matches!(
                    key.as_str(),
                    "menu"
                        | "trackingParams"
                        | "loggingDirectives"
                        | "topbar"
                        | "secondaryContents"
                        | "adSlotRenderer"
                        | "promotedSparklesWebRenderer"
                        | "promotedSparklesTextSearchRenderer"
                        | "searchPyvRenderer"
                        | "inlinePlaybackEndpoint"
                        | "commandMetadata"
                        | "responseContext"
                        | "serviceTrackingParams"
                        | "header"
                        | "chipBar"
                        | "searchFilterOptionsDialogRenderer"
                        | "navigationEndpoint"
                        | "endpoint"
                ) {
                    continue;
                }
                parse_search_items(child, want_kind, out, seen, depth + 1);
            }
        }
        _ => {}
    }
}

fn collect_search_chips(
    value: &Value,
    out: &mut Vec<SearchChip>,
    seen: &mut HashSet<String>,
    depth: u8,
) {
    if out.len() >= 16 || depth >= 16 {
        return;
    }
    match value {
        Value::Array(list) => {
            for item in list {
                collect_search_chips(item, out, seen, depth + 1);
            }
        }
        Value::Object(map) => {
            if let Some(chip) = map.get("chipCloudChipRenderer") {
                let chip_label = text_label(&chip["text"]);
                let params = chip["navigationEndpoint"]["searchEndpoint"]["params"]
                    .as_str()
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let continuation = chip["navigationEndpoint"]["continuationCommand"]["token"]
                    .as_str()
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let selected = chip["isSelected"] == true;
                if !chip_label.is_empty()
                    && (selected || !params.is_empty() || !continuation.is_empty())
                    && seen.insert(chip_label.to_lowercase())
                {
                    out.push(SearchChip {
                        label: chip_label,
                        params,
                        continuation,
                        selected,
                    });
                }
                return;
            }
            for (key, child) in map {
                if matches!(
                    key.as_str(),
                    "menu" | "trackingParams" | "loggingDirectives" | "responseContext"
                ) {
                    continue;
                }
                collect_search_chips(child, out, seen, depth + 1);
            }
        }
        _ => {}
    }
}

fn parse_search_correction(value: &Value) -> Option<SearchCorrection> {
    if let Some(r) = find(value, "showingResultsForRenderer", 0) {
        let query = text_label(&r["correctedQuery"]);
        if !query.trim().is_empty() {
            return Some(SearchCorrection {
                kind: "showing_results_for".into(),
                query: query.trim().to_string(),
                original: text_label(&r["originalQuery"]).trim().to_string(),
            });
        }
    }
    if let Some(r) = find(value, "didYouMeanRenderer", 0) {
        let query = text_label(&r["correctedQuery"]);
        if !query.trim().is_empty() {
            return Some(SearchCorrection {
                kind: "did_you_mean".into(),
                query: query.trim().to_string(),
                original: String::new(),
            });
        }
    }
    None
}

fn parse_song_page(data: &Value) -> SearchPage {
    let mut page = SearchPage {
        correction: parse_search_correction(&data["contents"]),
        ..Default::default()
    };
    let Some(shelf) = data["continuationContents"].get("musicShelfContinuation")
        .or_else(|| find(&data["contents"], "musicShelfRenderer", 0))
    else { return page };
    let mut seen = HashSet::new();
    for row in shelf["contents"].as_array().into_iter().flatten() {
        let item = &row["musicResponsiveListItemRenderer"];
        // Only accept the type attached to this row's play target. Menus
        // may link to other content, including a track for a video clip.
        let Some(target) = find(&item["overlay"], "watchEndpoint", 0)
            .or_else(|| find(&item["flexColumns"][0], "watchEndpoint", 0))
        else { continue };
        if find(target, "musicVideoType", 0).and_then(Value::as_str) != Some("MUSIC_VIDEO_TYPE_ATV") {
            continue;
        }
        if let Some(mut song) = ytm_list_item(item, true, false, true)
            && target["videoId"] == song.id
            && seen.insert(song.id.clone())
        {
            song.kind = "track".into();
            page.items.push(song);
        }
    }
    page.continuation = continuation_token(&shelf["continuations"]).unwrap_or_default();
    page
}

pub(crate) fn parse_search_page(data: &Value, want_kind: &str) -> SearchPage {
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    let has_envelope = data.get("contents").is_some()
        || data.get("onResponseReceivedCommands").is_some()
        || data.get("onResponseReceivedActions").is_some();

    let mut continuation = String::new();
    let roots: Vec<&Value> = if has_envelope {
        [
            data.get("contents"),
            data.get("onResponseReceivedCommands"),
            data.get("onResponseReceivedActions"),
        ]
        .into_iter()
        .flatten()
        .collect()
    } else {
        vec![data]
    };

    for root in &roots {
        parse_search_items(root, want_kind, &mut items, &mut seen, 0);
        if continuation.is_empty()
            && let Some(tok) = continuation_token(root)
        {
            continuation = tok;
        }
    }

    let mut chips = Vec::new();
    let mut seen_chips = HashSet::new();
    if let Some(hdr) = data.get("header") {
        collect_search_chips(hdr, &mut chips, &mut seen_chips, 0);
    }
    for root in &roots {
        collect_search_chips(root, &mut chips, &mut seen_chips, 0);
    }

    let blurred = chips.iter().any(|c| {
        let lower = c.label.to_lowercase();
        (c.selected && lower.contains("размыт") && !lower.contains("без"))
            || lower.contains("без размыт")
            || lower.contains("unblur")
            || (c.selected && lower.contains("blurred") && !lower.contains("unblur"))
    });

    let correction = roots.iter().find_map(|r| parse_search_correction(r));

    SearchPage {
        items,
        continuation,
        chips,
        correction,
        blurred,
    }
}

pub(crate) fn parse_youtube_suggestions(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    let Some(start) = trimmed.find('[') else {
        return Vec::new();
    };
    let Some(end) = trimmed.rfind(']') else {
        return Vec::new();
    };
    if end <= start {
        return Vec::new();
    }
    let Ok(parsed) = serde_json::from_str::<Value>(&trimmed[start..=end]) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for entry in parsed[1].as_array().into_iter().flatten() {
        let Some(text) = entry[0].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        if seen.insert(text.to_lowercase()) {
            out.push(text.to_string());
            if out.len() >= 10 {
                break;
            }
        }
    }
    out
}
pub fn normalize_playlist_id(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(parsed) = playlist_id_from_any_url(s) {
        return Some(parsed);
    }
    let clean = s.strip_prefix("VL").filter(|rest| valid_playlist_id(rest)).unwrap_or(s);
    valid_playlist_id(clean).then(|| clean.to_string())
}

fn playlist_id_from_any_url(raw: &str) -> Option<String> {
    let url = Url::parse(raw.trim())
        .or_else(|_| Url::parse(&format!("https://{}", raw.trim())))
        .ok()?;
    if !matches!(url.scheme(), "https" | "http")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let host = url.host_str()?;
    if host != "youtube.com" && !host.ends_with(".youtube.com") && host != "youtu.be" {
        return None;
    }
    url.query_pairs()
        .find(|(k, _)| k == "list")
        .and_then(|(_, v)| {
            let trimmed = v.trim();
            let clean = trimmed.strip_prefix("VL").filter(|r| valid_playlist_id(r)).unwrap_or(trimmed);
            valid_playlist_id(clean).then(|| clean.to_string())
        })
}

pub fn valid_playlist_id(id: &str) -> bool {
    (2..=180).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}
pub fn playlist_id_from_url(raw: &str) -> Option<String> {
    let url = Url::parse(raw.trim())
        .or_else(|_| Url::parse(&format!("https://{}", raw.trim())))
        .ok()?;
    if !matches!(url.scheme(), "https" | "http")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let host = url.host_str()?;
    if host != "youtube.com" && !host.ends_with(".youtube.com") {
        return None;
    }
    let path = url.path().trim_matches('/');
    let has_v = url.query_pairs().any(|(k, v)| k == "v" && !v.is_empty());
    if path == "playlist" || (path == "watch" && !has_v) {
        return url
            .query_pairs()
            .find(|(k, v)| k == "list" && valid_playlist_id(v))
            .map(|(_, v)| v.into_owned());
    }
    None
}
fn identified(id: Option<&str>, title: String, author: String) -> Option<Track> {
    let id = id.filter(|id| valid_id(id))?;
    (!title.is_empty()).then(|| Track {
        id: id.into(),
        title,
        author,
    })
}
fn find<'a>(value: &'a Value, property: &str, depth: u8) -> Option<&'a Value> {
    if depth > 16 {
        return None;
    }
    match value {
        Value::Object(fields) => fields
            .get(property)
            .or_else(|| fields.values().find_map(|v| find(v, property, depth + 1))),
        Value::Array(items) => items.iter().find_map(|v| find(v, property, depth + 1)),
        _ => None,
    }
}
pub fn valid_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}
pub fn video_id(raw: &str) -> Option<String> {
    let url = Url::parse(raw.trim())
        .or_else(|_| Url::parse(&format!("https://{}", raw.trim())))
        .ok()?;
    if !matches!(url.scheme(), "https" | "http")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let host = url.host_str()?;
    let path = url.path().trim_matches('/');
    if host == "youtu.be" {
        return valid_id(path).then(|| path.into());
    }
    if host != "youtube.com" && !host.ends_with(".youtube.com") {
        return None;
    }
    if path == "watch" {
        return url
            .query_pairs()
            .find(|(k, v)| k == "v" && valid_id(v))
            .map(|(_, v)| v.into_owned());
    }
    let (kind, id) = path.split_once('/')?;
    (matches!(kind, "shorts" | "embed" | "live") && valid_id(id)).then(|| id.into())
}
pub fn login_required(message: &str) -> bool {
    let lower = message.to_lowercase();
    [
        "login_required",
        "age_check_required",
        "sign in",
        "войдите",
        "content_check_required",
    ]
    .iter()
    .any(|s| lower.contains(s))
}
async fn formats(
    data: &Value,
    id: &str,
    client: &'static str,
    agent: &'static str,
    prepared: Option<&Arc<Prepared>>,
    ready: Instant,
) -> Result<(Track, Stream), String> {
    let status = data["playabilityStatus"]["status"]
        .as_str()
        .ok_or("Нет статуса видео YouTube")?;
    if status != "OK" {
        let reason = label(&data["playabilityStatus"]["reason"]);
        return Err(format!("YouTube: {status} {reason}"));
    }
    let mut title = label(&data["videoDetails"]["title"]).trim().to_string();
    if title.is_empty() {
        title = label(&data["microformat"]["playerMicroformatRenderer"]["title"])
            .trim()
            .to_string();
    }
    let mut author = label(&data["videoDetails"]["author"]).trim().to_string();
    if author.is_empty() {
        author = label(&data["microformat"]["playerMicroformatRenderer"]["ownerChannelName"])
            .trim()
            .to_string();
    }
    let track = Track {
        id: id.into(),
        title,
        author,
    };
    let mut audio_pairs: Vec<(u64, u64)> = data["streamingData"]["adaptiveFormats"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| {
            item["mimeType"]
                .as_str()
                .is_some_and(|m| m.starts_with("audio/"))
        })
        .filter_map(|item| {
            let itag = item["itag"].as_u64()?;
            let rate = item["averageBitrate"]
                .as_u64()
                .or_else(|| item["bitrate"].as_u64())
                .unwrap_or(0);
            Some((itag, rate / 1000))
        })
        .collect();
    audio_pairs.sort_by_key(|&(itag, kbps)| std::cmp::Reverse((kbps, itag)));
    let mut seen_itags = HashSet::new();
    audio_pairs.retain(|(itag, _)| seen_itags.insert(*itag));
    let available_summary = audio_pairs
        .into_iter()
        .take(6)
        .map(|(itag, kbps)| format!("{itag}:{kbps}k"))
        .collect::<Vec<_>>()
        .join(", ");

    let loudness_db = data["playerConfig"]["audioConfig"]["loudnessDb"]
        .as_f64()
        .map(|v| v as f32);

    let mut candidates: Vec<_> = data["streamingData"]["adaptiveFormats"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| {
            matches!(item["itag"].as_u64(), Some(249..=251 | 774))
                && item["mimeType"]
                    .as_str()
                    .is_some_and(|m| m.starts_with("audio/webm"))
        })
        .collect();
    candidates.sort_by_key(|v| {
        let rate = v["averageBitrate"]
            .as_u64()
            .or_else(|| v["bitrate"].as_u64())
            .unwrap_or(0);
        let high_quality = v["audioQuality"].as_str() == Some("AUDIO_QUALITY_HIGH");
        std::cmp::Reverse((
            v["audioTrack"]["audioIsDefault"] != false,
            v["isDrc"] != true,
            high_quality,
            rate,
            v["itag"].as_u64(),
        ))
    });
    for item in candidates {
        let Ok(url) = link(item, prepared).await else {
            continue;
        };
        let length = item["contentLength"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .unwrap_or_default();
        let duration = item["approxDurationMs"]
            .as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or_default() as f64
            / 1000.0;
        let bitrate = item["averageBitrate"]
            .as_u64()
            .or_else(|| item["bitrate"].as_u64())
            .unwrap_or(0);
        let fmt_loudness = loudness_db.or_else(|| item["loudnessDb"].as_f64().map(|v| v as f32));
        return Ok((
            track,
            Stream {
                url,
                agent,
                client,
                length,
                duration,
                ready,
                itag: item["itag"].as_u64().unwrap(),
                bitrate,
                loudness_db: fmt_loudness,
                available_summary,
            },
        ));
    }
    Err("YouTube не вернул доступную аудиодорожку Opus".into())
}
pub(crate) fn valid_media_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(|h| h.ends_with(".googlevideo.com"))
}
async fn link(item: &Value, prepared: Option<&Arc<Prepared>>) -> Result<Url, String> {
    let query: BTreeMap<String, String> = reqwest::Url::parse(&format!(
        "https://www.youtube.com/?{}",
        item["signatureCipher"].as_str().unwrap_or("")
    ))
    .map_err(|_| "Неверная ссылка YouTube")?
    .query_pairs()
    .into_owned()
    .collect();
    let raw = item["url"]
        .as_str()
        .or_else(|| query.get("url").map(String::as_str))
        .ok_or("Нет ссылки YouTube")?;
    let mut url = Url::parse(raw).map_err(|_| "Неверная ссылка YouTube")?;
    if !valid_media_url(&url) {
        return Err("Неверный адрес аудио YouTube".into());
    }
    let signature = query.get("s").cloned().unwrap_or_default();
    let n = url
        .query_pairs()
        .find(|(k, _)| k == "n")
        .map(|(_, n)| n.into_owned())
        .unwrap_or_default();
    if signature.is_empty() && n.is_empty() {
        return Ok(url);
    }
    let prepared = prepared.ok_or("Требуется подпись плеера YouTube")?;
    let sp = query.get("sp").map(String::as_str).unwrap_or("signature");
    if !matches!(sp, "sig" | "signature") {
        return Err("Неизвестный параметр подписи YouTube".into());
    }
    let (new_sig, new_n) = prepared.decode(signature.clone(), n.clone()).await?;
    if (!signature.is_empty() && new_sig.is_empty())
        || (!n.is_empty()
            && (new_n.is_empty() || new_n == n || new_n.starts_with("enhanced_except_")))
    {
        return Err("Плеер не принял подпись YouTube".into());
    }
    let pairs: Vec<_> = url
        .query_pairs()
        .into_owned()
        .filter(|(key, _)| key != "n" && (new_sig.is_empty() || key != sp))
        .collect();
    let mut params = url.query_pairs_mut();
    params.clear().extend_pairs(pairs);
    if !new_sig.is_empty() {
        params.append_pair(sp, &new_sig);
    }
    if !new_n.is_empty() {
        params.append_pair("n", &new_n);
    }
    drop(params);
    Ok(url)
}

fn ad_wait(data: &Value) -> Duration {
    fn scan(value: &Value, total: &mut u64, depth: u8) {
        if depth > 24 || *total >= 60_000 {
            return;
        }
        match value {
            Value::Object(fields) => {
                for (key, child) in fields {
                    if key == "instreamVideoAdRenderer" {
                        let seconds = child["playerVars"].as_str().and_then(|vars| {
                            vars.split('&').find_map(|item| {
                                item.strip_prefix("length_seconds=")?.parse::<f64>().ok()
                            })
                        });
                        let delay = child["skipOffsetMilliseconds"]
                            .as_u64()
                            .or_else(|| seconds.map(|v| (v * 1000.0) as u64))
                            .unwrap_or(0);
                        *total = total.saturating_add(delay);
                    } else {
                        scan(child, total, depth + 1);
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    scan(item, total, depth + 1);
                }
            }
            _ => {}
        }
    }
    let mut total = 0;
    for (key, config, property, expected) in [
        (
            "adPlacements",
            "adPlacementConfig",
            "kind",
            "AD_PLACEMENT_KIND_START",
        ),
        (
            "adSlots",
            "adSlotMetadata",
            "triggerEvent",
            "SLOT_TRIGGER_EVENT_BEFORE_CONTENT",
        ),
    ] {
        for entry in data[key].as_array().into_iter().flatten() {
            if find(entry, config, 0).is_some_and(|metadata| metadata[property] == expected) {
                scan(entry, &mut total, 0);
            }
        }
    }
    Duration::from_millis(total.min(60_000))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{AUTHORIZATION, COOKIE, HeaderMap, HeaderName, HeaderValue};

    #[test]
    fn strip_bearer_removes_oauth_and_keeps_cookies() {
        let mut h = HeaderMap::new();
        h.insert(AUTHORIZATION, HeaderValue::from_static("Bearer ya29.test-token"));
        h.insert(HeaderName::from_static("x-test"), HeaderValue::from_static("ok"));
        strip_bearer(&mut h);
        assert!(!h.contains_key(AUTHORIZATION));
        assert_eq!(h.get("x-test").unwrap(), "ok");

        let mut cookies = HeaderMap::new();
        cookies.insert(AUTHORIZATION, HeaderValue::from_static("SAPISIDHASH 123_abc"));
        cookies.insert(COOKIE, HeaderValue::from_static("SID=abc; SAPISID=xyz"));
        strip_bearer(&mut cookies);
        assert_eq!(cookies.get(AUTHORIZATION).unwrap(), "SAPISIDHASH 123_abc");
        assert_eq!(cookies.get(COOKIE).unwrap(), "SID=abc; SAPISID=xyz");
    }

    #[test]
    fn validates_playlist_ids_urls_and_thumbnails() {
        assert!(valid_playlist_id("PL123abc_-XYZ"));
        assert!(valid_playlist_id("LM"));
        assert!(!valid_playlist_id(""));
        assert!(!valid_playlist_id("a"));
        assert!(!valid_playlist_id("PL bad/char"));

        assert_eq!(
            playlist_id_from_url("https://www.youtube.com/playlist?list=PLabc123_-").as_deref(),
            Some("PLabc123_-")
        );
        assert_eq!(
            playlist_id_from_url("https://music.youtube.com/watch?list=PLmusic99").as_deref(),
            Some("PLmusic99")
        );
        assert!(
            playlist_id_from_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PLabc123")
                .is_none()
        );
        assert!(playlist_id_from_url("https://evil.com/playlist?list=PLabc123").is_none());

        assert_eq!(
            safe_thumb("https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg"),
            "https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg"
        );
        assert_eq!(
            safe_thumb("https://yt3.googleusercontent.com/abc=s200"),
            "https://yt3.googleusercontent.com/abc=s200"
        );
        assert_eq!(safe_thumb("http://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg"), "");
        assert_eq!(safe_thumb("https://evil.example/img.jpg"), "");
        assert_eq!(safe_thumb("https://i.ytimg.com:8443/a.jpg"), "");
    }

    #[test]
    fn parses_playlists_across_tv_web_and_lockup_and_skips_rd_mixes() {
        let data = json!({
            "contents": [
                {
                    "tileRenderer": {
                        "contentType": "TILE_CONTENT_TYPE_PLAYLIST",
                        "header": {
                            "tileHeaderRenderer": {
                                "thumbnail": {"thumbnails": [{"url": "https://i.ytimg.com/vi/1/mqdefault.jpg", "width": 320}]}
                            }
                        },
                        "metadata": {
                            "tileMetadataRenderer": {
                                "title": {"simpleText": "Lo-Fi Beats"},
                                "lines": [{"lineRenderer": {"items": [{"lineItemRenderer": {"text": {"simpleText": "42 видео"}}}]}}]
                            }
                        },
                        "onSelectCommand": {"watchEndpoint": {"playlistId": "PL_tv_lofi_1"}}
                    }
                },
                {
                    "tileRenderer": {
                        "contentType": "TILE_CONTENT_TYPE_PLAYLIST",
                        "metadata": {"tileMetadataRenderer": {"title": {"simpleText": "My Mix"}}},
                        "onSelectCommand": {"watchEndpoint": {"playlistId": "RDMM123456"}}
                    }
                },
                {
                    "gridPlaylistRenderer": {
                        "playlistId": "PL_web_grid_2",
                        "title": {"runs": [{"text": "В машину"}]},
                        "videoCountShortText": {"simpleText": "18"},
                        "thumbnail": {"thumbnails": [{"url": "https://i9.ytimg.com/vi/2/mqdefault.jpg", "width": 320}]}
                    }
                },
                {
                    "playlistRenderer": {
                        "playlistId": "PL_search_3",
                        "title": {"simpleText": "Synthwave Radio"},
                        "videoCountText": {"runs": [{"text": "60 видео"}]}
                    }
                },
                {
                    "lockupViewModel": {
                        "contentType": "LOCKUP_CONTENT_TYPE_PLAYLIST",
                        "contentId": "VLPL_lockup_4",
                        "metadata": {"lockupMetadataViewModel": {"title": {"content": "Deep Focus"}}},
                        "contentImage": {
                            "collectionThumbnailViewModel": {
                                "primaryThumbnail": {
                                    "thumbnailViewModel": {
                                        "image": {"sources": [{"url": "https://i.ytimg.com/vi/3/hqdefault.jpg", "width": 480}]},
                                        "overlays": [{"thumbnailOverlayBadgeViewModel": {"thumbnailBadges": [{"thumbnailBadgeViewModel": {"text": "25 видео"}}]}}]
                                    }
                                }
                            }
                        }
                    }
                }
            ]
        });

        let parsed = parse_playlists(&data);
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].id, "PL_tv_lofi_1");
        assert_eq!(parsed[0].title, "Lo-Fi Beats");
        assert_eq!(parsed[0].count, "42 видео");
        assert_eq!(parsed[0].thumb, "https://i.ytimg.com/vi/1/mqdefault.jpg");

        assert_eq!(parsed[1].id, "PL_web_grid_2");
        assert_eq!(parsed[1].title, "В машину");
        assert_eq!(parsed[1].count, "18");

        assert_eq!(parsed[2].id, "PL_search_3");
        assert_eq!(parsed[2].count, "60 видео");

        assert_eq!(parsed[3].id, "PL_lockup_4");
        assert_eq!(parsed[3].title, "Deep Focus");
        assert_eq!(parsed[3].count, "25 видео");
        assert_eq!(parsed[3].thumb, "https://i.ytimg.com/vi/3/hqdefault.jpg");
    }

    #[test]
    fn music_queue_skips_shorts_but_keeps_short_songs() {
        let mut rows = Vec::new();
        for (i, extra) in [
            json!({"navigationEndpoint":{"reelWatchEndpoint":{}}}),
            json!({"thumbnailOverlays":[{"thumbnailOverlayTimeStatusRenderer":{"style":"SHORTS"}}]}),
            json!({"navigationEndpoint":{"commandMetadata":{"webCommandMetadata":{"url":"/shorts/demo"}}}}),
            json!({"title":{"simpleText":"Клип #Shorts"}}),
            json!({"thumbnail":{"thumbnails":[{"width":120,"height":210,"url":"https://i.ytimg.com/vi/x/1.jpg"}]}}),
            json!({"lengthSeconds":"45"}),
        ].into_iter().enumerate() {
            let mut item = json!({"videoId":format!("v{i:010}"), "title":{"simpleText":"Intro"}});
            item.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            rows.push(json!({"playlistVideoRenderer":item}));
        }
        let mut tracks = vec![];
        organic_limit(&Value::Array(rows), &mut tracks, &mut HashSet::new(), 0, 50);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "v0000000005");
    }

    #[test]
    fn parses_playlist_tracks_shelf_and_continuation() {
        let page = json!({
            "contents": {
                "twoColumnBrowseResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "sectionListRenderer": {
                                    "contents": [{
                                        "itemSectionRenderer": {
                                            "contents": [{
                                                "playlistVideoListRenderer": {
                                                    "contents": [
                                                        {
                                                            "playlistVideoRenderer": {
                                                                "videoId": "dQw4w9WgXcQ",
                                                                "title": {"runs": [{"text": "Track One"}]},
                                                                "shortBylineText": {"runs": [{"text": "Artist One"}]}
                                                            }
                                                        },
                                                        {
                                                            "continuationItemRenderer": {
                                                                "continuationEndpoint": {
                                                                    "continuationCommand": {"token": "NEXT_PAGE_TOK"}
                                                                }
                                                            }
                                                        }
                                                    ]
                                                }
                                            }]
                                        }
                                    }]
                                }
                            }
                        }
                    }]
                },
                "unrelatedShelf": {
                    "videoRenderer": {
                        "videoId": "jNQXAC9IVRw",
                        "title": {"simpleText": "Unrelated Suggestion"}
                    }
                }
            }
        });
        let shelf = browse_contents(&page);
        let mut tracks = Vec::new();
        organic_limit(shelf, &mut tracks, &mut HashSet::new(), 0, 100);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "dQw4w9WgXcQ");
        assert_eq!(tracks[0].title, "Track One");
        assert_eq!(tracks[0].author, "Artist One");
        assert_eq!(continuation_token(shelf).as_deref(), Some("NEXT_PAGE_TOK"));
    }

    #[tokio::test]
    async fn collects_playlist_tracks_past_three_browse_pages() {
        let tracks = collect_playlist_pages(
            |token: Option<String>| async move {
                let start = token.map_or(0, |t| t.parse::<usize>().unwrap());
                let mut rows: Vec<_> = (start..start + 45)
                    .map(|i| json!({"playlistVideoRenderer": {
                        "videoId": format!("v{i:010}"),
                        "title": {"simpleText": "Track"}
                    }}))
                    .collect();
                if start < 135 {
                    rows.push(json!({"continuationItemRenderer": {"continuationEndpoint": {
                        "continuationCommand": {"token": (start + 45).to_string()}
                    }}}));
                }
                Ok(match start {
                    0 => json!({"playlistVideoListRenderer": {"contents": rows}}),
                    45 => json!({"onResponseReceivedCommands": [
                        {"reloadContinuationItemsCommand": {"continuationItems": rows}}
                    ]}),
                    _ => json!({"onResponseReceivedActions": [
                        {"appendContinuationItemsAction": {"continuationItems": rows}}
                    ]}),
                })
            },
            append_browse_playlist_tracks,
        )
        .await
        .unwrap();
        assert_eq!(tracks.len(), 180);
        assert_eq!(tracks[45].id, "v0000000045");
        assert_eq!(tracks[179].id, "v0000000179");
    }

    #[tokio::test]
    async fn data_api_playlist_continues_after_filtering_and_deduplicates_between_pages() {
        let tracks = collect_playlist_pages(
            |token: Option<String>| async move {
                let (ids, next) = match token.as_deref() {
                    None => (0..50, Some("second")),
                    Some("second") => (44..45, Some("third")),
                    Some("third") => (50..70, None),
                    _ => panic!("unexpected continuation"),
                };
                let items: Vec<_> = ids
                    .map(|i| {
                        let id = format!("v{i:010}");
                        let title = if (45..50).contains(&i) { "#Shorts" } else { "Track" };
                        json!({"snippet": {
                            "title": title,
                            "resourceId": {"videoId": id}
                        }})
                    })
                    .collect();
                Ok(json!({"items": items, "nextPageToken": next}))
            },
            append_data_api_tracks,
        )
        .await
        .unwrap();
        assert_eq!(tracks.len(), 65);
        assert_eq!(tracks[44].id, "v0000000044");
        assert_eq!(tracks[45].id, "v0000000050");
    }

    #[tokio::test]
    async fn repeated_playlist_page_returns_error() {
        let result = collect_playlist_pages(
            |_| async { Ok(json!({"nextPageToken": "same"})) },
            append_data_api_tracks,
        )
        .await;
        assert_eq!(result.unwrap_err(), "YouTube повторил страницу плейлиста");
    }

    #[test]
    fn parses_account_profile_from_menu_and_accounts_list() {
        let menu = json!({
            "actions": [{
                "openPopupAction": {
                    "popup": {
                        "multiPageMenuRenderer": {
                            "header": {
                                "activeAccountHeaderRenderer": {
                                    "accountName": {"simpleText": "NewFPV"},
                                    "channelHandle": {"simpleText": "@newfpv"},
                                    "email": {"simpleText": "user@example.com"}
                                }
                            }
                        }
                    }
                }
            }]
        });
        assert_eq!(
            parse_account_profile(&menu),
            AccountProfile {
                name: "NewFPV".into(),
                handle: "@newfpv".into(),
                email: "user@example.com".into(),
            }
        );

        let accounts_list = json!({
            "contents": [{
                "accountSectionListRenderer": {
                    "contents": [
                        {
                            "accountItemRenderer": {
                                "isSelected": false,
                                "accountName": {"simpleText": "Другой канал"},
                                "accountByline": {"simpleText": "@other"}
                            }
                        },
                        {
                            "accountItemRenderer": {
                                "isSelected": true,
                                "accountName": {"runs": [{"text": "Основной канал"}]},
                                "accountByline": {"simpleText": "main@example.com"}
                            }
                        }
                    ]
                }
            }]
        });
        assert_eq!(
            parse_account_profile(&accounts_list),
            AccountProfile {
                name: "Основной канал".into(),
                handle: String::new(),
                email: "main@example.com".into(),
            }
        );

        let tv_accounts = json!({
            "contents": [{
                "accountSectionListRenderer": {
                    "contents": [{
                        "accountItemSectionRenderer": {
                            "header": {
                                "googleAccountHeaderRenderer": {
                                    "name": {"simpleText": "Alex"},
                                    "email": {"simpleText": "alex@gmail.com"}
                                }
                            },
                            "contents": [{
                                "accountItem": {
                                    "accountName": {"runs": [{"text": "Alex TV"}]},
                                    "accountByline": {"runs": [{"text": "@alextv"}]},
                                    "isSelected": true
                                }
                            }]
                        }
                    }]
                }
            }]
        });
        assert_eq!(
            parse_account_profile(&tv_accounts),
            AccountProfile {
                name: "Alex".into(),
                handle: "@alextv".into(),
                email: "alex@gmail.com".into(),
            }
        );
    }

    #[test]
    fn encodes_youtube_search_filter_params() {
        let f = |kind: &str, sort: &str, date: &str, duration: &str, live: bool| SearchFilter {
            kind: kind.into(),
            sort: sort.into(),
            date: date.into(),
            duration: duration.into(),
            live,
            ..Default::default()
        };
        assert_eq!(encode_search_params(&f("all", "relevance", "", "", false)), None);
        assert_eq!(
            encode_search_params(&f("video", "relevance", "", "", false)).as_deref(),
            Some("EgIQAQ==")
        );
        assert_eq!(
            encode_search_params(&f("shorts", "relevance", "", "", false)).as_deref(),
            Some("EgIQCQ==")
        );
        assert_eq!(
            encode_search_params(&f("playlist", "relevance", "", "", false)).as_deref(),
            Some("EgIQAw==")
        );
        assert_eq!(
            encode_search_params(&SearchFilter {
                hd: true,
                ..Default::default()
            })
            .as_deref(),
            Some("EgIgAQ==")
        );
        assert_eq!(
            encode_search_params(&SearchFilter {
                subtitles: true,
                ..Default::default()
            })
            .as_deref(),
            Some("EgIoAQ==")
        );
        assert_eq!(
            encode_search_params(&SearchFilter {
                kind: "video".into(),
                raw_params: "CHIP_RAW_PARAM".into(),
                ..Default::default()
            })
            .as_deref(),
            Some("CHIP_RAW_PARAM")
        );
        assert_eq!(
            encode_search_params(&f("all", "date", "", "", false)).as_deref(),
            Some("CAI=")
        );
        assert_eq!(
            encode_search_params(&f("all", "views", "", "", false)).as_deref(),
            Some("CAM=")
        );
        assert_eq!(
            encode_search_params(&f("all", "relevance", "today", "", false)).as_deref(),
            Some("EgIIAg==")
        );
        assert_eq!(
            encode_search_params(&f("all", "relevance", "", "short", false)).as_deref(),
            Some("EgIYAQ==")
        );
        assert_eq!(
            encode_search_params(&f("all", "relevance", "", "long", false)).as_deref(),
            Some("EgIYAg==")
        );
        assert_eq!(
            encode_search_params(&f("all", "relevance", "", "medium", false)).as_deref(),
            Some("EgIYAw==")
        );
        assert_eq!(
            encode_search_params(&f("all", "relevance", "", "", true)).as_deref(),
            Some("EgJAAQ==")
        );
        assert!(
            encode_search_params(&f("video", "views", "week", "medium", false)).is_some()
        );
        assert_eq!(
            encode_search_params(&f("playlist", "relevance", "", "short", true)).as_deref(),
            Some("EgIQAw==")
        );
    }

    #[tokio::test]
    async fn parses_search_items_and_microformat_title_fallback() {
        let search_resp = json!({
            "contents": [
                {
                    "videoRenderer": {
                        "videoId": "dQw4w9WgXcQ",
                        "title": {"runs": [{"text": "Never Gonna Give You Up"}]},
                        "ownerText": {"runs": [{"text": "Rick Astley"}]},
                        "lengthText": {"simpleText": "3:33"},
                        "shortViewCountText": {"simpleText": "1.5B views"},
                        "publishedTimeText": {"simpleText": "15 years ago"},
                        "thumbnail": {"thumbnails": [{"url": "https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg", "width": 320}]}
                    }
                },
                {
                    "playlistRenderer": {
                        "playlistId": "PL_mix_123",
                        "title": {"simpleText": "80s Classics"},
                        "longBylineText": {"simpleText": "Curator"},
                        "videoCountShortText": {"simpleText": "50"}
                    }
                }
            ]
        });

        let mut vids = Vec::new();
        parse_search_items(&search_resp, "video", &mut vids, &mut HashSet::new(), 0);
        assert_eq!(vids.len(), 1);
        assert_eq!(vids[0].id, "dQw4w9WgXcQ");
        assert_eq!(vids[0].duration, "3:33");
        assert_eq!(vids[0].views, "1.5B views");

        let mut all = Vec::new();
        parse_search_items(&search_resp, "all", &mut all, &mut HashSet::new(), 0);
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].kind, "playlist");
        assert_eq!(all[1].count, "50");

        let player_resp = json!({
            "playabilityStatus": {"status": "OK"},
            "videoDetails": {"title": "", "author": ""},
            "microformat": {
                "playerMicroformatRenderer": {
                    "title": {"simpleText": "ЗОМБИ (feat. DK, Серёга Пират)"},
                    "ownerChannelName": "Джарахов"
                }
            },
            "streamingData": {
                "adaptiveFormats": [{
                    "itag": 251,
                    "mimeType": "audio/webm; codecs=\"opus\"",
                    "url": "https://rr1---sn-test.googlevideo.com/videoplayback",
                    "approxDurationMs": "317000"
                }]
            }
        });
        let (track, stream) = formats(&player_resp, "s0lMgCAmlgY", "ANDROID_VR", "vr", None, Instant::now())
            .await
            .unwrap();
        assert_eq!(track.title, "ЗОМБИ (feat. DK, Серёга Пират)");
        assert_eq!(track.author, "Джарахов");
        assert!((stream.duration - 317.0).abs() < 0.01);
    }

    #[test]
    fn parse_related_response_prefers_music_mix_and_keeps_videos_for_non_music() {
        let music_resp = json!({
            "contents": {
                "twoColumnWatchNextResults": {
                    "playlist": {
                        "playlist": {
                            "contents": [
                                {"playlistPanelVideoRenderer": {"videoId": "seed0000001", "title": {"simpleText": "Current Song"}, "longBylineText": {"runs": [{"text": "Artist A"}]}}},
                                {"playlistPanelVideoRenderer": {"videoId": "mix00000002", "title": {"simpleText": "Next Track 1"}, "longBylineText": {"runs": [{"text": "Artist A"}]}}},
                                {"playlistPanelVideoRenderer": {"videoId": "mix00000003", "title": {"simpleText": "Next Track 2"}, "longBylineText": {"runs": [{"text": "Artist B"}]}}}
                            ]
                        }
                    },
                    "secondaryResults": {
                        "secondaryResults": {
                            "results": [
                                {"compactVideoRenderer": {"videoId": "vid00000004", "title": {"simpleText": "Non-music interview"}, "shortBylineText": {"simpleText": "Talk Channel"}}}
                            ]
                        }
                    }
                }
            }
        });
        let music_related = parse_related_response(&music_resp, "seed0000001");
        assert_eq!(
            music_related
                .iter()
                .map(|t| t.id.as_str())
                .collect::<Vec<_>>(),
            vec!["mix00000002", "mix00000003"]
        );

        let video_resp = json!({
            "contents": {
                "twoColumnWatchNextResults": {
                    "secondaryResults": {
                        "secondaryResults": {
                            "results": [
                                {"compactVideoRenderer": {"videoId": "vid00000010", "title": {"simpleText": "Vlog episode 1"}, "shortBylineText": {"simpleText": "Blogger"}}},
                                {"compactVideoRenderer": {"videoId": "mus00000011", "title": {"simpleText": "Random Song"}, "shortBylineText": {"simpleText": "Artist - Topic"}}},
                                {"compactVideoRenderer": {"videoId": "vid00000012", "title": {"simpleText": "Tech Review"}, "shortBylineText": {"simpleText": "Reviewer"}}},
                                {"compactVideoRenderer": {"videoId": "vid00000013", "title": {"simpleText": "Podcast #5"}, "shortBylineText": {"simpleText": "Host"}}}
                            ]
                        }
                    }
                }
            }
        });
        let video_related = parse_related_response(&video_resp, "seedvid0001");
        assert_eq!(
            video_related
                .iter()
                .map(|t| t.id.as_str())
                .collect::<Vec<_>>(),
            vec!["vid00000010", "vid00000012", "vid00000013"]
        );
    }

    #[test]
    fn normalizes_youtube_playlist_ids_from_vl_and_urls() {
        assert_eq!(normalize_playlist_id("PL123456").as_deref(), Some("PL123456"));
        assert_eq!(normalize_playlist_id("VLPL123456").as_deref(), Some("PL123456"));
        assert_eq!(normalize_playlist_id("VLLM").as_deref(), Some("LM"));
        assert_eq!(normalize_playlist_id("WL").as_deref(), Some("WL"));
        assert_eq!(
            normalize_playlist_id("https://www.youtube.com/playlist?list=VLOLAK5uy_abc123").as_deref(),
            Some("OLAK5uy_abc123")
        );
        assert_eq!(
            normalize_playlist_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PLxyz_99").as_deref(),
            Some("PLxyz_99")
        );
        assert_eq!(normalize_playlist_id("https://youtu.be/dQw4w9WgXcQ?list=PL999").as_deref(), Some("PL999"));
        assert_eq!(normalize_playlist_id("   "), None);
    }

    #[tokio::test]
    async fn formats_prefers_high_quality_opus_and_captures_loudness_and_studio_search() {
        let player_resp = json!({
            "playabilityStatus": {"status": "OK"},
            "videoDetails": {"title": "Track", "author": "Artist - Topic"},
            "playerConfig": {"audioConfig": {"loudnessDb": -4.2}},
            "streamingData": {
                "adaptiveFormats": [
                    {
                        "itag": 251,
                        "mimeType": "audio/webm; codecs=\"opus\"",
                        "averageBitrate": 134000,
                        "audioQuality": "AUDIO_QUALITY_MEDIUM",
                        "url": "https://rr1---sn-test.googlevideo.com/med",
                        "approxDurationMs": "120000"
                    },
                    {
                        "itag": 774,
                        "mimeType": "audio/webm; codecs=\"opus\"",
                        "averageBitrate": 256000,
                        "audioQuality": "AUDIO_QUALITY_HIGH",
                        "url": "https://rr1---sn-test.googlevideo.com/hi",
                        "approxDurationMs": "120000"
                    }
                ]
            }
        });
        let (_track, stream) = formats(&player_resp, "id123456789", "TVHTML5", "tv", None, Instant::now())
            .await
            .unwrap();
        assert_eq!(stream.itag, 774);
        assert_eq!(stream.bitrate, 256000);
        assert_eq!(stream.loudness_db, Some(-4.2));
        assert!(stream.available_summary.contains("774:256k"));
        assert!(stream.available_summary.contains("251:134k"));

        let mut search_list = vec![
            Track { id: "a".into(), title: "Группа крови live на концерте".into(), author: "FanChannel".into() },
            Track { id: "b".into(), title: "Группа крови".into(), author: "Кино - Topic".into() },
        ];
        promote_studio_audio("Кино Группа крови", &mut search_list);
        assert_eq!(search_list[0].id, "b");
    }

    #[test]
    fn player_bodies_set_age_flags_and_vr_search_parses_compact_videos() {
        let vr_no_vis = vr_player_body("YUFHZjJ3Lp0", "");
        assert_eq!(vr_no_vis["contentCheckOk"], true);
        assert_eq!(vr_no_vis["racyCheckOk"], true);
        assert!(vr_no_vis["context"]["client"].get("visitorData").is_none());

        let vr_vis = vr_player_body("YUFHZjJ3Lp0", "vis123");
        assert_eq!(vr_vis["context"]["client"]["visitorData"], "vis123");

        let tv = tv_player_body("YUFHZjJ3Lp0", "vis123", 20800);
        assert_eq!(tv["contentCheckOk"], true);
        assert_eq!(tv["racyCheckOk"], true);
        assert_eq!(tv["context"]["client"]["visitorData"], "vis123");
        assert_eq!(
            tv["playbackContext"]["contentPlaybackContext"]["signatureTimestamp"],
            20800
        );

        let vr_search_resp = json!({
            "contents": {
                "sectionListRenderer": {
                    "contents": [{
                        "itemSectionRenderer": {
                            "contents": [{
                                "compactVideoRenderer": {
                                    "videoId": "YUFHZjJ3Lp0",
                                    "title": {"runs": [{"text": "Ida Galich - Частушки"}]},
                                    "shortBylineText": {"runs": [{"text": "Galich Ida"}]}
                                }
                            }]
                        }
                    }]
                }
            }
        });
        let mut tracks = Vec::new();
        organic(&vr_search_resp["contents"], &mut tracks, &mut HashSet::new(), 0);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "YUFHZjJ3Lp0");
        assert_eq!(tracks[0].title, "Ida Galich - Частушки");
        assert_eq!(tracks[0].author, "Galich Ida");
    }

    #[test]
    fn parses_ytm_search_and_tv_search_items_and_age_gate() {
        let ytm = json!({
            "contents": {
                "tabbedSearchResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "sectionListRenderer": {
                                    "contents": [
                                        {
                                            "musicCardShelfRenderer": {
                                                "title": {"runs": [{"text": "Отъеби меня скорей", "navigationEndpoint": {"watchEndpoint": {"videoId": "348oT0TRygA"}}}]},
                                                "subtitle": {"runs": [{"text": "Композиция • НЕЙРО ЕБАНЬКО • 4:39"}]},
                                                "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [{"url": "https://yt3.googleusercontent.com/cover1=w120-h120", "width": 120}]}}},
                                                "contents": [{
                                                    "musicResponsiveListItemRenderer": {
                                                        "playlistItemData": {"videoId": "MONe1D1azLg"},
                                                        "flexColumns": [
                                                            {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Ебанько - отъеби меня скорей"}]}}},
                                                            {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Видео • AS • 283 тыс. просмотров • 2:05"}]}}}
                                                        ]
                                                    }
                                                }]
                                            }
                                        },
                                        {
                                            "itemSectionRenderer": {
                                                "contents": [
                                                    {
                                                        "musicResponsiveListItemRenderer": {
                                                            "playlistItemData": {"videoId": "Short123456"},
                                                            "flexColumns": [
                                                                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Clip #shorts"}]}}},
                                                                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Видео • User"}]}}}
                                                            ]
                                                        }
                                                    },
                                                    {
                                                        "musicResponsiveListItemRenderer": {
                                                            "navigationEndpoint": {"browseEndpoint": {"browseId": "VLPL_ytm_mix"}},
                                                            "flexColumns": [
                                                                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Хиты Ебанько"}]}}},
                                                                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Плейлист • Куратор • 120 просмотров"}]}}}
                                                            ]
                                                        }
                                                    }
                                                ]
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }]
                }
            }
        });

        let mut tracks = Vec::new();
        organic(&ytm["contents"], &mut tracks, &mut HashSet::new(), 0);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].id, "348oT0TRygA");
        assert_eq!(tracks[0].author, "НЕЙРО ЕБАНЬКО");
        assert_eq!(tracks[1].id, "MONe1D1azLg");
        assert_eq!(tracks[1].author, "AS");

        let mut all = Vec::new();
        parse_search_items(&ytm["contents"], "all", &mut all, &mut HashSet::new(), 0);
        assert_eq!(all.len(), 4);
        assert_eq!(all[0].duration, "4:39");
        assert_eq!(all[0].thumb, "https://yt3.googleusercontent.com/cover1=w120-h120");
        assert_eq!(all[1].views, "283 тыс. просмотров");
        assert_eq!(all[1].duration, "2:05");
        assert_eq!(all[2].id, "Short123456");
        assert!(all[2].is_short);
        assert_eq!(all[3].kind, "playlist");
        assert_eq!(all[3].id, "PL_ytm_mix");

        let tv_and_vr = json!({
            "contents": [
                {
                    "tileRenderer": {
                        "contentType": "TILE_CONTENT_TYPE_VIDEO",
                        "metadata": {
                            "tileMetadataRenderer": {
                                "title": {"simpleText": "TV Track"},
                                "lines": [{"lineRenderer": {"items": [{"lineItemRenderer": {"text": {"simpleText": "TV Author"}}}]}}]
                            }
                        },
                        "onSelectCommand": {"watchEndpoint": {"videoId": "tvVid123456"}}
                    }
                },
                {
                    "compactVideoRenderer": {
                        "videoId": "vrVid123456",
                        "title": {"runs": [{"text": "VR Track"}]},
                        "shortBylineText": {"simpleText": "VR Author"},
                        "lengthText": {"simpleText": "3:10"}
                    }
                }
            ]
        });
        let mut tv_items = Vec::new();
        parse_search_items(&tv_and_vr["contents"], "video", &mut tv_items, &mut HashSet::new(), 0);
        assert_eq!(tv_items.len(), 2);
        assert_eq!(tv_items[0].id, "tvVid123456");
        assert_eq!(tv_items[0].author, "TV Author");
        assert_eq!(tv_items[1].id, "vrVid123456");
        assert_eq!(tv_items[1].duration, "3:10");

        let gated = json!({"contents": {"twoColumnSearchResultsRenderer": {"primaryContents": {"sectionListRenderer": {"contents": [{"itemSectionRenderer": {"contents": [{"backgroundPromoRenderer": {"title": {"runs": [{"text": "Подтвердите свой возраст"}]}}}]}}]}}}}});
        assert!(is_age_gated_search(&gated));
        assert!(!is_age_gated_search(&ytm));
    }

    #[test]
    fn parses_one_to_one_youtube_search_page_chips_shorts_typos_and_suggest() {
        let page_json = json!({
            "header": {
                "searchHeaderRenderer": {
                    "chipBar": {
                        "chipCloudRenderer": {
                            "chips": [
                                {"chipCloudChipRenderer": {"text": {"simpleText": "С размытием"}, "isSelected": true}},
                                {"chipCloudChipRenderer": {"text": {"simpleText": "Без размытия"}, "isSelected": false, "navigationEndpoint": {"continuationCommand": {"token": "UNBLUR_TOK"}}}},
                                {"chipCloudChipRenderer": {"text": {"simpleText": "Видео"}, "isSelected": false, "navigationEndpoint": {"searchEndpoint": {"params": "EgIQAQ=="}}}}
                            ]
                        }
                    }
                }
            },
            "contents": {
                "twoColumnSearchResultsRenderer": {
                    "primaryContents": {
                        "sectionListRenderer": {
                            "contents": [
                                {
                                    "itemSectionRenderer": {
                                        "contents": [
                                            {
                                                "showingResultsForRenderer": {
                                                    "correctedQuery": {"runs": [{"text": "моргенштерн", "italics": true}]},
                                                    "originalQuery": {"simpleText": "моргенштрен"}
                                                }
                                            },
                                            {
                                                "shelfRenderer": {
                                                    "content": {
                                                        "verticalListRenderer": {
                                                            "items": [{
                                                                "expandedShelfContentsRenderer": {
                                                                    "items": [{
                                                                        "gridVideoRenderer": {
                                                                            "videoId": "gridVid1234",
                                                                            "title": {"simpleText": "Grid Result"},
                                                                            "shortBylineText": {"simpleText": "Channel A"},
                                                                            "lengthText": {"simpleText": "1:02"}
                                                                        }
                                                                    }]
                                                                }
                                                            }]
                                                        }
                                                    }
                                                }
                                            },
                                            {
                                                "gridShelfViewModel": {
                                                    "contents": [{
                                                        "shortsLockupViewModel": {
                                                            "entityId": "shorts-shelf-item-shrtVid1234",
                                                            "onTap": {"innertubeCommand": {"reelWatchEndpoint": {"videoId": "shrtVid1234"}}},
                                                            "overlayMetadata": {
                                                                "primaryText": {"content": "Короткий ролик"},
                                                                "secondRow": {"metadataParts": [{"text": {"content": "12 тыс. просмотров · 1 день назад"}}]}
                                                            }
                                                        }
                                                    }]
                                                }
                                            },
                                            {
                                                "videoWithContextRenderer": {
                                                    "videoId": "ctxVid12345",
                                                    "headline": {"simpleText": ""},
                                                    "title": {"runs": [{"text": "Mobile Web Video"}]},
                                                    "shortBylineText": {"runs": [{"text": "Author M"}]},
                                                    "lengthText": {"simpleText": "0:21"}
                                                }
                                            }
                                        ]
                                    }
                                },
                                {
                                    "continuationItemRenderer": {
                                        "continuationEndpoint": {"continuationCommand": {"token": "PAGE_2_TOKEN"}}
                                    }
                                }
                            ]
                        }
                    }
                }
            }
        });

        let page = parse_search_page(&page_json, "all");
        assert!(page.blurred);
        assert_eq!(page.continuation, "PAGE_2_TOKEN");
        assert_eq!(page.chips.len(), 3);
        assert_eq!(page.chips[1].label, "Без размытия");
        assert_eq!(page.chips[1].continuation, "UNBLUR_TOK");
        assert_eq!(page.chips[2].params, "EgIQAQ==");
        let corr = page.correction.as_ref().unwrap();
        assert_eq!(corr.kind, "showing_results_for");
        assert_eq!(corr.query, "моргенштерн");
        assert_eq!(corr.original, "моргенштрен");

        assert_eq!(page.items.len(), 3);
        assert_eq!(page.items[0].id, "gridVid1234");
        assert_eq!(page.items[0].duration, "1:02");
        assert_eq!(page.items[1].id, "shrtVid1234");
        assert!(page.items[1].is_short);
        assert_eq!(page.items[1].duration, "Shorts");
        assert_eq!(page.items[1].views, "12 тыс. просмотров");
        assert_eq!(page.items[1].published, "1 день назад");
        assert_eq!(page.items[2].id, "ctxVid12345");

        let shorts_only = parse_search_page(&page_json, "shorts");
        assert_eq!(shorts_only.items.len(), 1);
        assert_eq!(shorts_only.items[0].id, "shrtVid1234");

        let did_you_mean = json!({
            "onResponseReceivedCommands": [{
                "reloadContinuationItemsCommand": {
                    "continuationItems": [
                        {"didYouMeanRenderer": {"correctedQuery": {"runs": [{"text": "правильный запрос"}]}}},
                        {"lockupViewModel": {
                            "contentId": "lkpVid12345",
                            "metadata": {"lockupMetadataViewModel": {"title": {"content": "Reloaded Video"}}},
                            "rendererContext": {"commandContext": {"onTap": {"innertubeCommand": {"watchEndpoint": {"videoId": "lkpVid12345"}}}}}
                        }},
                        {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "PAGE_3_TOK"}}}}
                    ]
                }
            }]
        });
        let reloaded = parse_search_page(&did_you_mean, "video");
        assert_eq!(reloaded.items.len(), 1);
        assert_eq!(reloaded.items[0].id, "lkpVid12345");
        assert_eq!(reloaded.continuation, "PAGE_3_TOK");
        assert_eq!(reloaded.correction.unwrap().kind, "did_you_mean");

        let jsonp = r#"window.google.ac.h(["зима",[["зима в сердце",0,[512]],["зима в сердце караоке",0,[]],["зима в сердце",0,[]]]])"#;
        assert_eq!(
            parse_youtube_suggestions(jsonp),
            vec!["зима в сердце", "зима в сердце караоке"]
        );
    }

    #[test]
    fn songs_use_the_play_target_and_keep_only_unique_tracks_on_both_pages() {
        let row = |id: &str, title: &str, kind: &str| json!({"musicResponsiveListItemRenderer": {
            "playlistItemData":{"videoId":id},
            "overlay":{"playNavigationEndpoint":{"watchEndpoint":{"videoId":id,
                "watchEndpointMusicSupportedConfigs":{"watchEndpointMusicConfig":{"musicVideoType":kind}}
            }}},
            "flexColumns":[
                {"musicResponsiveListItemFlexColumnRenderer":{"text":{"runs":[{"text":title}]}}},
                {"musicResponsiveListItemFlexColumnRenderer":{"text":{"runs":[{"text":"Исполнитель • 0:42"}]}}}
            ],
            "menu":{"musicVideoType":"MUSIC_VIDEO_TYPE_ATV"}
        }});
        let song = row("abc01234567", "Песня", "MUSIC_VIDEO_TYPE_ATV");
        let shelf = json!({"contents":[
            song, song,
            row("vid01234567", "Official Audio", "MUSIC_VIDEO_TYPE_OMV"),
            row("pod01234567", "Подкаст", "MUSIC_VIDEO_TYPE_PODCAST_EPISODE"),
            row("sht01234567", "#Shorts", "MUSIC_VIDEO_TYPE_ATV"),
            row("unk01234567", "Ролик", ""),
            {"videoRenderer":{"videoId":"def01234567"}},
            {"playlistRenderer":{"playlistId":"PL12345"}}
        ],"continuations":[{"nextContinuationData":{"continuation":"page2"}}]});
        for data in [json!({"contents":{"musicShelfRenderer":shelf}}),
                     json!({"continuationContents":{"musicShelfContinuation":shelf}})] {
            let page = parse_song_page(&data);
            assert_eq!(page.items.len(), 1);
            assert_eq!(page.items[0].kind, "track");
            assert_eq!(page.items[0].duration, "0:42");
            assert_eq!(page.continuation, "page2");
            assert!(page.chips.is_empty());
        }
        assert!(parse_song_page(&json!({"contents":{"videoRenderer":{}}})).items.is_empty());
    }

    #[tokio::test]
    #[ignore = "live YouTube Music search verification"]
    async fn live_song_search_and_continuation() {
        let dir = std::env::temp_dir().join("jarvis-yt-song-test");
        let _ = std::fs::create_dir_all(&dir);
        let host = Arc::new(Host::new(Arc::new(|_, _| Box::pin(async { Ok(json!({})) })), dir));
        let remote = Remote::new(host);
        let query = std::env::var("YAJARVIS_YT_TEST_QUERY").unwrap_or_else(|_| "Queen".into());
        let first = remote.search_songs(&query, "").await.unwrap();
        assert!(!first.continuation.is_empty());
        let second = remote.search_songs(&query, &first.continuation).await.unwrap();
        for page in [&first, &second] {
            assert!(!page.items.is_empty());
            assert!(page.items.iter().all(|i| i.kind == "track" && !i.is_short && !i.title.is_empty()));
        }
        assert!(second.items.iter().any(|i| !first.items.iter().any(|f| f.id == i.id)));
    }

    #[tokio::test]
    #[ignore = "live YouTube search verification"]
    async fn live_search_sensitive_query_and_pagination_and_suggest() {
        let dir = std::env::temp_dir().join("jarvis-yt-live-search-test");
        let _ = std::fs::create_dir_all(&dir);
        let host = Arc::new(Host::new(Arc::new(|_, _| Box::pin(async { Ok(json!({})) })), dir));
        let remote = Remote::new(host);

        // Keep individual search reports out of the public test fixtures.
        // YouTube results depend on region and change over time.
        let query = std::env::var("YAJARVIS_YT_TEST_QUERY").unwrap_or_else(|_| "lofi radio".into());
        let page = remote
            .search_filtered(
                &query,
                &SearchFilter { kind: "all".into(), ..Default::default() },
                HeaderMap::new(),
            )
            .await
            .unwrap();
        assert!(page.items.iter().any(|item| item.kind == "video"));
        if let Ok(expected) = std::env::var("YAJARVIS_YT_TEST_IDS") {
            for id in expected.split_whitespace() {
                assert!(page.items.iter().any(|item| item.id == id), "missing expected video");
            }
        }

        let normal = remote
            .search_filtered(
                "lofi hip hop",
                &SearchFilter { kind: "video".into(), ..Default::default() },
                HeaderMap::new(),
            )
            .await
            .unwrap();
        assert!(!normal.items.is_empty());
        assert!(!normal.continuation.is_empty());
        assert!(!normal.chips.is_empty());

        let page2 = remote
            .search_filtered(
                "lofi hip hop",
                &SearchFilter { kind: "video".into(), continuation: normal.continuation, ..Default::default() },
                HeaderMap::new(),
            )
            .await
            .unwrap();
        assert!(!page2.items.is_empty());

        let sugg = remote.suggest("зима в сердце").await.unwrap();
        assert!(!sugg.is_empty());
    }
}
