//! Bounded byte-range input and Opus decoding for YouTube's WebM audio.
use crate::remote::Stream;
use jarvis_home_common::bytes;
use libopus_sys as opus;
use reqwest::{Client, StatusCode};
use std::{
    io,
    path::{Path, PathBuf},
    process::Stdio,
    ptr::NonNull,
    time::{Duration, Instant},
};
use tokio::io::AsyncWriteExt;

const FIRST_CHUNK: u64 = 64 << 10;
const CHUNK: u64 = 256 << 10;
const PREFETCH_CHUNKS: usize = 4;
const CLUSTER: u32 = 0x1f43b675;
const SAMPLE_RATE: usize = 48_000;
const CHANNELS: usize = 2;
const MAX_FRAME_SAMPLES: usize = 5760;
const BYTES_PER_SEC: f64 = (SAMPLE_RATE * CHANNELS * 2) as f64;

struct Input {
    rx: tokio::sync::mpsc::Receiver<io::Result<Vec<u8>>>,
    task: tokio::task::JoinHandle<()>,
    data: Vec<u8>,
    index: usize,
    eof: bool,
}

impl Drop for Input {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn send_err(tx: &tokio::sync::mpsc::Sender<io::Result<Vec<u8>>>, err: io::Error) {
    let _ = tx.send(Err(err)).await;
}

async fn prefetch(
    client: Client,
    mut stream: Stream,
    mut pos: u64,
    tx: tokio::sync::mpsc::Sender<io::Result<Vec<u8>>>,
) {
    let mut total = stream.length;
    let mut chunk = CHUNK;
    let mut first = true;
    while (total == 0 || pos < total) && !tx.is_closed() {
        let mut want = if first { FIRST_CHUNK.min(chunk) } else { chunk };
        let mut last = io::Error::other("YouTube не отдал звук");
        let mut fetched = false;
        for retry in 0..4 {
            let mut redirects = 0u8;
            loop {
                let end = if total == 0 {
                    pos + want - 1
                } else {
                    (pos + want - 1).min(total - 1)
                };
                let response = client
                    .get(stream.url.clone())
                    .header("User-Agent", stream.agent)
                    .header("Range", format!("bytes={pos}-{end}"))
                    .send()
                    .await;
                match response {
                    Ok(response) if response.status().is_redirection() => {
                        let Some(location) = response
                            .headers()
                            .get(reqwest::header::LOCATION)
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| stream.url.join(s).ok())
                            .filter(crate::remote::valid_media_url)
                        else {
                            return send_err(
                                &tx,
                                io::Error::other("Неверное перенаправление аудио YouTube"),
                            )
                            .await;
                        };
                        redirects += 1;
                        if redirects > 5 {
                            return send_err(
                                &tx,
                                io::Error::other("Слишком много перенаправлений аудио YouTube"),
                            )
                            .await;
                        }
                        stream.url = location;
                        continue;
                    }
                    Ok(response)
                        if response.status() == StatusCode::FORBIDDEN && want > 64 << 10 =>
                    {
                        chunk = want / 2;
                        want = chunk;
                        first = false;
                        continue;
                    }
                    Ok(response) if response.status() == StatusCode::PARTIAL_CONTENT => {
                        let Some((start, last_byte, content_total)) = content_range(&response)
                            .filter(|&(start, last, total)| {
                                start == pos && (start..=end).contains(&last) && total > last
                            })
                        else {
                            return send_err(&tx, invalid("Неверный диапазон аудио YouTube"))
                                .await;
                        };
                        if total != 0 && total != content_total {
                            return send_err(&tx, invalid("Размер аудио YouTube изменился"))
                                .await;
                        }
                        match bytes(response, want as usize).await {
                            Ok(data) if data.len() as u64 == last_byte - start + 1 => {
                                total = content_total;
                                pos += data.len() as u64;
                                first = false;
                                if tx.send(Ok(data)).await.is_err() {
                                    return;
                                }
                                fetched = true;
                                break;
                            }
                            _ => {
                                last = io::Error::other("Соединение с аудио YouTube оборвалось");
                                break;
                            }
                        }
                    }
                    Ok(response) if response.status() == StatusCode::OK && pos == 0 => {
                        let data = match bytes(response, want.max(CHUNK) as usize).await {
                            Ok(data) => data,
                            Err(e) => return send_err(&tx, io::Error::other(e)).await,
                        };
                        if total != 0 && total != data.len() as u64 {
                            return send_err(&tx, invalid("Неполный ответ YouTube")).await;
                        }
                        if !data.is_empty() {
                            let _ = tx.send(Ok(data)).await;
                        }
                        return;
                    }
                    Ok(response) => {
                        let status = response.status();
                        last = io::Error::other(format!("YouTube не отдал звук ({status})"));
                        if !status.is_server_error() {
                            return send_err(&tx, last).await;
                        }
                        break;
                    }
                    Err(_) => {
                        last = io::Error::other("Соединение с аудио YouTube оборвалось");
                        break;
                    }
                }
            }
            if fetched {
                break;
            }
            if retry < 3 {
                tokio::time::sleep(Duration::from_millis(250 * (retry + 1))).await;
            }
        }
        if !fetched {
            return send_err(&tx, last).await;
        }
    }
}

