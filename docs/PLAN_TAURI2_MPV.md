# План миграции Media54 на Tauri 2 + mpv/libmpv + backend audio

**Горизонт: 2 рабочих дня (16–20 часов чистой разработки).**
Документ составлен как план «с нуля до рабочего MVP без PrimeVue», а не как долгосрочная архитектурная мечта. Всё, что не влезает в 2 дня, вынесено в раздел «Сознательно режем / после дедлайна».

---

## 1. Цель и границы MVP

### Что должно работать к концу 2-го дня

1. **Tauri 2 + Rust backend + Vue 3/Vite/TS frontend** (без Electron в рантайме).
2. **Видео и звук через mpv/libmpv**:
   - аппаратное декодирование (`hwdec=auto-safe`);
   - нативный вывод видео на выбранный монитор/проектор;
   - звук только из backend (не из WebView), громкость трека и коллекции **0–200%**, soft-limiter, плавные fade in/out;
   - громкость трека и коллекции сохраняется в `collection.json`;
   - VU-визуализация уровня в правой панели.
3. **PrimeVue полностью удалён** из зависимостей и кода. Свои лёгкие компоненты на Vue + CSS.
4. **Коллекции**:
   - стартовый экран/меню со списком коллекций;
   - одна коллекция открывается как вкладка; можно открыть несколько коллекций вкладками;
   - любую коллекцию можно открыть отдельным окном (detach), несколько окон одновременно;
   - состояние коллекций хранится в Rust, все окна синхронизируются событиями.
5. **Маленькое окно Preview**:
   - отдельное окно `preview`, always-on-top (переключаемо), показывает текущий контент проектора;
   - для видео/картинок/PDF использует **сильно сжатые thumbnails** (WebP/JPEG ~320 px), без второго декодера и без второго mpv.
6. **Импорт файлов**:
   - диалог выбора режима при импорте: «Скопировать в коллекцию» или «Оставить по исходному пути»;
   - для PDF режим «оставить по пути» **запрещён** — PDF всегда копируется;
   - выбранный режим и путь сохраняются в JSON.
7. **Архив коллекции**:
   - экспорт коллекции в `.m54.zip`;
   - импорт архива как новой коллекции;
   - опционально включать в архив файлы, которые хранятся по ссылке.
8. **Все прежние возможности**:
   - аудио, видео, изображения, PDF-презентации, метки, переименование, удаление, контекстное меню;
   - play/pause, seek, fade in/out, показ на проекторе, выбор дисплея, «заглушить» (block);
   - мультивыделение треков, drag-and-drop сортировка и drop файлов из ОС;
   - ползунок seek с waveform (пики аудио);
   - миграция старых коллекций `~/.media54/<n>`.

### Что не входит в 2-дневный MVP (осознанный cut-line)

- Встроенный libmpv через FFI/render API в текстуру WebView. В MVP — **mpv как отдельный процесс + JSON IPC** (тот же движок libmpv внутри mpv). Интерфейс `MediaEngine` в Rust позволит позже заменить процесс на встроенный libmpv без переписывания UI.
- Живое видео в окне Preview. Preview показывает сжатый thumbnail/постер и позицию; опционально — обновление кадра раз в 1 с через mpv screenshot, только если останется время.
- Одновременный вывод видео на несколько проекторов. В MVP один активный stage/проектор; переключение монитора — кнопкой.
- Полноценные автотесты, CI-подпись, автообновление, macOS.
- Идеальная поддержка Wayland-нативного позиционирования mpv (см. риски; основной путь — X11/XWayland и Windows).

---

## 2. Итоговая архитектура

```
┌─────────────────────────────────────────────────────────────┐
│ Tauri 2 (Rust, src-tauri/src)                               │
│                                                             │
│  model.rs / store.rs — Collection v2, атомарное JSON, v1    │
│  media.rs            — copy/reference, ffprobe, превью, PDF │
│  archive.rs          — .m54.zip export/import               │
│  mpv.rs              — master mpv + JSON IPC, volume/fades  │
│  lib.rs              — AppState, stage, команды, окна       │
└─────────────────────────────────────────────────────────────┘
     │ invoke / events                │ stdin/stdout + --wid
┌────▼────────────────────────┐   ┌───▼────────────────────────┐
│ WebView (Vue 3 + TS)        │   │ Qt projector helper        │
│  Launcher, Workspace,       │   │  native X11/XWayland окно  │
│  Tabs, Preview, TrackPanel  │   │  img/pdf + окно для --wid  │
└─────────────────────────────┘   └────────────────────────────┘
        │ spawn/JSON IPC            │ spawn / JSON IPC
┌───────▼─────────────────────────┐ ┌▼───────────────────────────┐
│ master mpv (vo=null)            │ │ video-only mpv (--no-audio)│
│  звук 0–200%, limiter/fades,    │ │  GPU-вывод в Qt окно,      │
│  тайминг и позиция              │ │  синхронизация с master    │
└─────────────────────────────────┘ └────────────────────────────┘
```

### Текущая реализация и ограничения

