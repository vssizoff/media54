// Нативная поверхность проектора Media54.
//
// Процесс печатает WId окна первой строкой stdout. Rust передаёт этот handle
// mpv через --wid, поэтому видеокадры идут напрямую в GPU без WebView/JPEG.

#include <QApplication>
#include <QImage>
#include <QJsonDocument>
#include <QJsonObject>
#include <QKeyEvent>
#include <QPainter>
#include <QScreen>
#include <QSocketNotifier>
#include <QWidget>
#include <iostream>
#include <unistd.h>

static QScreen *selectScreen(int screenIndex, const QRect &expected, const QString &name) {
    const auto screens = QApplication::screens();
    if (!name.isEmpty()) {
        for (QScreen *screen : screens) {
            if (screen->name().compare(name, Qt::CaseInsensitive) == 0) return screen;
        }
    }
    if (expected.isValid()) {
        for (QScreen *screen : screens) {
            if (screen->geometry() == expected) return screen;
        }
        QScreen *nearest = nullptr;
        qint64 bestDistance = 0;
        for (QScreen *screen : screens) {
            if (screen->geometry().size() != expected.size()) continue;
            const QPoint delta = screen->geometry().topLeft() - expected.topLeft();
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

class ProjectorSurface final : public QWidget {
public:
    explicit ProjectorSurface(int screenIndex, const QRect &expected, const QString &name,
                              QWidget *parent = nullptr)
        : QWidget(parent), inputNotifier(new QSocketNotifier(fileno(stdin), QSocketNotifier::Read, this)) {
        setAttribute(Qt::WA_NativeWindow);
        setAttribute(Qt::WA_OpaquePaintEvent);
        setAutoFillBackground(true);
        setStyleSheet("background: #000000;");
        setWindowTitle("Media54 Projector");
        setWindowFlag(Qt::FramelessWindowHint, true);
        setCursor(Qt::BlankCursor);
        setFocusPolicy(Qt::StrongFocus);

        QScreen *screen = selectScreen(screenIndex, expected, name);
        if (screen) setGeometry(screen->geometry());

        connect(inputNotifier, &QSocketNotifier::activated, this, [this] { readCommands(); });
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
    void readCommands() {
        // Read only what is available; waiting for another line here freezes Qt.
        char buffer[4096];
        const auto count = ::read(fileno(stdin), buffer, sizeof(buffer));
        if (count == 0) { close(); return; }
        if (count < 0) return;
        pending.append(buffer, count);
        while (const auto end = pending.indexOf('\n') + 1) {
            const auto message = QJsonDocument::fromJson(pending.first(end)).object();
            pending.remove(0, end);
            if (message.contains("image")) {
                const auto path = message.value("image").toString();
                image = path.isEmpty() ? QImage() : QImage(path);
                update();
            } else if (message.value("focus").toBool()) {
                raise();
                activateWindow();
            }
        }
    }

    QSocketNotifier *inputNotifier;
    QImage image;
    QByteArray pending;
};

int main(int argc, char **argv) {
    QApplication app(argc, argv);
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
    std::cout << static_cast<unsigned long long>(surface.winId()) << std::endl;
    return app.exec();
}