impl Input {
    fn new(client: Client, stream: Stream, pos: u64) -> Self {
        let (tx, rx) = tokio::sync::mpsc::channel(PREFETCH_CHUNKS);
        let task = tokio::spawn(prefetch(client, stream, pos, tx));
        Self {
            rx,
            task,
            data: Vec::new(),
            index: 0,
            eof: false,
        }
    }

    async fn refill(&mut self) -> io::Result<bool> {
        if self.index < self.data.len() {
            return Ok(true);
        }
        if self.eof {
            return Ok(false);
        }
        match self.rx.recv().await {
            Some(Ok(data)) => {
                self.data = data;
                self.index = 0;
                Ok(!self.data.is_empty())
            }
            Some(Err(err)) => {
                self.eof = true;
                Err(err)
            }
            None => {
                self.eof = true;
                Ok(false)
            }
        }
    }

    async fn byte(&mut self) -> io::Result<Option<u8>> {
        if !self.refill().await? {
            return Ok(None);
        }
        let byte = self.data[self.index];
        self.index += 1;
        Ok(Some(byte))
    }

    async fn take(&mut self, mut len: u64, mut out: Option<&mut [u8]>) -> io::Result<()> {
        while len > 0 {
            if !self.refill().await? {
                return Err(truncated());
            }
            let n = len.min((self.data.len() - self.index) as u64) as usize;
            let end = self.index + n;
            if let Some(buf) = out.take() {
                let (head, tail) = buf.split_at_mut(n);
                head.copy_from_slice(&self.data[self.index..end]);
                out = Some(tail);
            }
            self.index = end;
            len -= n as u64;
        }
        Ok(())
    }

    async fn vint(&mut self, first: u8, id: bool) -> io::Result<(u64, bool)> {
        let n = first.leading_zeros() + 1;
        if n > 8 || (id && n > 4) {
            return Err(invalid("Неверный элемент WebM"));
        }
        let mut value = u64::from(if id {
            first
        } else {
            first & (0xffu16 >> n) as u8
        });
        for _ in 1..n {
            value = (value << 8) | u64::from(self.byte().await?.ok_or_else(truncated)?);
        }
        Ok((value, !id && value == (1 << (7 * n)) - 1))
    }
}

fn content_range(response: &reqwest::Response) -> Option<(u64, u64, u64)> {
    let value = response.headers().get("Content-Range")?.to_str().ok()?;
    let (range, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?, total.parse().ok()?))
}

fn invalid(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}
fn truncated() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "Обрыв дорожки WebM")
}

struct Webm {
    input: Input,
    cluster_ms: i64,
}

impl Webm {
    async fn sync(&mut self) -> io::Result<()> {
        let mut window = 0u32;
        for _ in 0..8 << 20 {
            window = (window << 8) | u32::from(self.input.byte().await?.ok_or_else(truncated)?);
            if window == CLUSTER {
                let first = self.input.byte().await?.ok_or_else(truncated)?;
                self.input.vint(first, false).await?;
                return Ok(());
            }
        }
        Err(invalid("В WebM нет начала кластера"))
    }