- Master `mpv` запускается на трек с `--vo=null` (видео не открывает своё окно), владеет звуком, limiter/fade и позицией.
- Каждое открытое Qt-окно получает отдельный беззвучный `mpv` с `--wid=<X11 window id>` для видео. Это даёт плавный GPU-вывод, но означает отдельный decoder на каждый видео-проектор.
- Qt helper собирается из `native/projector-helper` через `build.rs` (Qt6 + CMake) и копируется рядом с бинарником приложения (на Windows — `media54-projector-helper.exe`). На Linux требуется X11/XWayland (`QT_QPA_PLATFORM=xcb`), на Windows используется нативная платформа `windows`; `HWND` helper'а передаётся mpv через `--wid`.
- На Linux helper упаковывается в ресурсы бандла (`src-tauri/tauri.linux.conf.json`: `gen/projector-qt/` → `projector/`, установка в `/usr/lib/Media54/projector/`); приложение ищет его в том числе в `resource_dir` (`/usr/lib/<name>` или `$APPDIR/usr/lib/<name>`). Мультимедиа-утилиты (`mpv`, `ffmpeg`/`ffprobe`, `poppler-utils`) на Linux берутся из `PATH`; инструкция по установке — в `README.md`.
- На Windows helper собирается как GUI-приложение (без консольного окна), команды из stdin читаются фоновым потоком, `CREATE_NO_WINDOW` используется при запуске из Tauri. `build.rs` автоматически запускает `windeployqt` и складывает helper + Qt DLL/плагины в `src-tauri/gen/projector-qt`, откуда они попадают в ресурсы установщика (`projector/`).
- Windows-рантайм (`mpv`, `ffmpeg`, `ffprobe`, `poppler` `pdftoppm`/`pdfinfo`) скачивается командой `bun run runtime:fetch` (также вызывается в `beforeBuildCommand`) в `native/runtime/win64/bin` и пакуется в ресурсы установщика (`bin/`). Приложение ищет утилиты в `MEDIA54_BIN_DIR`, `<exe>/bin`, `<exe>/resources/bin`, затем в `PATH`.
- Portable-сборка: `bun run portable:build` (или `bun run portable:pack` после `tauri build`) создаёт в `dist-portable/` каталог `Media54/`, zip и один self-extracting exe `Media54_<version>_x64_portable.exe`, содержащие exe приложения, `bin/` и `projector/`.
- Вместо pdfium используется системный `pdftoppm`/`pdfinfo`; вместо `image` crate — `ffmpeg`/системные утилиты.

### Окна Tauri

| Окно | Label | Назначение |
|---|---|---|
| Главное | `main` | Стартовый экран коллекций + вкладки открытых коллекций; также может быть отдельным окном для коллекции |
| Окно коллекции | `workspace-<id>` | Отдельное окно с одной/несколькими вкладками; создаётся при detach |
| Preview | `preview` | Маленькое окно 16:9 (например 320×180, resizable), показывает thumbnail текущего stage |
| Проектор | Qt native helper | Независимое fullscreen native окно на выбранном мониторе; можно открыть несколько окон, пустая сцена остаётся чёрной |

- Кнопка дисплея запускает независимое Qt native окно на выбранном мониторе. Окно не связано с жизненным циклом трека и может оставаться чёрным.
- mpv не создаёт отдельного окна: аудио/тайминг принадлежат master mpv с `vo=null`, а для каждого открытого видео-проектора запускается GPU-only mpv с `--wid`.
- Под Wayland: основной обходной путь — запуск Tauri под `GDK_BACKEND=x11` (XWayland), тогда работает `--wid`. Если это неприемлемо — fallback на полноэкранный mpv средствами композитора; отмечаем как best-effort.

---

## 3. Rust backend: модули и ответственность

### 3.1. Структура файлов

```
src-tauri/
  Cargo.toml
  build.rs             // сборка Qt projector helper (Linux/Windows)
  tauri.conf.json
  capabilities/default.json
  src/
    main.rs / lib.rs   // AppState, stage, команды, окна, lifecycle helper
    model.rs           // Collection, Item, MediaMeta, StageState, события
    store.rs           // app data dirs, atomic write, locks, migration v1
    archive.rs         // экспорт/импорт .m54.zip
    media.rs           // импорт, ffprobe, thumbs, waveform, PDF-страницы
    mpv.rs             // master/проекторный mpv, JSON IPC, volume/fade
native/projector-helper/
  CMakeLists.txt
  main.cpp             // Qt native окно + img/pdf + key events по stdout
```

### 3.2. Зависимости Rust (минимум для скорости)

- `tauri = "2"`, `tauri-plugin-dialog = "2"`, `tauri-plugin-opener = "2"` (или shell открытие файлов).
- `serde`, `serde_json`, `uuid`, `thiserror`.
- `tokio` (или обычные потоки + `std::sync`; для 2 дней допустим `parking_lot`/`std::sync::Mutex` и один поток на mpv).
- `zip` — архивы.
- `image` — ресайз/WebP/JPEG превью картинок.
- `pdfium-render` (предпочтительно, с предсобранным pdfium) — рендер PDF; **альтернатива на случай проблем со сборкой:** `pdftoppm`/`mutool` как sidecar или `mupdf` crate. Проверка — спайк в первый час.
- Никаких `ffmpeg-next`/сборки FFmpeg из исходников: только вызовы готовых бинарников `ffmpeg`/`ffprobe`.
- `walkdir` — сканирование старых коллекций/папок при необходимости.

### 3.3. Хранилище и пути

- Данные приложения: `app.path().app_data_dir()` (Linux `~/.local/share/...`, Windows `%APPDATA%/...`), например `.../media54`.
- Коллекции: `.../collections/<uuid>/`
  - `collection.json` — манифест;
  - `files/` — скопированные файлы (для `storage: "copy"`);
  - `thumbs/` — сжатые превью (WebP/JPEG);
  - `waveforms/` — пики waveform (бинарный или JSON);
  - `archive/` временно при импорте.
- Кэш превью/волн можно хранить в `.../cache/<uuid>/`, чтобы не тащить в архив; в JSON хранить относительные имена/хеши.
- **Атомарная запись:** `collection.json.tmp` → `fsync` → `rename`. Все изменения через `Store` с `Mutex<HashMap<CollectionId, Collection>>`.
- **Debounce сохранения:** фронтенд отправляет `collection_save` не чаще 250–300 мс после последнего изменения (громкость, перетаскивание, заголовок); Rust дополнительно коалесцирует записи. При закрытии окна/приложения — принудительный flush.

