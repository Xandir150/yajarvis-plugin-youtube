# YouTube

**Официальный плагин [YaJarvis](https://github.com/newfpv/YaJarvis)** · Rust · v1.1.20

Поиск и воспроизведение, очередь, история, лайки и плейлисты. Вход в свой аккаунт.

[![release](https://img.shields.io/github/v/release/newfpv/yajarvis-plugin-youtube?color=23232e&labelColor=14141b&style=flat-square)](https://github.com/newfpv/yajarvis-plugin-youtube/releases/latest)
[![build](https://img.shields.io/github/actions/workflow/status/newfpv/yajarvis-plugin-youtube/release.yml?label=build&color=23232e&labelColor=14141b&style=flat-square)](https://github.com/newfpv/yajarvis-plugin-youtube/actions)
[![license](https://img.shields.io/badge/license-MIT-23232e?color=23232e&labelColor=14141b&style=flat-square)](LICENSE)

## Что умеет

- Поиск и воспроизведение YouTube на колонке.
- До 50 следующих треков в панели, перетаскивание и повтор трека или списка.
- При запуске отдельного трека предыдущая очередь сбрасывается. Плагин отсеивает Shorts по доступным метаданным и пополняет рекомендации из миксов YouTube.
- Вход в аккаунт: лайки и плейлисты.
- Поиск только по музыке: «Сортировка» → «Только музыка». Клипы, Shorts, плейлисты и подкасты в выдачу не попадают.
- «Сначала искать в YouTube Music»: на запрос голосом включается трек, а не ролик с похожим названием. По умолчанию выключено.
- Пропуск рекламы в роликах через SponsorBlock. По умолчанию выключен, включается в настройках плагина.
- Личные замены для зацензурированных треков. По умолчанию выключены.
- Управление из плеера панели и голосом.

## Примеры

| Скажите | Что будет |
|---|---|
| «Включи на ютубе Макс Корж» | Играет |
| «Следующий трек» | Дальше по очереди; после «назад» возвращает трек, с которого перелистнули |
| «Назад» | Предыдущий трек по истории прослушивания |
| «Включи мои лайки» | Плейлист «Понравившиеся» |

## Установка

1. Откройте панель колонки с YaJarvis 0.10.0 или новее.
2. **Плагины → Каталог → YouTube → Установить.**

Колонка скачает архив из [последнего релиза](https://github.com/newfpv/yajarvis-plugin-youtube/releases/latest), сверит `SHA256SUMS` и дальше будет обновлять плагин сама.

## Настройки

Настраивается на странице плагина в панели: «Плагины» → «YouTube». Там же вход в аккаунт, если он нужен.

С опцией «Искать версии без цензуры» плеер применяет сохранённые замены. Если трек помечен как зацензурированный и ссылка на замену не указана, плагин ищет explicit-версию в YouTube Music по названию, исполнителю и длительности. Результаты кэшируются на 24 часа. При ошибке или отсутствии совпадения играет исходный трек. Отметки можно добавить, изменить или снять в разделе «Замены YouTube» на странице настроек плагина.

## Доступ

- Отдельный процесс, общается с ядром по JSON-RPC через stdin/stdout.

## Как устроен

```
plugin.json      манифест: id, версия, права
lib/             логика плагина (библиотека)
plugin/src/      процесс плагина: JSON-RPC с ядром
build.sh         сборка arm64 и armv7
.github/         тесты, сборка и релиз по тегу
```

## Разработка

```sh
cargo test --locked --workspace   # тесты
sh build.sh                       # dist/jarvis-plugin-arm64.zip и jarvis-plugin-armv7.zip
PLUGIN_ARCHES=android-arm64 sh build.sh   # dist/jarvis-plugin-android-arm64.zip (Android, нужен ANDROID_NDK_HOME)
```

Для `build.sh` нужны Rust, [zig](https://ziglang.org) и `cargo-zigbuild`.

**Выпуск версии.** Поднимите `version` в `plugin.json` и отправьте тег:

```sh
git tag v1.2.3 && git push origin v1.2.3
```

GitHub Actions соберёт архив и `SHA256SUMS` и опубликует релиз. Версию в каталоге обновите в
[`plugins/index.json`](https://github.com/newfpv/YaJarvis/blob/main/plugins/index.json) ядра.

Свой плагин можно начать с этого репозитория — как писать плагины, рассказано в [PLUGIN-AGENT.md](https://github.com/newfpv/YaJarvis/blob/main/docs/PLUGIN-AGENT.md).

## Лицензия

MIT