    async fn next(&mut self, packet: &mut [u8]) -> io::Result<Option<(usize, i64)>> {
        while let Some(first) = self.input.byte().await? {
            let (id, _) = self.input.vint(first, true).await?;
            let first = self.input.byte().await?.ok_or_else(truncated)?;
            let (size, unknown) = self.input.vint(first, false).await?;
            match id {
                0x18538067 | 0x1f43b675 | 0xa0 => {}
                0xe7 if !unknown && (1..=8).contains(&size) => {
                    let mut timestamp = [0; 8];
                    self.input
                        .take(size, Some(&mut timestamp[8 - size as usize..]))
                        .await?;
                    self.cluster_ms = i64::try_from(u64::from_be_bytes(timestamp))
                        .map_err(|_| invalid("Неверная метка времени WebM"))?;
                }
                0xa3 | 0xa1 if !unknown && size >= 4 && size <= packet.len() as u64 => {
                    self.input
                        .take(size, Some(&mut packet[..size as usize]))
                        .await?;
                    let offset = packet[0].leading_zeros() as usize + 1;
                    if offset > 8 || offset + 3 >= size as usize || packet[offset + 2] & 6 != 0 {
                        continue;
                    }
                    let relative = i16::from_be_bytes([packet[offset], packet[offset + 1]]);
                    let timestamp = self.cluster_ms.saturating_add(i64::from(relative));
                    packet.copy_within(offset + 3..size as usize, 0);
                    return Ok(Some((size as usize - offset - 3, timestamp)));
                }
                _ if !unknown => self.input.take(size, None).await?,
                _ => return Err(invalid("Элемент WebM неизвестной длины")),
            }
        }
        Ok(None)
    }
}

struct Decoder(NonNull<opus::OpusDecoder>);
// One playback task owns the decoder and uses it sequentially.
unsafe impl Send for Decoder {}
impl Decoder {
    fn new() -> io::Result<Self> {
        let mut error = 0;
        let pointer = unsafe { opus::opus_decoder_create(SAMPLE_RATE as i32, CHANNELS as i32, &mut error) };
        NonNull::new(pointer)
            .map(Self)
            .ok_or_else(|| io::Error::other(format!("Opus: {error}")))
    }

    fn decode(&mut self, packet: &[u8], pcm: &mut [f32]) -> io::Result<usize> {
        let frame_size = (pcm.len() / CHANNELS) as i32;
        let count = unsafe {
            opus::opus_decode_float(
                self.0.as_ptr(),
                packet.as_ptr(),
                packet.len() as i32,
                pcm.as_mut_ptr(),
                frame_size,
                0,
            )
        };
        usize::try_from(count).map_err(|_| invalid("Неверный кадр Opus"))
    }
}
impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { opus::opus_decoder_destroy(self.0.as_ptr()) };
    }
}

struct Aplay(Option<tokio::process::Child>);

impl Drop for Aplay {
    fn drop(&mut self) {
        let Some(mut child) = self.0.take() else {
            return;
        };
        if child.id().is_none() {
            return;
        }
        // aplay closes ALSA's shared mixer on SIGINT.
        #[cfg(unix)]
        if let Some(pid) = child.id() {
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGINT) };
        }
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if tokio::time::timeout(Duration::from_secs(1), child.wait())
                    .await
                    .is_err()
                {
                    let _ = child.kill().await;
                }
            });
        }
    }
}

async fn write_audio(stdin: &mut tokio::process::ChildStdin, data: &[u8]) -> io::Result<()> {
    tokio::time::timeout(Duration::from_secs(3), stdin.write_all(data))
        .await
        .map_err(|_| io::Error::other("ALSA не принимает звук"))?
}

/// На Станции Мини 1 нет aplay: ядро ставит рядом с собой помощник mini1-pcm (моно S16_LE на stdin).
/// Данные плагина лежат внутри каталога ядра, поэтому ищем помощник вверх по пути.
pub fn mini1_helper(data: &Path) -> Option<PathBuf> {
    data.ancestors()
        .skip(1)
        .map(|dir| dir.join("mini1-pcm"))
        .chain([PathBuf::from("/data/opt/jarvisd/mini1-pcm")])
        .find(|path| path.is_file())
}