### 3.4. JSON коллекции v2

```json
{
  "version": 2,
  "id": "3f0c...",
  "title": "Концерт",
  "createdAt": "2026-12-19T10:00:00Z",
  "updatedAt": "2026-12-19T10:05:00Z",
  "masterVolume": 1.0,
  "limiter": true,
  "items": [
    {
      "id": "a1b2...",
      "type": "video",
      "title": "01 Intro",
      "source": {
        "kind": "copy",
        "path": "files/01-intro.mp4"
      },
      "volume": 0.8,
      "media": {
        "duration": 123.4,
        "videoCodec": "h264",
        "audioCodec": "aac",
        "width": 1920,
        "height": 1080,
        "hasAudio": true
      },
      "thumb": "thumbs/a1b2.webp",
      "waveform": "waveforms/a1b2.bin"
    },
    {
      "id": "c3d4...",
      "type": "audio",
      "title": "Track 2",
      "source": { "kind": "reference", "path": "/music/02.flac" },
      "volume": 1.0,
      "media": { "duration": 240.1, "audioCodec": "flac", "hasAudio": true },
      "thumb": "thumbs/c3d4.webp",
      "waveform": "waveforms/c3d4.bin"
    },
    {
      "id": "e5f6...",
      "type": "presentation",
      "title": "Доклад",
      "source": { "kind": "copy", "path": "files/04.pdf" },
      "pages": 24,
      "pagesDir": "files/04",
      "thumb": "thumbs/e5f6-p1.webp"
    },
    {
      "id": "g7h8...",
      "type": "label",
      "title": "Блок 2"
    }
  ]
}
```

Правила:
- `source.kind`: `"copy"` (относительный путь внутри коллекции) или `"reference"` (абсолютный путь к оригиналу). Для `presentation` только `"copy"`.
- При загрузке для `reference` проверять существование; если файла нет — пункт помечается `missing`, UI показывает бейдж, операции воспроизведения/экспорта с включением файлов возвращают понятную ошибку.
- `volume` по умолчанию `1.0`, диапазон `0..2` (UI 0–200%); `masterVolume` `0..2`.
- `pages`, `pagesDir` для PDF; изображения/PDF-страницы рендерятся/масштабируются лениво.
- Старые коллекции v1 (`~/.media54/<n>/collection.json`) мигрируются без копирования гигабайтов: создаём v2-манифест, существующие файлы считаем `storage: "copy"` и оставляем на месте (либо регистрируем старую папку как папку коллекции), `id` — новый UUID. Миграция идемпотентная, при первом сканировании launcher.

---

## 4. Медиадвижок: mpv + backend audio

### 4.1. Запуск mpv

Один постоянный процесс mpv на приложение (или один на audio/video; для скорости — один с `--idle=yes`):

```
mpv --no-config --idle=yes --no-terminal --input-ipc-server=<ipc> \
    --hwdec=auto-safe --vo=null --ao=auto \
    --volume-max=200 --volume=100 \
    --no-osc --no-input-default-bindings --osd-level=0 \
    --msg-level=all=warn --force-window=no
```

- IPC: Unix socket (`/tmp/media54-mpv-<pid>.sock`) / Windows named pipe (`\\.\pipe\media54-mpv-<pid>`).
- Формат команд: JSON-строки `{ "command": [...] }`, ответы читаются в фоновом потоке.
- Подписки: при старте `observe_property` для `time-pos`, `duration`, `pause`, `eof-reached` либо простой poll `get_property` раз в 100–150 мс (быстрее в реализации, нагрузка минимальна). Наружу в UI — не чаще 10–15 Гц.
- Команды движку:
  - `loadfile <path> replace` + опции `pause=yes/no`, `start=<sec>`, `aid=...`, `vid=...`;
  - `set_property pause true/false`;
  - `seek <sec> absolute+exact`;
  - `stop` (или `loadfile "" replace` для audio-only / снятия видео);
  - `set_property volume <0..200>` (mpv percent; при `volume-max=200` или больше);
  - `set_property af ...` — фильтр лимитера;
  - для видео-проектора отдельный `mpv --vo=gpu --no-audio --wid=<id>`; `sync`/`seek` по `time-pos` из master.
- Аппаратное декодирование: `hwdec=auto-safe`; на Windows — D3D11VA, на Linux — VAAPI/NVDEC через mpv. Убедиться, что при неудаче mpv автоматически откатывается на software.

### 4.2. Громкость > 100%, limiter, фейды

- Итоговая громкость: `effective = track.volume * collection.masterVolume` (0…4 при 200%×200%, но UI ограничивает суммарно/или mpv `volume-max=400` и soft-limiter; проще ограничить каждый множитель 0…2, а итог клампить в 0…2 или 0…4 — зафиксировать: **итог клампим в 0…2.0**, чтобы не перегружать тракт, и показываем в UI итоговый % и дБ).
- mpv `volume` задаём в процентах (`effective * 100`). `--volume-max=200`.
- **Limiter:** всегда включённый `lavfi` фильтр `alimiter` (например `--af=lavfi=[alimiter=limit=0.95:attack=5:release=50:level=false]`; точный синтаксис проверить спайком). При `effective <= 1` можно оставлять для защиты от межсэмпловых пиков; индикатор clipping в UI.
- **Fade in/out:** Rust-планировщик (tokio interval ~16–20 мс или поток) линейно/экспоненциально меняет mpv `volume` за 300–800 мс, не трогая сохранённые `volume`. Отменяемый токен при новом fade/pause/seek. Никаких `setTimeout` в рендерере.
- **Пауза:** `set_property pause true`; звук и видео останавливаются, CPU падает. Опция «остановить при закрытии слайда» — `stop`.
- **Громкость трека/коллекции в JSON:** изменения из UI приходят в Rust, применяются к mpv сразу, сохранение коллекции — debounce 300 мс. При переключении трека/коллекции backend вычисляет effective заново.

