#include "clipboardbridge.h"

#include <QClipboard>
#include <QDateTime>
#include <QDir>
#include <QFileInfo>
#include <QGuiApplication>
#include <QImage>
#include <QMimeData>
#include <QStandardPaths>

#include <QDebug>

ClipboardBridge::ClipboardBridge(QObject *parent)
    : QObject(parent)
{
    QClipboard *clipboard = QGuiApplication::clipboard();
    if (clipboard == nullptr)
        return;
    connect(clipboard, &QClipboard::dataChanged, this, [this]() {
        m_lastError.clear();
        emit changed();
    });
}

bool ClipboardBridge::hasImage() const
{
    const QClipboard *clipboard = QGuiApplication::clipboard();
    const QMimeData *mime = clipboard != nullptr ? clipboard->mimeData() : nullptr;
    return mime != nullptr && mime->hasImage();
}

QString ClipboardBridge::clipboardDir() const
{
    // Same rule as the shell's other writable state: an explicit
    // FERROUS_CONFIG_DIR (evidence runs, isolated tests) wins, otherwise the
    // per-user app data directory.
    const QByteArray configOverride = qgetenv("FERROUS_CONFIG_DIR");
    const QString base = configOverride.isEmpty()
        ? QStandardPaths::writableLocation(QStandardPaths::AppDataLocation)
        : QString::fromLocal8Bit(configOverride);
    return QDir(base).filePath(QStringLiteral("clipboard"));
}

QString ClipboardBridge::saveImagePng(const QString &prefix)
{
    m_lastError.clear();
    m_lastSavedPath.clear();

    const QClipboard *clipboard = QGuiApplication::clipboard();
    const QImage image = clipboard != nullptr ? clipboard->image() : QImage();
    if (image.isNull()) {
        m_lastError = QStringLiteral("The clipboard does not contain an image.");
        emit changed();
        return {};
    }

    QString stem = prefix.trimmed();
    if (stem.isEmpty())
        stem = QStringLiteral("clipboard");
    // Keep the file name portable: the timestamp already makes it unique, so a
    // prefix with path separators is reduced to its last component.
    stem = QFileInfo(stem).fileName();
    if (stem.isEmpty())
        stem = QStringLiteral("clipboard");

    const QString dirPath = clipboardDir();
    if (!QDir().mkpath(dirPath)) {
        m_lastError = QStringLiteral("Could not create %1.").arg(QDir::toNativeSeparators(dirPath));
        emit changed();
        return {};
    }

    const QString stamp =
        QDateTime::currentDateTime().toString(QStringLiteral("yyyyMMdd-HHmmss"));
    QString path = QDir(dirPath).filePath(QStringLiteral("%1-%2.png").arg(stem, stamp));
    int suffix = 2;
    while (QFileInfo::exists(path)) {
        path = QDir(dirPath).filePath(
            QStringLiteral("%1-%2-%3.png").arg(stem, stamp).arg(suffix));
        ++suffix;
    }

    if (!image.save(path, "PNG")) {
        m_lastError = QStringLiteral("Could not write %1.").arg(QDir::toNativeSeparators(path));
        emit changed();
        return {};
    }

    m_lastSavedPath = QDir::toNativeSeparators(path);
    qInfo().noquote() << "clipboard: image saved to" << m_lastSavedPath
                      << "(" << image.width() << "x" << image.height() << ")";
    emit saved();
    emit changed();
    return m_lastSavedPath;
}