/// Стерео S16_LE → моно (среднее каналов) для однодинамиковой Мини 1.
fn downmix(data: &[u8], out: &mut Vec<u8>) {
    out.clear();
    for frame in data.chunks_exact(4) {
        let left = i16::from_le_bytes([frame[0], frame[1]]) as i32;
        let right = i16::from_le_bytes([frame[2], frame[3]]) as i32;
        out.extend_from_slice(&(((left + right) / 2) as i16).to_le_bytes());
    }
}

fn output_command(helper: Option<&Path>, device: Option<&str>) -> tokio::process::Command {
    match (device, helper) {
        (Some(dev), _) => {
            let aplay = if Path::new("/usr/bin/aplay").exists() { "/usr/bin/aplay" } else { "aplay" };
            let mut command = tokio::process::Command::new(aplay);
            command.args([
                "-q", "-D", dev, "-t", "raw", "-f", "S16_LE", "-r", "48000", "-c", "2",
            ]);
            command
        }
        (None, Some(helper)) => {
            let mut command = tokio::process::Command::new(helper);
            command.env("LD_LIBRARY_PATH", "/system/vendor/quasar/libs").arg("48000");
            command
        }
        (None, None) => {
            let aplay = if Path::new("/usr/bin/aplay").exists() { "/usr/bin/aplay" } else { "aplay" };
            let mut command = tokio::process::Command::new(aplay);
            command.args([
                "-q", "-D", "default", "-t", "raw", "-f", "S16_LE", "-r", "48000", "-c", "2",
            ]);
            command
        }
    }
}

// The official plugin owns ALSA. A paired core accepts unmodified 48 kHz
// stereo before Mini downmix and returns only the audio due on this speaker.
// Probe occasionally while solo, including during an already playing track.
struct RoomOutput<'a> {
    services: &'a jarvis_home_common::Callback,
    active: bool,
    paced: bool,
    probe: Option<Instant>,
    first: bool,
    device: Option<String>,
}

impl<'a> RoomOutput<'a> {
    fn new(services: &'a jarvis_home_common::Callback) -> Self {
        Self { services, active: false, paced: true, probe: Some(Instant::now()), first: true, device: None }
    }

    async fn route(&mut self, pcm: &[u8]) -> Option<Vec<u8>> {
        use base64::{Engine, engine::general_purpose::STANDARD as B64};
        if !self.active && (pcm.is_empty() || self.probe.is_none_or(|t| t > Instant::now())) {
            return None;
        }
        let params = serde_json::json!({"first":self.first, "pcm":B64.encode(pcm)});
        self.first = false;
        // A pre-multiroom core rejects the method. Keep normal playback working.
        let response = tokio::time::timeout(
            Duration::from_secs(2),
            (self.services)("music.pcm".into(), params),
        ).await;
        let Ok(Ok(reply)) = response else {
            self.active = false;
            self.paced = true;
            self.probe = None;
            self.device = None;
            return None;
        };
        self.device = reply["device"].as_str().map(str::to_string).filter(|s| !s.is_empty());
        self.active = reply["active"].as_bool().unwrap_or(false);
        self.paced = reply["paced"].as_bool().unwrap_or(true);
        if !self.active {
            self.probe = Some(Instant::now() + Duration::from_millis(350));
        }
        let local = B64.decode(reply["pcm"].as_str()?).ok()?;
        (local.len() % 4 == 0).then_some(local)
    }
}

async fn write_frame(
    stdin: &mut tokio::process::ChildStdin,
    data: &[u8],
    mixed: &mut Vec<u8>,
    mono: bool,
) -> io::Result<()> {
    if mono {
        downmix(data, mixed);
        write_audio(stdin, mixed).await
    } else {
        write_audio(stdin, data).await
    }
}

