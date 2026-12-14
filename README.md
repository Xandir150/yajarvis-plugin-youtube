# YouTube

Поиск и воспроизведение YouTube, очередь, история, лайки, плейлисты и вход в аккаунт.

## Установка

Официальный плагин [YaJarvis](https://github.com/newfpv/YaJarvis): панель колонки → «Плагины» → «Каталог» → «YouTube» → «Установить».
Колонка скачивает архив из [последнего релиза](https://github.com/newfpv/yajarvis-plugin-youtube/releases/latest)
и сверяет его контрольную сумму.

## Выпуск версии

1. Поднимите `version` в `plugin.json` и `version` в `Cargo.toml`.
2. Поставьте тег `v<версия>` и отправьте его: `git tag v1.2.3 && git push origin v1.2.3`.
3. GitHub Actions соберёт архив и опубликует релиз. Каталог в ядре берёт версию из `plugins/index.json`
   репозитория YaJarvis — обновите её там же.

Лицензия: MIT.