### 4.3. VU-визуализация

- Цель: в правой панели и (опционально) в preview окне показывать peak/RMS уровень активного аудио.
- Основной путь: добавить в `--af` цепочку `lavfi` с `astats=metadata=1:reset=1` (или `ebur128`), читать метаданные аудиофильтра через IPC (`af-metadata` / `get_property`) раз в 40–60 мс; парсить RMS/Peak, отдавать в UI событием `player:levels` 20–30 Гц.
- **Спайк в первый час** проверяет доступность метаданных в текущей сборке mpv. Если `af-metadata` не отдаётся:
  - fallback №1: отдельный лёгкий `mpv` audio output в PCM? Не делать в MVP из-за времени;
  - fallback №2: VU-метр на фронтенде по `AnalyserNode` только для случая, когда аудио всё же идёт через WebAudio — не подходит под backend-only;
  - fallback №3 (принятый для MVP): backend отдаёт `playing`, `effectiveVolume`, `position`, а плавная анимация уровня строится по огибающей из waveform/peaks в точке `position` (у нас уже будут peaks для seek-слайдера). Это не точный RMS, но визуализация громкости/уровня работает без второго аудиотракта. Пометить как временное решение, если спайк метаданных не удался.

### 4.4. Stage и окна

- `AppState::stage` хранит: `{ active, collectionId, itemId, kind, title, path, thumbPath, page, pages, pagePath, playing, duration }`. Любое окно может вызвать `stage_show_item(...)`; все окна получают событие `stage:state`.
- **Видео:** master mpv декодирует аудио и владеет таймингом, а каждый Qt projector получает плавный GPU-вывод своего video-only mpv через `--wid`; позиция и pause синхронизируются backend-ом. При отсутствии окон воспроизведение продолжается.
- **Изображения:** Qt helper получает только путь к файлу и показывает одну общую сцену; при отсутствии окон состояние сцены всё равно меняется.
- **PDF:** Qt helper показывает текущую страницу (`pagesDir/<n>.webp`), страницы рендерятся лениво в фоне; `PageUp/PageDown/стрелки/Space/Home/End` в окне проектора и кнопки в UI меняют `stage.page`.
- **Preview:** окно `preview` подписано на `stage:state`; показывает `thumb` текущего элемента (для PDF — thumb текущей страницы), индикатор play/pause и позицию. Никакого отдельного mpv/декодера.

---

## 5. Импорт, превью, waveform, архивы

### 5.1. Импорт файлов и диалог выбора режима

Поток:
1. Пользователь нажимает «Добавить» или бросает файлы в окно (Tauri drag-drop event даёт абсолютные пути).
2. Открывается **ImportDialog** (свой модальный компонент):
   - список выбранных файлов с типами;
   - переключатель «Копировать в коллекцию» / «Оставить по исходному пути» (можно менять для всех сразу; для отдельных файлов — тоже, но в MVP достаточно общего переключателя + принудительный copy для PDF);
   - строки PDF помечены «PDF всегда копируется», переключатель для них disabled;
   - предупреждение для reference: «Если исходный файл переместить/удалить, трек перестанет воспроизводиться»;
   - кнопки «Импортировать» / «Отмена».
3. Frontend вызывает `collection_import_files(collectionId, paths, mode)`. Rust:
   - для `copy`: копирует в `collections/<id>/files/<uuid>.<ext>` (потоково, в фоне; прогресс событием `import:progress`);
   - для `reference`: путь сохраняется как абсолютный; проверка существования;
   - для PDF (`copy`): копирует PDF в `files/`, ставит в очередь рендер страниц (лениво/в фоне; первая страница + thumb сразу);
   - запускает `ffprobe` только для новых файлов, метаданные пишет в JSON; для аудио/видео ставит в очередь thumbnail и waveform (низкий приоритет, отменяемо);
   - возвращает созданные элементы; коллекция сохраняется атомарно.
4. Если импорт долгий — UI не блокируется, показывает прогресс по файлам.

Для папок (если поддерживаем): обходить рекурсивно или отклонять с сообщением — в MVP достаточно файлов; папки — nice-to-have.

### 5.2. Сильно сжатые превью

- **Видео:** постер через ffmpeg (кадр на 10% или 1-й ключевой кадр): `ffmpeg -ss <t> -i file -frames:v 1 -vf scale=320:-2 -c:v libwebp -quality 60 thumb.webp` (или JPEG q=70). Размер ~5–25 КБ.
- **Аудио:** обложка из метаданных, если есть (ffmpeg `-an -vcodec copy`/ffprobe attachments), иначе сгенерированная иконка/градиент; waveform — отдельно.
- **Изображения:** ресайз до 320 px по ширине в WebP q=60; большие исходники не грузить в список/превью (в проекторе — отдельный medium-размер ~1920 px, оригинал только если нужно).
- **PDF:** первая страница в thumb 320 px; страницы для проектора — WebP/JPEG шириной под разрешение монитора (например 1920), рендер лениво по мере показа/кэш.
- Всё в `thumbs/`; та же картинка используется в карточке трека, в окне Preview и для seek-hover превью (если успеем — только постер).
- Для доступа к файлам из WebView: включить asset protocol и динамически разрешать пути через `asset_protocol_scope().allow_file(...)` при импорте/загрузке (или собственный `media://` protocol в Rust).

