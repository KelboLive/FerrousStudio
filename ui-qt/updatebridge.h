#pragma once

#include <QObject>
#include <QString>
#include <QTimer>

class QNetworkAccessManager;
class QNetworkReply;
class QSettings;

// GitHub release check, the Qt port of `app/src/update.rs` (the shipped egui
// implementation). It is user-initiated only: there is no startup check, no
// periodic timer and no polling, and one click sends exactly one request.
//
//   * Endpoint: `https://api.github.com/repos/KelboLive/FerrousStudio/releases/latest`
//     (app/src/update.rs:12, the same owner/repo and the same URL). The
//     request carries `Accept: application/vnd.github+json` and the same
//     `User-Agent: FerrousStudio/<version>` the egui app sends
//     (app/src/update.rs:109-117); nothing else - no account, machine id,
//     settings or scene names.
//   * Comparison: the release tag is trimmed of a leading `v`/`V`, parsed as
//     `major.minor.patch` and compared numerically, exactly as
//     app/src/update.rs:155-177 (`1.10.0` is newer than `1.9.9`, `1.0` reads
//     as `1.0.0`, and a suffix such as `1.0.1-beta` is not a comparable
//     version). Drafts and prereleases are ignored, as
//     app/src/update.rs:129-141 does.
//   * Result states: `idle`, `checking`, `upToDate`, `available`, `error`.
//     Every error carries `reason`, a complete human sentence naming the
//     cause (offline/DNS, connection, timeout, HTTP status, GitHub's rate
//     limit, malformed JSON, unparsable version). The bridge never invents a
//     result: offline is an error, never `upToDate`.
//   * `openReleasePage()` is the only follow-up action. It hands the release's
//     `html_url` (or the repository's releases page when the field is
//     missing) to the system browser. This bridge never downloads, verifies or
//     installs a file and never writes outside QSettings (the last check
//     time).
//
// The signed-manifest FFI (`crates/ferrous-update-ffi`) is deliberately not
// used: it is the future staged channel and has no published manifest URL or
// public key, so the GitHub check is the parity behaviour
// (docs/BETA-RELEASE.md:65).
//
// All network work runs on the GUI thread's event loop through
// QNetworkAccessManager (asynchronous, no wait loops), bounded by a
// single-shot 10 s timeout and an at-most-one-in-flight guard.
class UpdateBridge final : public QObject
{
    Q_OBJECT

    // idle | checking | upToDate | available | error
    Q_PROPERTY(QString state READ state NOTIFY changed)
    Q_PROPERTY(bool checking READ checking NOTIFY changed)
    Q_PROPERTY(QString currentVersion READ currentVersion NOTIFY changed)
    Q_PROPERTY(QString latestVersion READ latestVersion NOTIFY changed)
    Q_PROPERTY(QString releaseName READ releaseName NOTIFY changed)
    // The release body as plain text (markdown left as-is, whitespace
    // collapsed, clipped); the dialog renders it with Text.PlainText.
    Q_PROPERTY(QString releaseNotes READ releaseNotes NOTIFY changed)
    Q_PROPERTY(QString releaseUrl READ releaseUrl NOTIFY changed)
    // Local "yyyy-MM-dd HH:mm", or empty when no check has completed on this
    // profile. This is the only value persisted.
    Q_PROPERTY(QString lastChecked READ lastChecked NOTIFY changed)
    // One complete sentence for every error/blocked state; empty otherwise.
    Q_PROPERTY(QString reason READ reason NOTIFY changed)
    Q_PROPERTY(bool canCheck READ canCheck NOTIFY changed)
    Q_PROPERTY(bool canOpenRelease READ canOpenRelease NOTIFY changed)
    Q_PROPERTY(QString endpoint READ endpoint CONSTANT)

public:
    explicit UpdateBridge(QObject *parent = nullptr);
    ~UpdateBridge() override;

    QString state() const { return m_state; }
    bool checking() const { return m_checking; }
    QString currentVersion() const { return m_currentVersion; }
    QString latestVersion() const { return m_latestVersion; }
    QString releaseName() const { return m_releaseName; }
    QString releaseNotes() const { return m_releaseNotes; }
    QString releaseUrl() const { return m_releaseUrl; }
    QString lastChecked() const { return m_lastChecked; }
    QString reason() const { return m_reason; }
    // False only while a request is in flight: the button is disabled instead
    // of silently starting a second check. Checked through m_checking (not
    // m_reply) so the value is already false->true when the "checking" signal
    // is emitted, before the reply object exists.
    bool canCheck() const { return !m_checking; }
    bool canOpenRelease() const;
    QString endpoint() const { return m_endpoint; }

    // Starts one asynchronous check. Returns false when one is already in
    // flight (the click is ignored, the running check is not restarted).
    Q_INVOKABLE bool checkNow();
    // Opens the release page in the system browser. Never downloads a file.
    // Returns false when there is no result to open.
    Q_INVOKABLE bool openReleasePage();

    // ---- --verify helpers (inert unless setVerifyMode(true)) ---------------
    void setVerifyMode(bool verify) { m_verifyMode = verify; }
    // Evidence runs keep the persisted check time beside the layout fixture
    // instead of the operator's registry key. Reloads the stored value.
    void setStoragePath(const QString &path);
    // Feeds a fixture `releases/latest` document through the exact parse and
    // compare used by the network path, so newer/older/malformed/prerelease
    // cases are reproducible without GitHub. Does not touch lastChecked.
    // Returns true when the fixture produced upToDate/available.
    Q_INVOKABLE bool evaluateForVerify(const QString &json);

signals:
    // One emission per state transition and per completed check: property
    // reads after the signal are consistent.
    void changed();

private:
    struct Version
    {
        quint32 major = 0;
        quint32 minor = 0;
        quint32 patch = 0;
    };

    static bool parseVersion(QString text, Version *out);
    static bool newerThan(const Version &latest, const Version &current);
    // Parses a release object. On success sets latestVersion/releaseName/
    // releaseNotes/releaseUrl and state (upToDate|available); on failure sets
    // `error` and leaves the previous result fields alone.
    bool readRelease(const QByteArray &body, QString *error);
    void handleReply(QNetworkReply *reply);
    void finish(const QString &state, const QString &reason, bool recordTime);
    void recordChecked();
    void loadLastChecked();
    QSettings *makeSettings() const;

    QNetworkAccessManager *m_network = nullptr;
    QNetworkReply *m_reply = nullptr;
    QTimer m_timeout;
    bool m_timedOut = false;
    bool m_verifyMode = false;
    QString m_storagePath;

    QString m_state = QStringLiteral("idle");
    bool m_checking = false;
    QString m_currentVersion;
    QString m_latestVersion;
    QString m_releaseName;
    QString m_releaseNotes;
    QString m_releaseUrl;
    QString m_lastChecked;
    QString m_reason;

    // app/src/update.rs:12 - the same owner/repo, kept in sync by hand because
    // the Rust constant is not exported to this shell.
    const QString m_endpoint =
        QStringLiteral("https://api.github.com/repos/KelboLive/FerrousStudio/releases/latest");
    // app/src/update.rs:14 - the page used when the API answer has no html_url.
    const QString m_releasesUrl =
        QStringLiteral("https://github.com/KelboLive/FerrousStudio/releases/latest");
};
