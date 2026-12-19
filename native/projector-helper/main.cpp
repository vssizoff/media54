// Нативная поверхность проектора Media54.
//
// Процесс печатает WId окна первой строкой stdout. Rust передаёт этот handle
// mpv через --wid, поэтому видеокадры идут напрямую в GPU без WebView/JPEG.
//
// Ввод команд (JSON-строки из stdin) читается в фоновом потоке и разбирается
// в GUI-потоке по таймеру: это работает одинаково на Linux и Windows, где
// QSocketNotifier не поддерживает stdin.

#include <QApplication>
#include <QByteArray>
#include <QImage>
#include <QJsonDocument>
#include <QJsonObject>
#include <QKeyEvent>
#include <QList>
#include <QPainter>
#include <QScreen>
#include <QTimer>
#include <QWidget>
#include <deque>
#include <iostream>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <utility>

#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <fcntl.h>
#include <io.h>
#include <windows.h>
#endif

namespace {

QString normalizedScreenName(QString name) {
    name.remove(QStringLiteral("\\\\.\\"));
    return name;
}

QScreen *selectScreen(int screenIndex, const QRect &expected, const QString &name,
                      const QList<QScreen *> &screens) {
    if (!name.isEmpty()) {
        const QString wanted = normalizedScreenName(name);
        for (QScreen *screen : screens) {
            if (screen->name().compare(name, Qt::CaseInsensitive) == 0
                || normalizedScreenName(screen->name()).compare(wanted, Qt::CaseInsensitive) == 0) {
                return screen;
            }
        }
    }
    if (expected.isValid()) {
        for (QScreen *screen : screens) {
            if (screen->geometry() == expected) return screen;
        }
        // Tauri отдаёт геометрию в физических пикселях, а Qt — в
        // device-independent пикселях. На Windows с масштабированием 125–200%
        // сравниваем размеры с учётом devicePixelRatio.
        QScreen *nearest = nullptr;
        qint64 bestDistance = 0;
        for (QScreen *screen : screens) {
            const QRect geometry = screen->geometry();
            const qreal dpr = screen->devicePixelRatio();
            const bool sameSize =
                geometry.size() == expected.size()
                || (qRound(geometry.width() * dpr) == expected.width()
                    && qRound(geometry.height() * dpr) == expected.height());
            if (!sameSize) continue;
            const QPoint delta = geometry.topLeft() - expected.topLeft();
            const qint64 distance = qAbs(delta.x()) + qAbs(delta.y());
            if (!nearest || distance < bestDistance) {
                nearest = screen;
                bestDistance = distance;
            }
        }
        if (nearest) return nearest;
    }
    return screens.value(screenIndex, QApplication::primaryScreen());
}

struct InputQueue {
    std::mutex mutex;
    std::deque<std::string> lines;
    bool closed = false;
};

} // namespace

class ProjectorSurface final : public QWidget {
public:
    explicit ProjectorSurface(int screenIndex, const QRect &expected, const QString &name,
                              QWidget *parent = nullptr)
        : QWidget(parent), input(std::make_shared<InputQueue>()) {
        setAttribute(Qt::WA_NativeWindow);
        setAttribute(Qt::WA_OpaquePaintEvent);
        setAutoFillBackground(true);
        setStyleSheet("background: #000000;");
        setWindowTitle("Media54 Projector");
        setWindowFlag(Qt::FramelessWindowHint, true);
        setCursor(Qt::BlankCursor);
        setFocusPolicy(Qt::StrongFocus);

        QScreen *screen = selectScreen(screenIndex, expected, name, QApplication::screens());
        if (screen) {
            setScreen(screen);
            setGeometry(screen->geometry());
        }

        startInputReader();

        auto *timer = new QTimer(this);
        connect(timer, &QTimer::timeout, this, [this] { pollInput(); });
        timer->start(15);
    }

protected:
    void paintEvent(QPaintEvent *) override {
        QPainter painter(this);
        painter.fillRect(rect(), Qt::black);
        if (!image.isNull()) {
            const QSize target = image.size().scaled(size(), Qt::KeepAspectRatio);
            painter.setRenderHint(QPainter::SmoothPixmapTransform);
            painter.drawImage(QRect(QPoint((width() - target.width()) / 2,
                                           (height() - target.height()) / 2), target), image);
        }
    }