pub async fn play(
    client: Client,
    stream: Stream,
    start: f64,
    helper: Option<&Path>,
    services: &jarvis_home_common::Callback,
    mut sponsorblock: Option<crate::sponsorblock::TrackGuard>,
    mut progress: impl FnMut(f64),
    volume: impl Fn() -> f32,
) -> io::Result<()> {
    let duration = stream.duration;
    let mut audio = Audio::open(client.clone(), stream.clone(), start, volume()).await?;
    let Some(mut timestamp) = audio.next_ts(volume()).await? else {
        return Err(invalid("YouTube не вернул кадры Opus"));
    };
    let mut mixed = Vec::new();
    let mut output = RoomOutput::new(services);
    let mut player: Option<Aplay> = None;
    let mut stdin: Option<tokio::process::ChildStdin> = None;
    let mut current_device: Option<String> = None;
    let lead = Duration::from_millis(350);
    let mut next_write = Instant::now();
    loop {
        let mut muted = false;
        if let Some(sb) = sponsorblock.as_mut() {
            match sb.action_at(timestamp, duration) {
                crate::sponsorblock::Action::Skip { uuids, to } => {
                    sb.mark_skipped(&uuids);
                    let target = if duration > 0.0 { to.min(duration) } else { to };
                    log::info!("SponsorBlock: пропуск {timestamp:.1} -> {target:.1} с");
                    if duration > 0.0 && target >= duration - 0.5 {
                        progress(duration);
                        break;
                    }
                    if target > timestamp + 0.25 {
                        let target_gain = volume();
                        let jumped = if target - timestamp <= 8.0 {
                            audio.skip_until(target, target_gain).await
                        } else {
                            match Audio::open(client.clone(), stream.clone(), target, target_gain).await {
                                Ok(mut next_audio) => match next_audio.next_ts(target_gain).await {
                                    Ok(ts) => {
                                        audio = next_audio;
                                        Ok(ts)
                                    }
                                    Err(err) => Err(err),
                                },
                                Err(err) => Err(err),
                            }
                        };
                        match jumped {
                            Ok(Some(next_ts)) => {
                                timestamp = next_ts;
                                next_write = Instant::now();
                                progress(target);
                                continue;
                            }
                            Ok(None) => {
                                progress(duration.max(target));
                                break;
                            }
                            Err(err) => {
                                log::warn!("SponsorBlock: не удалось перемотать ({err}), продолжаю воспроизведение");
                            }
                        }
                    }
                }
                crate::sponsorblock::Action::Mute => {
                    muted = true;
                    audio.silence_current();
                }
                crate::sponsorblock::Action::None => {}
            }
        }
        if !(output.active && output.paced) && let Some(deadline) = next_write.checked_sub(lead) {
            tokio::time::sleep_until(deadline.into()).await;
        }
        let local = {
            let data = audio.frame();
            output.route(data).await
        };
        if player.is_none() || current_device != output.device {
            let _ = stdin.take();
            let _ = player.take();
            let child = output_command(helper, output.device.as_deref())
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()?;
            let mut guard = Aplay(Some(child));
            stdin = Some(
                guard
                    .0
                    .as_mut()
                    .and_then(|c| c.stdin.take())
                    .ok_or_else(|| io::Error::other("Нет входа aplay"))?,
            );
            player = Some(guard);
            current_device = output.device.clone();
        }
        let frame_len = audio.frame().len();
        let mono = helper.is_some() && current_device.is_none();
        if let Some(ref mut pipe) = stdin {
            write_frame(pipe, local.as_deref().unwrap_or(audio.frame()), &mut mixed, mono).await?;
        }
        // Group playback is already paced by the core's synchronized clock.
        if output.active && output.paced {
            next_write = Instant::now();
        } else {
            next_write = next_write.max(Instant::now()) + Duration::from_secs_f64(frame_len as f64 / BYTES_PER_SEC);
        }
        progress((timestamp - lead.as_secs_f64()).max(start));
        let next_gain = if muted { 0.0 } else { volume() };
        let Some(next_ts) = audio.next_ts(next_gain).await? else { break };
        timestamp = next_ts;
    }
    // Drain in playback order only on natural EOF. Dropping this task on
    // pause, seek or stop must not replay old frames on the next track.
    while output.active && output.paced {
        let Some(tail) = output.route(&[]).await else { break };
        let mono = helper.is_some() && current_device.is_none();
        if let Some(ref mut pipe) = stdin {
            write_frame(pipe, &tail, &mut mixed, mono).await?;
        }
    }
    drop(stdin);
    let Some(mut child) = player.as_mut().and_then(|g| g.0.take()) else {
        return Ok(());
    };
    let status = tokio::time::timeout(Duration::from_secs(3), child.wait())
        .await
        .map_err(|_| io::Error::other("ALSA не завершила воспроизведение"))??;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("aplay остановился"))
    }
}