### 5.3. Seek-слайдер с waveform

- Генерация в `media/thumb.rs` (фоновая очередь, параллелизм 1–2, отмена при удалении/закрытии):
  ```
  ffmpeg -v error -i <file> -vn -ac 1 -ar 8000 -f s16le pipe:1
  ```
  читать поток в Rust, агрегировать min/max в N бакетов (например 1000–2000 на файл), сохранять компактный бинарник `waveforms/<id>.bin` (2 байта на бакет: min/max как i8/u8) + метаданные.
- Фронтенд рисует waveform в `<canvas>` на всю ширину ползунка: фон — пики, поверх — прогресс, hover-время, клик/перетаскивание → `player_seek(sec)` (throttle 50–80 мс при перетаскивании, финальный seek на отпускание).
- Если waveform ещё нет — обычный прогресс-бар; не блокировать play. Для видео без аудио — простой ползунок.
- Кэш переиспользуется между сессиями; при `reference` проверять `mtime+size` или просто считать один раз и хранить в коллекции (при изменении файла можно пересчитать вручную/по кнопке).

### 5.4. Архив коллекции `.m54.zip`

Формат:
```
manifest.json            // Collection v2 (или с относительными путями)
files/...                // файлы с source.kind == "copy" (+ если включили reference)
thumbs/... (опционально) // можно не включать, регенерировать
```
- **Экспорт** `collection_export_archive(collectionId, destPath, includeReferenced: bool)`:
  - пишет `manifest.json` (для копий — относительные пути);
  - добавляет скопированные файлы;
  - если `includeReferenced` — добавляет и файлы `reference`, переписывая их в манифесте как `copy` (или сохраняя пометку); по умолчанию можно не включать, UI-чекбокс «Включить файлы по ссылкам» (для PDF они и так copy);
  - прогресс событием; архив не содержит абсолютных путей машины-источника для copy-файлов.
- **Импорт** `collection_import_archive(zipPath)`:
  - безопасная распаковка (защита от `../` и абсолютных путей);
  - создаёт новый UUID/папку коллекции, переносит файлы, валидирует manifest, мигрирует версии, чинит `reference` при наличии/отсутствии;
  - пересоздаёт недостающие thumbs/waveform в фоне;
  - возвращает новый `Collection`.
- Для скорости: `zip` crate, обычный deflate; большие видео можно писать `Stored` (без сжатия) — быстрее и не грузит CPU.

---

## 6. Frontend (Vue 3 + TS, без PrimeVue)

### 6.1. Структура

```
src/
  main.ts
  App.vue                 // выбор представления по label окна
  api.ts                  // typed invoke/listen обёртки
  types.ts                // Collection, Track, StageState, PlayerState
  state.ts                // reactive store: коллекции, stage, player, мониторы
  views/
    LauncherView.vue      // стартовый экран коллекций
    WorkspaceWindow.vue   // вкладки/окно коллекции
    CollectionPanel.vue   // список треков и правая панель сцены
    PreviewView.vue       // маленькое окно preview
  components/
    TrackCard.vue, ImportDialog.vue, ContextMenu.vue, ConfirmDialog.vue,
    PdfPageThumb.vue, WaveformSeek.vue, VolumeSlider.vue, VuMeter.vue
```

- Pinia можно взять (быстро) или обойтись `reactive`-модулями; главное — store на коллекцию + глобальный `player/stage`.
- Роутинг: по `getCurrentWindow().label`; `preview` — PreviewView, остальные — WorkspaceWindow/Launcher. Проектор — отдельное native Qt-окно, не WebView.
- Стили: перенести текущую тёмную тему/фоны из `assets`, SVG-иконки оставить; CSS-переменные; никаких PrimeVue-классов.

### 6.2. Launcher и мультиколлекции

- **LauncherView** (в окне `main` при запуске, также кнопка «Коллекции» в табах):
  - карточки коллекций: название, число треков, миниатюра первого медиа (или иконка), дата; поиск; кнопки «Новая», «Импорт архива», «Открыть»;
  - действия: переименовать, удалить (свой ConfirmDialog), экспорт архива;
  - кнопка «Открыть в новом окне» у карточки/вкладки.
- **Вкладки:** массив открытых коллекций в окне (store + сохранение в localStorage по label окна). Открытие из launcher добавляет вкладку в текущее окно; «открыть в новом окне» вызывает Rust-команду создания `workspace-<uuid>` (или `WebviewWindow` из `@tauri-apps/api/webviewWindow`), передавая `collectionId`.
- **Синхронизация:** после импорта/сохранения Rust эмитит `collection:changed` с id; другие окна с этой коллекцией перезагружают состояние (или получают патч). В MVP достаточно полной перезагрузки `collection_load` по событию; избегать эха — фронтенд игнорирует событие, если оно вызвано его же сохранением (передавать `sourceWindowLabel` в команде).
- **Detach:** «открепить вкладку» — открыть новое окно `workspace-<id>` и убрать вкладку из текущего (если вкладка была последней — окно остаётся на Launcher или закрывается; проще: Launcher-вкладка всегда доступна).

### 6.3. Список треков: мультивыделение, drag-and-drop, контекстное меню

- Заменить PrimeVue Accordion на собственные карточки:
  - заголовок: drag-handle, иконка типа, `thumb`, название, бейдж `missing` при отсутствии reference-файла, чекбокс/подсветка выделения, кнопка play/pause или раскрытия;
  - содержимое: контролы трека (для видео/аудио — waveform-seek, play/pause, fade in/out, громкость 0–200%, кнопка «Показать»; для изображения — превью и play; для PDF — превью, номер страницы, prev/next, выбор страницы, «Показать»);
  - содержимое монтируется лениво (`v-if` по раскрытию/видимости), список при необходимости виртуализировать (для MVP можно без виртуализации, но не монтировать тяжёлое).
