//! Официальный плагин YaJarvis «YouTube»: процесс, который говорит с ядром по JSON-RPC через stdio.
use jarvis_plugin_sdk::process::rpc::{PROTOCOL, Peer, Result};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::sync::OnceCell;

type Callback = Arc<
    dyn Fn(String, Value) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result> + Send>>
        + Send
        + Sync,
>;

struct Plugin(Arc<jarvis_youtube::Youtube>);

impl Plugin {
    fn start(id: &str, peer: Peer, params: &Value) -> std::result::Result<Self, String> {
        if id != "youtube" {
            return Err(format!("Этот исполняемый файл не содержит плагин {id}"));
        }
        let services: Callback = Arc::new(move |method, params| {
            let peer = peer.clone();
            Box::pin(async move {
                let timeout = if method == "voice.brain" { 45 } else { 20 };
                peer.call(&method, params, Duration::from_secs(timeout)).await
            })
        });
        let home = || -> std::result::Result<jarvis_home_common::Host, String> {
            let data = std::env::current_dir().map_err(|error| error.to_string())?;
            Ok(jarvis_home_common::Host::new(services.clone(), data))
        };
        let _ = &services;
        let entry = Arc::new(jarvis_youtube::Youtube::new(home()?));
        if let Some(settings) = params["settings"].as_object() {
            entry.configure(settings);
        } else if let Ok(data) = std::env::current_dir()
            && let Ok(Value::Object(map)) = jarvis_home_common::load(&data.join("sponsorblock.json"))
        {
            entry.configure(&map);
        }
        entry.watch();
        Ok(Self(entry))
    }

    async fn request(&self, peer: Peer, method: &str, params: Value) -> Result {
        let _ = &peer;
        let plugin = &self.0;
        #[allow(unreachable_patterns)]
        match method {
            "music" => plugin.music(params).await,
            "volume" => Ok(plugin.volume(&params)),
            "configure" => {
                if let Some(settings) = params.as_object() {
                    plugin.configure(settings);
                }
                Ok(Value::Null)
            }
            _ => Err(format!("Плагин не поддерживает метод {method}")),
        }
    }

    async fn stop(&self) {
        self.0.stop().await;
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    init_logger();
    let plugin = Arc::new(OnceCell::<Plugin>::new());
    let endpoint = Peer::open(
        tokio::io::stdin(),
        tokio::io::stdout(),
        Box::new(move |peer, method, params| {
            let plugin = plugin.clone();
            Box::pin(async move {
                if method == "init" {
                    if params["api"] != PROTOCOL {
                        return Err("Несовместимый API ядра".into());
                    }
                    let id = params["id"].as_str().ok_or("Нет идентификатора плагина")?;
                    plugin.get_or_try_init(|| async { Plugin::start(id, peer, &params) }).await?;
                    return Ok(json!({"api":PROTOCOL}));
                }
                let plugin = plugin.get().ok_or("Плагин ещё не запущен")?;
                if method == "shutdown" {
                    plugin.stop().await;
                    return Ok(Value::Null);
                }
                plugin.request(peer, &method, params).await
            })
        }),
    );
    endpoint.closed().await;
}

struct StderrLogger;

impl log::Log for StderrLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Warn
            || (metadata.level() == log::Level::Info && metadata.target().starts_with("jarvis_youtube"))
    }
    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            eprintln!("{}", record.args());
        }
    }
    fn flush(&self) {}
}

fn init_logger() {
    static LOGGER: StderrLogger = StderrLogger;
    let _ = log::set_logger(&LOGGER).map(|()| log::set_max_level(log::LevelFilter::Info));
}