    void keyPressEvent(QKeyEvent *event) override {
        if (event->key() == Qt::Key_Escape) {
            close();
            return;
        }
        const char *command = nullptr;
        switch (event->key()) {
        case Qt::Key_PageDown:
        case Qt::Key_Right:
        case Qt::Key_Space:
            command = "next";
            break;
        case Qt::Key_PageUp:
        case Qt::Key_Left:
            command = "prev";
            break;
        case Qt::Key_Home:
            command = "first";
            break;
        case Qt::Key_End:
            command = "last";
            break;
        default:
            break;
        }
        if (!command) {
            QWidget::keyPressEvent(event);
            return;
        }
        QJsonObject message;
        message["key"] = QString::fromLatin1(command);
        std::cout << QJsonDocument(message).toJson(QJsonDocument::Compact).toStdString() << std::endl;
    }

private:
    void startInputReader() {
        const auto queue = input;
        std::thread([queue] {
            std::string line;
            while (std::getline(std::cin, line)) {
                if (!line.empty() && line.back() == '\r') line.pop_back();
                {
                    std::lock_guard<std::mutex> lock(queue->mutex);
                    queue->lines.push_back(std::move(line));
                }
            }
            std::lock_guard<std::mutex> lock(queue->mutex);
            queue->closed = true;
        }).detach();
    }

    void pollInput() {
        std::deque<std::string> lines;
        bool closed = false;
        {
            std::lock_guard<std::mutex> lock(input->mutex);
            lines.swap(input->lines);
            closed = input->closed;
        }
        for (const auto &line : lines) {
            const auto message = QJsonDocument::fromJson(QByteArray::fromStdString(line)).object();
            if (message.contains("image")) {
                const auto path = message.value("image").toString();
                image = path.isEmpty() ? QImage() : QImage(path);
                update();
            } else if (message.value("focus").toBool()) {
                focusProjector();
            }
        }
        if (closed) close();
    }

    void focusProjector() {
#ifdef _WIN32
        const HWND hwnd = reinterpret_cast<HWND>(winId());
        if (hwnd) {
            if (IsIconic(hwnd)) ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
            BringWindowToTop(hwnd);
        }
#endif
        raise();
        activateWindow();
    }

    std::shared_ptr<InputQueue> input;
    QImage image;
};

int main(int argc, char **argv) {
    QApplication app(argc, argv);
#ifdef _WIN32
    // \r\n-трансляция не нужна: Rust читает строку handle и JSON-строки.
    _setmode(_fileno(stdin), _O_BINARY);
    _setmode(_fileno(stdout), _O_BINARY);
#endif
    const int screenIndex = argc > 1 ? std::atoi(argv[1]) : 0;
    const int x = argc > 2 ? std::atoi(argv[2]) : 0;
    const int y = argc > 3 ? std::atoi(argv[3]) : 0;
    const int width = argc > 4 ? std::atoi(argv[4]) : 0;
    const int height = argc > 5 ? std::atoi(argv[5]) : 0;
    const QString name = argc > 6 ? QString::fromLocal8Bit(argv[6]) : QString();
    const QRect expected(x, y, width, height);
    ProjectorSurface surface(screenIndex, expected, name);
    surface.showFullScreen();
    surface.activateWindow();
    surface.setFocus();
    // На Windows winId() — HWND, на Linux — X11 Window; оба помещаются в quintptr.
    const quintptr handle = reinterpret_cast<quintptr>(surface.winId());
    std::cout << handle << std::endl;
    return app.exec();
}