fn loudness_makeup(loudness_db: Option<f32>) -> f32 {
    match loudness_db {
        Some(db) if db.is_finite() && db < -1.0 => {
            let boost_db = (-db - 1.0).clamp(0.0, 3.8);
            10f32.powf(boost_db / 20.0).min(1.55)
        }
        _ => 1.0,
    }
}

fn soft_limit(sample: f32) -> f32 {
    let a = sample.abs();
    if a <= 0.94 {
        sample
    } else {
        sample.signum() * (0.94 + 0.06 * ((a - 0.94) / 0.06).tanh())
    }
}

pub struct Audio {
    webm: Webm,
    decoder: Decoder,
    first: Option<(usize, i64)>,
    start: f64,
    gain: f32,
    makeup: f32,
    packet: Vec<u8>,
    pcm: Vec<f32>,
    out: Vec<u8>,
    last_len: usize,
}
impl Audio {
    pub async fn open(client: Client, stream: Stream, start: f64, gain: f32) -> io::Result<Self> {
        tokio::time::sleep_until(stream.ready.into()).await;
        let makeup = loudness_makeup(stream.loudness_db);
        let offset = if start > 0.5 && stream.duration > 0.0 {
            ((start / stream.duration * stream.length as f64) as u64)
                .saturating_sub(128 << 10)
                .min(stream.length.saturating_sub(64 << 10))
        } else {
            0
        };
        let mut webm = Webm {
            input: Input::new(client.clone(), stream.clone(), offset),
            cluster_ms: 0,
        };
        let mut packet = vec![0; 8192];
        let mut first = None;
        if offset > 0 {
            if webm.sync().await.is_ok()
                && let Ok(Some(frame)) = webm.next(&mut packet).await
                && frame.1 <= (start * 1000.0) as i64
            {
                first = Some(frame);
            } else {
                webm = Webm {
                    input: Input::new(client, stream, 0),
                    cluster_ms: 0,
                };
            }
        }
        Ok(Self {
            webm,
            decoder: Decoder::new()?,
            first,
            start,
            gain,
            makeup,
            packet,
            pcm: vec![0.0; MAX_FRAME_SAMPLES * CHANNELS],
            out: vec![0; MAX_FRAME_SAMPLES * CHANNELS * 2],
            last_len: 0,
        })
    }

    pub fn frame(&self) -> &[u8] {
        &self.out[..self.last_len]
    }

    pub fn silence_current(&mut self) {
        self.out[..self.last_len].fill(0);
    }

    pub async fn skip_until(&mut self, target_sec: f64, target_gain: f32) -> io::Result<Option<f64>> {
        self.start = target_sec.max(self.start);
        self.next_ts(target_gain).await
    }

    pub async fn next_ts(&mut self, target: f32) -> io::Result<Option<f64>> {
        loop {
            let frame = match self.first.take() {
                Some(frame) => Some(frame),
                None => self.webm.next(&mut self.packet).await?,
            };
            let Some((len, timestamp)) = frame else {
                self.last_len = 0;
                return Ok(None);
            };
            let sec = (timestamp as f64 / 1000.0).max(0.0);
            if sec + 0.12 < self.start {
                continue;
            }
            let count = self.decoder.decode(&self.packet[..len], &mut self.pcm)?;
            if sec < self.start {
                continue;
            }
            self.gain = if target < self.gain {
                target
            } else {
                self.gain + (target - self.gain) * 0.1
            };
            let samples = count * CHANNELS;
            let mul = self.gain * self.makeup;
            for (sample, bytes) in self.pcm[..samples].iter().zip(self.out.chunks_exact_mut(2)) {
                let limited = soft_limit(*sample * mul);
                let scaled = (limited * 32767.0).round().clamp(-32767.0, 32767.0) as i16;
                bytes.copy_from_slice(&scaled.to_le_bytes());
            }
            self.last_len = samples * 2;
            return Ok(Some(sec));
        }
    }