- **Выделение:** `Set<id>`; обычный клик — один, Ctrl/Cmd —toggle, Shift — диапазон; чекбоксы появляются при hover/выделении; Escape снимает; счётчик и bulk-панель (удалить, громкость, в архив? минимум удалить/переместить).
- **Сортировка DnD:** pointer-based или HTML5 DnD с drag-handle; placeholder-линия; перенос группы выделенных; сохранение `collection_save` после drop. Без таймеров `disableDrag`: просто не начинать drag с интерактивных элементов (`@pointerdown.stop` на слайдерах/кнопках).
- **Drop из ОС:** Tauri window drag-drop event → тот же `ImportDialog`; поддержка нескольких файлов; визуальная подсветка зоны.
- **Контекстное меню:** собственный компонент по `@contextmenu`; пункты: «Добавить файл ниже», «Добавить метку ниже», «Переименовать», «Удалить» (учитывает выделение).
- **Редактирование названия:** inline `<input>` + сохранение по Enter/blur.
- **Презентации:** глобальный keydown только в активном/открытом контексте; снимать на unmount; PageUp/PageDown меняют `stage.page`, только если презентация на проекторе/в фокусе.

### 6.4. Правая панель и Preview

- Правая панель (бывший `.controls`):
  - превью сцены (thumbnail текущего элемента или страница PDF);
  - выбор монитора (кнопки/селект из `available_monitors` Tauri, без polling);
  - кнопка «Заглушить» / закрыть сцену;
  - **мастер-громкость коллекции:** `VolumeSlider` 0–200% с отображением % и дБ, VU-метр (peak/RMS полосы) из `player:levels`, индикатор limiter/clip, mute;
  - кнопка открытия/закрытия окна Preview.
- **Preview-окно:** небольшое (320×180 / 16:9), always-on-top, без декора или с минимальной рамкой; показывает сжатый thumb текущего stage, для PDF — thumb страницы, название трека, прогресс/время, play/pause (опционально). При смене stage обновляется по событию. Никакого собственного декодера.
- **Контролы трека:** `VolumeSlider` на трек (0–200%), сохраняется в JSON; fade in/out кнопки вызывают backend `player_fade`; play/pause/stop; seek waveform.

### 6.5. Удаление PrimeVue — чеклист

Удалить из `package.json`: `primevue`, `@primevue/themes`; из кода: импорты `primevue`, `useConfirm`, `ConfirmPopup`, Aura-тему, сервисы. Заменить:
- `Accordion` → `TrackList/TrackCard`;
- `Button` → `ui/AppButton.vue` (или `<button class="btn">`);
- `InputText`/`InputNumber` → `ui/AppInput.vue` / нативный `<input type="number">`;
- `Slider` → `WaveformSeek.vue` и `VolumeSlider.vue`;
- `Popover` → `ui/Popover.vue` на Teleport/позиционировании или простой inline-попап;
- `Dialog`/`ConfirmPopup` → `ui/AppModal.vue`, `ui/ConfirmDialog.vue` на `<dialog>`/Teleport;
- `Menu`/`ContextMenu` → `ui/AppMenu.vue`, `ui/ContextMenu.vue`;
- `Badge` → `<span class="badge">`.
Проверить, что в `dist`/бандле нет PrimeVue-стилей и чанков.

---

## 7. API Rust ↔ Frontend (минимальный набор команд)

### Collections
- `collections_list() -> Vec<CollectionSummary>` (id, title, itemCount, coverThumb, updatedAt)
- `collection_create(title) -> Collection`
- `collection_load(id) -> Collection`
- `collection_save(collection, sourceWindow) -> ()` (атомарно, debounce на фронте)
- `collection_rename(id, title) -> ()`
- `collection_delete(id) -> ()`
- `collection_import_files(id, paths, mode: "copy"|"reference") -> Vec<Track>` (+ `import:progress` events)
- `collection_export_archive(id, dest, includeReferenced: bool)` (+ progress)
- `collection_import_archive(zipPath) -> Collection`
- `collection_scan_legacy() -> Vec<CollectionSummary>` / авто-миграция при `collections_list`

### Playback / stage
- `stage_show_item(collectionId, itemId, opts?: { start?: number, autoplay?: boolean })`
- `stage_pause()`, `stage_resume()`, `stage_seek(sec)`, `stage_close()`
- `open_projector_window(index)` — открыть независимое Qt-окно проектора на мониторе
- повторное нажатие кнопки дисплея фокусирует уже открытое native окно
- `close_projector`: закрытие окна — по `Escape` в самом Qt-окне; stage при этом не меняется
- `pdf_set_page(page)` (или в `stage_show_item`/`stage_seek` для presentation)
- `player_set_item_volume(collectionId, itemId, volume)` — применить + сохранить (debounce)
- `player_set_master_volume(collectionId, volume)`
- `player_fade(kind: "in"|"out", pauseAfter: bool, ms?)`
- `player_set_muted(bool)` (или block)
- `player_get_state() -> PlayerState`
- `preview_toggle(open?: bool)`, `projector_toggle`/`window_open_collection(id)`, `window_detach_collection(id)`

### Events (Tauri `emit`)
- `stage:state` — при смене сцены/страницы/дисплея;
- `player:state` — 10–15 Гц во время воспроизведения: `{ itemId, position, duration, paused, effectiveVolume, mode }`;
- `player:levels` — 20–30 Гц `{ rms, peak, clipping }` (или fallback по waveform);
- `collection:changed` — `{ collectionId, sourceWindow }`;
- `import:progress`, `archive:progress`.

