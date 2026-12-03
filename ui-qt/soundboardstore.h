#pragma once

#include <QObject>
#include <QString>
#include <QVariantList>
#include <QVariantMap>

// Temporary local persistence / audio stub for the Soundboard dock.
//
// The Rust Soundboard audio backend is a follow-up (see SOUNDBOARD.md §5), so
// this adapter keeps the dock useful without changing the component API:
//
//   * padTriggered / padReleased / stopAllRequested only update a status line
//     and the log;
//   * padAdded / padRemoved / padPatched rewrite a small JSON document with
//     QSaveFile. The panel passes its whole model, so the store never owns UI
//     state and never invents ids;
//   * the document is loaded once at startup and pushed through
//     SoundboardPanel::setPads().
//
// The file is a temp file in normal runs and <verify-dir>/soundboard-pads.json
// in evidence runs, so no user profile is touched. When the real FFI lands,
// persist() becomes the settings write and noteTriggered()/noteReleased() call
// the engine; nothing in the QML components changes.
class SoundboardStore : public QObject
{
    Q_OBJECT
    Q_PROPERTY(QString storagePath READ storagePath NOTIFY storagePathChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY statusTextChanged)
    Q_PROPERTY(QString lastAction READ lastAction NOTIFY lastActionChanged)
    Q_PROPERTY(int padCount READ padCount NOTIFY statusTextChanged)

public:
    explicit SoundboardStore(QObject *parent = nullptr);

    QString storagePath() const { return m_storagePath; }
    QString statusText() const { return m_statusText; }
    QString lastAction() const { return m_lastAction; }
    int padCount() const { return m_padCount; }

    void setStoragePath(const QString &path);

    // Returns the persisted pads (empty when the file is absent or invalid).
    Q_INVOKABLE QVariantList load();

    // Rewrites the temp document atomically from the panel's pad model.
    Q_INVOKABLE bool persist(const QVariantList &pads);

    // Stub audio hooks: these only update the status bar and the log.
    Q_INVOKABLE void noteTriggered(const QVariantMap &pad);
    Q_INVOKABLE void noteReleased(const QString &padId);
    Q_INVOKABLE void noteStopAll();
    Q_INVOKABLE void noteBrowse(const QString &padId);

signals:
    void storagePathChanged();
    void statusTextChanged();
    void lastActionChanged();

private:
    void setStatus(const QString &status);
    void setLastAction(const QString &action);

    QString m_storagePath;
    QString m_statusText = QStringLiteral("soundboard: no pads loaded");
    QString m_lastAction;
    int m_padCount = 0;
};