    #[cfg(test)]
    pub async fn next(&mut self, target: f32) -> io::Result<Option<(f64, &[u8])>> {
        Ok(self.next_ts(target).await?.map(|sec| (sec, &self.out[..self.last_len])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn downmix_averages_stereo_frames_and_finds_helper_above_plugin_data() {
        let mut out = Vec::new();
        let data: Vec<u8> = [100i16, 300, -200, -400].iter().flat_map(|v| v.to_le_bytes()).collect();
        super::downmix(&data, &mut out);
        assert_eq!(out, [200i16, -300].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
        let root = std::env::temp_dir().join("jarvis-yt-mini1-helper-test");
        let data_dir = root.join("plugins-data").join("youtube");
        std::fs::create_dir_all(&data_dir).unwrap();
        let _ = std::fs::remove_file(root.join("mini1-pcm"));
        if !std::path::Path::new("/data/opt/jarvisd/mini1-pcm").exists() {
            assert_eq!(super::mini1_helper(&data_dir), None);
        }
        std::fs::write(root.join("mini1-pcm"), b"").unwrap();
        assert_eq!(super::mini1_helper(&data_dir), Some(root.join("mini1-pcm")));
        std::fs::remove_dir_all(root).unwrap();
    }

    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    #[tokio::test]
    async fn youtube_rechecks_the_pair_mid_track_and_drains_only_the_local_channel() {
        use base64::{Engine, engine::general_purpose::STANDARD as B64};
        use serde_json::{Value, json};

        let calls = Arc::new(AtomicUsize::new(0));
        let next = calls.clone();
        let host: jarvis_home_common::Callback = Arc::new(move |method, request| {
            assert_eq!(method, "music.pcm");
            let index = next.fetch_add(1, Ordering::SeqCst);
            assert_eq!(request["first"], index == 0);
            let block = B64.decode(request["pcm"].as_str().unwrap()).unwrap();
            let reply = match index {
                0 => Value::Null, // No pair yet, play the original stereo frame locally.
                1 => {
                    assert_eq!(block, [12, 0, 20, 0]);
                    json!({"active": true, "pcm": ""}) // Buffered by the core.
                }
                2 => {
                    assert!(block.is_empty());
                    json!({"active": false, "pcm": B64.encode([12, 0, 12, 0])})
                }
                _ => panic!("unexpected call after drain"),
            };
            Box::pin(async move { Ok(reply) })
        });
        let mut output = RoomOutput::new(&host);
        let frame = [12, 0, 20, 0];
        assert_eq!(output.route(&frame).await, None);
        assert!(output.probe.is_some());
        // Advance the retry deadline without sleeping or depending on scheduler timing.
        output.probe = Some(Instant::now());
        assert_eq!(output.route(&frame).await, Some(vec![]));
        assert!(output.active);
        assert_eq!(output.route(&[]).await, Some(vec![12, 0, 12, 0]));
        assert!(!output.active);
        assert_eq!(output.route(&[]).await, None);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn input_prefetches_chunks_and_aborts_on_drop() {
        let payload: Vec<u8> = (0..(400 * 1024usize)).map(|i| (i % 251) as u8).collect();
        let total = payload.len();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let req_count = requests.clone();
        let data = Arc::new(payload.clone());

        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let req_count = req_count.clone();
                let data = data.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    loop {
                        let n = match sock.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => n,
                        };
                        req_count.fetch_add(1, Ordering::SeqCst);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let range = req
                            .lines()
                            .find_map(|l| l.strip_prefix("Range: bytes=").or_else(|| l.strip_prefix("range: bytes=")))
                            .unwrap_or("0-0")
                            .trim();
                        let (s, e) = range.split_once('-').unwrap();
                        let start: usize = s.parse().unwrap();
                        let end: usize = e.parse::<usize>().unwrap().min(total - 1);
                        let slice = &data[start..=end];
                        let header = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
                            slice.len()
                        );
                        if sock.write_all(header.as_bytes()).await.is_err()
                            || sock.write_all(slice).await.is_err()
                        {
                            break;
                        }
                    }
                });
            }
        });

        let stream = Stream {
            url: reqwest::Url::parse(&format!("http://{addr}/audio.webm")).unwrap(),
            agent: "test",
            client: "TEST",
            length: total as u64,
            duration: 30.0,
            ready: Instant::now(),
            itag: 251,
            bitrate: 160_000,
            loudness_db: None,
            available_summary: String::new(),
        };
        let client = Client::builder().no_proxy().build().unwrap();
        let mut input = Input::new(client.clone(), stream.clone(), 0);
        // Yield briefly so background prefetch downloads chunk 1 + chunk 2 ahead of consumer.
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(requests.load(Ordering::SeqCst) >= 2);

        let mut received = vec![0u8; total];
        input.take(total as u64, Some(&mut received)).await.unwrap();
        assert_eq!(received, payload);
        assert!(input.byte().await.unwrap().is_none());
        drop(input);

        // Verify dropping an active Input aborts background prefetch before downloading everything.
        let count_before = requests.load(Ordering::SeqCst);
        let input2 = Input::new(client, stream, 0);
        drop(input2);
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(requests.load(Ordering::SeqCst), count_before);

        server.abort();
    }

    #[tokio::test]
    async fn redirect_validation_allows_googlevideo_and_blocks_other_hosts() {
        assert!(crate::remote::valid_media_url(
            &reqwest::Url::parse("https://rr3---sn-test.googlevideo.com/videoplayback?id=1").unwrap()
        ));
        assert!(!crate::remote::valid_media_url(
            &reqwest::Url::parse("http://rr3---sn-test.googlevideo.com/videoplayback").unwrap()
        ));
        assert!(!crate::remote::valid_media_url(
            &reqwest::Url::parse("https://rr3---sn-test.googlevideo.com:8443/videoplayback").unwrap()
        ));
        assert!(!crate::remote::valid_media_url(
            &reqwest::Url::parse("https://user@rr3---sn-test.googlevideo.com/videoplayback").unwrap()
        ));
        assert!(!crate::remote::valid_media_url(
            &reqwest::Url::parse("https://evil.example/videoplayback").unwrap()
        ));

        // Verify 302 redirect to a non-googlevideo host is rejected during prefetch.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 302 Found\r\nLocation: https://evil.example/audio\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
            }
        });
        let stream = Stream {
            url: reqwest::Url::parse(&format!("http://{addr}/audio.webm")).unwrap(),
            agent: "test",
            client: "TEST",
            length: 1024,
            duration: 10.0,
            ready: Instant::now(),
            itag: 251,
            bitrate: 160_000,
            loudness_db: None,
            available_summary: String::new(),
        };
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let mut input = Input::new(client, stream, 0);
        let err = input.byte().await.unwrap_err();
        assert!(err.to_string().contains("перенаправление"), "{err}");
        server.abort();
    }

    #[test]
    fn loudness_makeup_and_soft_limit_stay_bounded() {
        assert_eq!(loudness_makeup(None), 1.0);
        assert_eq!(loudness_makeup(Some(0.5)), 1.0);
        assert_eq!(loudness_makeup(Some(-0.8)), 1.0);
        let m5 = loudness_makeup(Some(-5.0));
        assert!(m5 > 1.4 && m5 <= 1.55, "{m5}");
        let m20 = loudness_makeup(Some(-20.0));
        assert!(m20 <= 1.55, "{m20}");

        assert!((soft_limit(0.5) - 0.5).abs() < 1e-6);
        assert!(soft_limit(1.0) < 1.0 && soft_limit(1.0) > 0.94);
        assert!(soft_limit(2.0) <= 1.0 && soft_limit(2.0) > 0.94);
        assert!(soft_limit(-1.0) > -1.0 && soft_limit(-1.0) < -0.94);
        assert!(soft_limit(-2.0) >= -1.0 && soft_limit(-2.0) < -0.94);
    }
}