DTO и типы продублировать в `src/api/types.ts` вручную (для скорости без кодогенерации) — строго синхронизировать при изменениях.

---

## 8. План на 2 дня (по часам, с критическим путём)

> Расчёт: 2 дня × 8–10 часов. Если работают 2 человека — backend (Rust/медиа/архивы) и frontend (Vue/UI/окна) идут параллельно, интеграция по контракту из раздела 7.

### День 1 — фундамент и воспроизведение

| Время | Задача | Результат |
|---|---|---|
| 0:00–0:30 | **Спайки:** Tauri 2 hello-window в окружении; mpv IPC + `volume=200` + `alimiter` + проверка `af-metadata`; `pdfium-render` сборка/запуск; проверить `--wid`/позиционирование на Linux и Windows | Зафиксированы рабочие варианты и fallback; риск-лист закрыт |
| 0:30–1:30 | Каркас Tauri 2 + Vue 3/Vite/TS, удалить PrimeVue/Electron-зависимости из нового фронта, настроить окна (`main`, `preview`, `projector`), capabilities, asset protocol, env-пути к бинарникам | `tauri dev` открывает пустое окно, сборка проходит |
| 1:30–3:30 | Rust `model.rs` + `store.rs`: Collection v2, UUID, атомарное сохранение, локи, список/создание/загрузка/удаление/переименование коллекций; миграция v1 из `~/.media54` | CRUD коллекций через invoke; старые коллекции видны |
| 3:30–5:00 | Импорт: `ImportDialog`-модель на фронте; Rust `import.rs`: copy/reference, PDF always copy, ffprobe метаданные, копирование, базовая очередь | Импорт файлов работает, JSON v2 корректен |
| 5:00–6:30 | Превью и thumbs: `media/thumb.rs` для видео (ffmpeg), картинок (`image`), PDF (pdfium первая страница/лениво); очередь с отменой; asset URL | В списке есть сжатые превью, PDF копируется и рендерится |
| 6:30–8:00 | mpv движок: процесс, IPC-клиент, команды load/pause/seek/stop/volume/limiter/fade, poll состояния, события; `stage.rs` show video/audio/image/pdf; projector-окно и вывод mpv | Видео/аудио играет, громкость 0–200% работает, limiter и fade в backend |
| 8:00–9:00 | Ручной smoke-тест mpv на Linux (+ Windows, если доступен): H.264/AAC, HEVC, MKV, аудио-only, seek, смена трека, пауза; замер CPU | Рабочий playback-слой; известные ограничения зафиксированы |

### День 2 — UI, мультиоконность, архивы, стабилизация

| Время | Задача | Результат |
|---|---|---|
| 0:00–1:30 | `LauncherView` + `WorkspaceView` + вкладки коллекций + detach в новое окно (`workspace-*`), синхронизация `collection:changed`, сохранение вкладок | Несколько коллекций вкладками и отдельными окнами |
| 1:30–3:00 | Кастомный `TrackList/TrackCard`: ленивое раскрытие, play/pause, seek-waveform (без waveform пока прогресс), контролы, редактирование названия, удаление; Drag-and-drop сортировка; мультивыделение + bulk delete; контекстное меню | Полноценный список без PrimeVue |
| 3:00–4:00 | Drop файлов из ОС → ImportDialog; превью-окно `PreviewView` (thumbnail текущего stage, обновление по событиям); правая панель: мастер-громкость, VU-метр, выбор монитора, block/close, кнопка Preview | Preview-окно и панель громкости работают |
| 4:00–5:30 | Waveform: очередь генерации peaks через ffmpeg, бинарный кэш, `<canvas>` в `WaveformSeek`; прогресс/буферизация не нужна; hover/seek | Seek-слайдер с аудиовизуализацией |
| 5:30–6:30 | PDF-презентации: ленивый рендер страниц, навигация PageUp/PageDown/кнопки/диалог страниц, показ на проекторе; `Slide`-логика на stage-событиях | PDF-треки работают как раньше |
| 6:30–7:30 | Архивы: экспорт `.m54.zip`, импорт с безопасной распаковкой и прогрессом, опция includeReferenced; UI-диалоги; проверка roundtrip | Импорт/экспорт коллекций |
| 7:30–8:30 | Полировка и баги: миграция v1, missing reference, debounce сохранения, закрытие окон/приложения (flush), удаление файлов при delete/cleanup, пустые состояния, горячие клавиши | Стабильный MVP |
| 8:30–9:30 | Сборка `tauri build` под Linux и Windows (или хотя бы Linux + запуск Windows-сборки), bundle mpv/ffmpeg/pdfium, чистая установка, чеклист приёмки, замеры запуска/CPU | Готовый дистрибутив и отчёт |

### Если время начало гореть (порядок урезания)

1. Живое обновление Preview-кадра (оставить только thumbnail) — уже в плане.
2. Виртуализация списка треков (оставить ленивое монтирование содержимого).
3. PDF-диалог выбора страниц сеткой (оставить prev/next/ввод номера).
4. `includeReferenced` при экспорте (по умолчанию экспортировать только copy + предупреждение; чекбокс — если успеем).
5. Мультивыделение drag-группой (оставить одиночный drag + bulk delete).
6. Генерация waveform для видео (сначала аудио; для видео — по мере сил, тот же ffmpeg-путь).
7. Wayland-нативное позиционирование mpv (X11/Windows обязательны; Wayland — XWayland).
8. Сборка под вторую ОС: минимум smoke на Linux, Windows — если окружение готово; CI-матрица после дедлайна.

---

