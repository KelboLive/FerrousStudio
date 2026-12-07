#pragma once

#include <QObject>
#include <QString>

// Clipboard image helper for "Paste image as source".
//
// QML cannot turn the clipboard's QImage into a file the engine can open, so
// this tiny object does exactly that and nothing else: when the clipboard holds
// an image it writes one PNG into the app's config directory (a serviceable
// path that survives a restart) and returns it. The caller adds it through the
// normal source path (SourcesPanel.addLocalFile), so this class never touches
// EngineBridge or the source catalog.
//
// `hasImage` follows QClipboard::dataChanged, so a menu row can show the real
// state without polling. Nothing is read from the clipboard until the command
// runs, and the image is never uploaded anywhere.
class ClipboardBridge final : public QObject
{
    Q_OBJECT

    Q_PROPERTY(bool hasImage READ hasImage NOTIFY changed)
    Q_PROPERTY(QString lastSavedPath READ lastSavedPath NOTIFY saved)
    Q_PROPERTY(QString lastError READ lastError NOTIFY changed)

signals:
    void changed();
    // Emitted only after a PNG was written, with lastSavedPath set.
    void saved();

public:
    explicit ClipboardBridge(QObject *parent = nullptr);
    ~ClipboardBridge() override = default;

    bool hasImage() const;
    QString lastSavedPath() const { return m_lastSavedPath; }
    QString lastError() const { return m_lastError; }

    // Writes the clipboard image as <config>/clipboard/<prefix>-<timestamp>.png.
    // Returns the native path, or "" with `lastError` set when there is no image
    // or the write fails. Never overwrites an existing file.
    Q_INVOKABLE QString saveImagePng(const QString &prefix);

private:
    QString clipboardDir() const;

    QString m_lastSavedPath;
    QString m_lastError;
};
