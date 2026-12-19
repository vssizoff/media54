# Media54

Медиапрезентер для проектора: коллекции аудио, видео, изображений и PDF-презентаций, независимые полноэкранные окна проектора, управление громкостью и плавные переходы. Приложение написано на Tauri 2 + Vue 3, воспроизведение — через mpv, превью и waveform — через ffmpeg/ffprobe, PDF — через poppler.

## Установка

### Windows

- **Установщик**: `Media54_<версия>_x64-setup.exe` (NSIS) или `Media54_<версия>_x64_en-US.msi`.
- **Portable**: `Media54_<версия>_x64_portable.exe` — один самораспаковывающийся файл. При первом запуске он распаковывает содержимое в `%LOCALAPPDATA%\Media54\portable\<версия>` и запускает приложение. Также доступен обычный zip-архив.

В Windows-сборку уже входят mpv, ffmpeg, ffprobe, poppler (`pdftoppm`, `pdfinfo`), Qt-helper `media54-projector-helper.exe` и необходимые Qt DLL/плагины — ничего дополнительно устанавливать не нужно.

### Linux

В пакет (.deb/AppImage) встроен Qt-helper `media54-projector-helper` (устанавливается в `/usr/lib/Media54/projector/`), поэтому Qt-приложение проектора собирать не нужно.

Внешние мультимедиа-утилиты в пакет не входят — установите их из репозиториев дистрибутива:

**Debian / Ubuntu / Mint**
```bash
sudo apt update
sudo apt install mpv ffmpeg poppler-utils
```

**Fedora**
```bash
sudo dnf install mpv ffmpeg poppler-utils
```
(пакеты `mpv` и `ffmpeg` на Fedora доступны из репозитория RPM Fusion)

**Arch Linux / Manjaro**
```bash
sudo pacman -S mpv ffmpeg poppler
```

**openSUSE**
```bash
sudo zypper install mpv ffmpeg poppler-tools
```

Проверка:
```bash
mpv --version
ffmpeg -version && ffprobe -version
pdftoppm -v && pdfinfo -v
```

Для работы встроенного Qt-helper'а обычно уже достаточно установленных в системе библиотек Qt 6 (`Qt6Core`, `Qt6Gui`, `Qt6Widgets`, плагин `platforms/libqxcb.so`). Если проектор не открывается, установите Qt 6 runtime:

```bash
# Debian / Ubuntu
sudo apt install libqt6core6 libqt6gui6 libqt6widgets6 qt6-qpa-plugins libxcb-cursor0 libxkbcommon-x11-0

# Fedora
sudo dnf install qt6-qtbase qt6-qtsvg

# Arch
sudo pacman -S qt6-base qt6-svg
```

На Linux проектор работает через X11/XWayland (helper запускается с `QT_QPA_PLATFORM=xcb`). В сессии Wayland при необходимости запускайте приложение с `GDK_BACKEND=x11`.

## Данные приложения

Коллекции и настройки хранятся в каталоге данных приложения:

- Windows: `%APPDATA%\com.sizoff.media54`
- Linux: `~/.local/share/com.sizoff.media54`

## Сборка из исходников

Требуются Rust, Bun, CMake и Qt 6 (Core/Gui/Widgets) для сборки helper'а.

### Windows

```powershell
bun install
bun run runtime:fetch   # скачать mpv/ffmpeg/poppler в native/runtime/win64/bin
bun run tauri build     # MSI + NSIS; helper и Qt DLL подготавливаются в build.rs
bun run portable:pack   # опционально: portable каталог, zip и self-extracting exe в dist-portable/
```

Для `build.rs` нужен `windeployqt.exe` из Qt 6 (задайте `QTDIR` или `CMAKE_PREFIX_PATH`, например `C:\Qt\6.8.3\msvc2022_64`).

### Linux

Установите зависимости сборки:

```bash
# Debian / Ubuntu
sudo apt install build-essential cmake pkg-config \
  libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev libayatana-appindicator3-dev \
  libxdo-dev libssl-dev libsoup-3.0-dev libjavascriptcoregtk-4.1-dev \
  qt6-base-dev qt6-base-dev-tools qt6-qpa-plugins libqt6svg6
```

```bash
bun install
bun run tauri build
```

## Документация

Архитектура и план миграции на Tauri 2 + mpv: [docs/PLAN_TAURI2_MPV.md](docs/PLAN_TAURI2_MPV.md).