## 9. Критерии приёмки (MVP)

- [ ] `package.json` не содержит `primevue`, `@primevue/themes`; в UI нет PrimeVue-компонентов/стилей.
- [ ] Запуск приложения открывает Launcher < ~1.5 с; при старте не запускаются ffprobe/ffmpeg для всех треков, нет генерации превью всех видео.
- [ ] Коллекции открываются: несколько вкладок в одном окне; коллекция может быть открыта отдельным окном; изменения сохраняются и не конфликтуют.
- [ ] Импорт файлов предлагает copy/reference; PDF всегда copy; путь/режим в JSON v2; старые коллекции v1 мигрируют и открываются.
- [ ] Видео играет через mpv с hwdec (где доступно), звук идёт из backend, пауза/seek/стоп работают, CPU на 1080p H.264 заметно ниже прежнего MSE+ffmpeg-транскода.
- [ ] Громкость трека и коллекции 0–200%, limiter, fade in/out, VU-метр в правой панели; значения сохраняются в `collection.json` (debounce/атомарно).
- [ ] Маленькое окно Preview показывает сжатый thumbnail текущего контента и обновляется при смене слайда/страницы/трека.
- [ ] Seek-слайдер аудио/видео показывает waveform (или корректно деградирует до прогресс-бара, пока пики считаются).
- [ ] Мультивыделение, drag-and-drop сортировка, drop файлов из ОС, контекстное меню.
- [ ] Импорт/экспорт `.m54.zip` (туда-обратно), защита от path traversal, прогресс.
- [ ] Изображения и PDF-презентации выводятся в выбранный монитор; block/close работают; пустой/остановленный projector остаётся чёрным; Preview не запускает второй декодер.
- [ ] Видео играет при 0, 1 и нескольких открытых проекторах; открытие/закрытие projector не прерывает воспроизведение.
- [ ] Linux и Windows: сборка запускается; Qt helper собирается и находится рядом с бинарником (`media54-projector-helper` / `media54-projector-helper.exe`); есть понятные ошибки при отсутствии mpv/ffmpeg/pdftoppm/Qt/XWayland. Windows MSI/NSIS включают Qt DLL helper'а и `mpv`/`ffmpeg`/`ffprobe`/`poppler`; portable exe/zip содержит всё необходимое.

---

## 10. Риски и заранее заготовленные обходы

| Риск | Вероятность | Обход / решение |
|---|---|---|
| Сборка/поставка `pdfium` или `mpv` под нужную ОС | Средняя | Спайк в 0:00–0:30. pdfium: готовые бинарники + `pdfium-render`; fallback — `pdftoppm`/`mutool` sidecar. mpv: готовый бинарник в `resources/bin`, fallback — искать системный `mpv` и предупреждать |
| Позиционирование mpv на нужном мониторе (Wayland) | Средняя | Windows/X11: `--wid` в окно проектора или borderless по координатам; Linux Wayland: запуск под `GDK_BACKEND=x11`/XWayland; в худшем случае — mpv fullscreen на активном мониторе + инструкция |
| VU-метаданные недоступны через IPC | Средняя | Спайк; fallback — огибающая из peaks waveform по текущей позиции (плавный индикатор) или отказ от точного RMS в MVP с пометкой |
| Не успеть всё за 2 дня | Высокая | Строгий cut-line из раздела 8; сначала вертикальный срез «коллекция → импорт → mpv → volume/fade → UI», архивы/PDF-полировка — во второй половине дня 2 |
| Ошибки синхронизации нескольких окон | Средняя | В MVP одно состояние в Rust — источник истины; фронт после `collection:changed` перезагружает коллекцию; не держать долгоживущие несохранённые правки |
| Размер/сложность Rust-кода | Средняя | Никаких лишних абстракций: один mpv-процесс, простой poll свойств, `serde_json`, один глобальный `AppState` в `Mutex`; трейт `MediaEngine` — тонкий |
| Потеря функций старого приложения | Средняя | Чеклист по существующим компонентам (`AudioControls`, `VideoControls`, `ImageControls`, `PresentationControls`, `Slide`, `RootView`) пройти перед финальным smoke |

---

## 11. Что сделать до старта кодинга (первые 30 минут)

1. Проверить наличие в окружении: `cargo`, `rustc`, Tauri CLI, `webkit2gtk-4.1`, `mpv`, `ffmpeg`, `ffprobe`, Windows-тулчейн/машина для smoke.
2. Запустить одноминутные спайки:
   - `mpv --no-config --idle=yes --input-ipc-server=/tmp/t.sock --volume-max=200 --af=lavfi=[alimiter=limit=0.95] file.mp4` + команды через `socat`/Python: громкость 200, pause, seek, `get_property af-metadata`;
   - `--wid`/`--geometry`/`--fullscreen` на двух мониторах (или виртуальных);
   - сборка минимального Tauri 2 + Vue проекта;
   - `pdfium-render` рендер первой страницы PDF в WebP/PNG.
3. Зафиксировать выбранные бинарники/версии и пути в `resources/bin`; создать `docs/PLAN_TAURI2_MPV.md` как чеклист (этот файл).

---

## 12. После 2-дневного MVP (не делать сейчас)

- Заменить mpv-процесс на встроенный libmpv render API (если понадобится встраивание видео в WebView/несколько слоёв).
- Живое превью и расширенный VU/RMS, нормализация громкости (ReplayGain/loudnorm), эквалайзер.
- Несколько одновременных проекторов и сцен.
- Виртуализация больших коллекций, расширенный поиск/теги.
- CI-сборка Windows+Linux, подпись, автообновление.
- Полное удаление старых Electron-файлов и зависимостей после подтверждения паритета.
