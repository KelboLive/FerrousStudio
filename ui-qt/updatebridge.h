#pragma once

#include <QObject>
#include <QString>
#include <QStringList>
#include <QTimer>

class QJsonObject;
class QLibrary;
class QNetworkAccessManager;
class QNetworkReply;
class QSettings;

// Signed update-manifest check (`ferrous.update/1`), notify-only.
//
// The channel is an Ed25519-signed manifest, not an unsigned release API
// (docs/UPDATE-CHANNEL.md). One user click in About starts this flow:
//
//   1. GET <manifest URL>            (default: the GitHub-hosted channel URL)
//   2. GET <manifest URL>.sig        (detached base64 Ed25519 signature)
//   3. write both bodies to a temp folder, byte-for-byte;
//   4. call ferrous_update_ffi.dll: ferrous_update_check_json(current, channel,
//      manifest, sig, public key). The verifier checks the signature over the
//      EXACT manifest bytes BEFORE parsing anything, then applies the channel,
//      semver, min_supported and asset rules;
//   5. map the verified verdict to the UI.
//
// Nothing is downloaded, executed or installed: no asset fetch, no auto-open,
// no install path exists in this bridge. `openReleasePage()` is the only
// follow-up and hands the manifest's `notes_url` to the system browser.
//
// Trust root: the public key is compiled in below beside the other constants.
// It is a beta-channel key, separate from the Authenticode certificate
// (docs/SIGNING.md). Rotation: append the next key to kUpdatePublicKeys in
// updatebridge.cpp; while two keys are present either may sign a manifest.
// Remove the old key only after a signed release with the new key has shipped.
//
// The endpoint is parameterised by FERROUS_UPDATE_MANIFEST_URL (and
// setManifestUrl() for tools/verify). FERROUS_UPDATE_CHANNEL overrides the
// channel derived from the running version (a prerelease build defaults to
// `beta`; a `nightly.*` prerelease to `nightly`; otherwise `stable`).
//
// All network work is asynchronous on the GUI thread's event loop through
// QNetworkAccessManager, bounded by one 10 s timer and an at-most-one-in-flight
// guard. Offline is an error, never a fake "up to date".
class UpdateBridge final : public QObject
{
    Q_OBJECT

    // idle | checking | upToDate | available | error
    Q_PROPERTY(QString state READ state NOTIFY changed)
    Q_PROPERTY(bool checking READ checking NOTIFY changed)
    Q_PROPERTY(QString currentVersion READ currentVersion NOTIFY changed)
    Q_PROPERTY(QString latestVersion READ latestVersion NOTIFY changed)
    Q_PROPERTY(QString releaseName READ releaseName NOTIFY changed)
    // Plain-text result summary: for an available release it names the asset's
    // kind, size and SHA-256 ("not downloaded"); never markdown or HTML.
    Q_PROPERTY(QString releaseNotes READ releaseNotes NOTIFY changed)
    Q_PROPERTY(QString releaseUrl READ releaseUrl NOTIFY changed)
    // The manifest's channel that this build takes (stable | beta | nightly).
    Q_PROPERTY(QString channel READ channel NOTIFY changed)
    // Verified manifest provenance, for the log line and support.
    Q_PROPERTY(QString keyId READ keyId NOTIFY changed)
    Q_PROPERTY(QString manifestSha256 READ manifestSha256 NOTIFY changed)
    // The asset the verified manifest names for this build. Size is 0 and the
    // strings are empty when the manifest has no asset for this platform.
    // Nothing here is ever fetched by this bridge.
    Q_PROPERTY(qint64 assetSize READ assetSize NOTIFY changed)
    Q_PROPERTY(QString assetSha256 READ assetSha256 NOTIFY changed)
    Q_PROPERTY(QString assetKind READ assetKind NOTIFY changed)
    Q_PROPERTY(bool mandatory READ mandatory NOTIFY changed)
    // Local "yyyy-MM-dd HH:mm", or empty when no check has completed on this
    // profile. This is the only value persisted.
    Q_PROPERTY(QString lastChecked READ lastChecked NOTIFY changed)
    // One complete sentence for every error/blocked state; empty otherwise.
    Q_PROPERTY(QString reason READ reason NOTIFY changed)
    Q_PROPERTY(bool canCheck READ canCheck NOTIFY changed)
    Q_PROPERTY(bool canOpenRelease READ canOpenRelease NOTIFY changed)
    // The manifest URL this build uses (startup log + About diagnostics).
    Q_PROPERTY(QString endpoint READ endpoint NOTIFY changed)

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
    QString channel() const { return m_channel; }
    QString keyId() const { return m_keyId; }
    QString manifestSha256() const { return m_manifestSha256; }
    qint64 assetSize() const { return m_assetSize; }
    QString assetSha256() const { return m_assetSha256; }
    QString assetKind() const { return m_assetKind; }
    bool mandatory() const { return m_mandatory; }
    QString lastChecked() const { return m_lastChecked; }
    QString reason() const { return m_reason; }
    // False only while a request is in flight: the button is disabled instead
    // of silently starting a second check. Checked through m_checking (not
    // m_reply) so the value is already false->true when the "checking" signal
    // is emitted, before the reply object exists.
    bool canCheck() const { return !m_checking; }
    bool canOpenRelease() const;
    QString endpoint() const { return m_manifestUrl; }

    // Starts one asynchronous check. Returns false when one is already in
    // flight (the click is ignored, the running check is not restarted).
    Q_INVOKABLE bool checkNow();
    // Opens the verified manifest's notes_url in the system browser. Never
    // downloads a file. Returns false when there is no result to open.
    Q_INVOKABLE bool openReleasePage();

    // Parameterises the channel endpoint (FERROUS_UPDATE_MANIFEST_URL does the
    // same for a normal run). Refuses a non-https URL at check time.
    Q_INVOKABLE void setManifestUrl(const QString &url);

    // ---- --verify helpers (inert unless setVerifyMode(true)) ---------------
    void setVerifyMode(bool verify);
    // Evidence runs keep the persisted check time beside the layout fixture
    // instead of the operator's registry key. Reloads the stored value.
    void setStoragePath(const QString &path);
    // Feeds a signed manifest fixture through the same verifier + verdict path
    // the network uses, with an explicit test public key and channel, so a
    // valid/tampered/wrong-key/older/malformed case is reproducible offline.
    // Returns true when the verified result is upToDate or available.
    Q_INVOKABLE bool evaluateManifestForVerify(const QString &manifestJson,
                                               const QString &signatureBase64,
                                               const QString &publicKeyHex,
                                               const QString &clientChannel = QString());
    // Runs the semver precedence table through parseVersion/compareVersions and
    // logs the result. setVerifyMode(true) calls it once.
    Q_INVOKABLE bool versionPrecedenceSelfCheck();

signals:
    // One emission per state transition and per completed check: property
    // reads after the signal are consistent.
    void changed();

private:
    // A parsed semantic version. Build metadata is carried but never affects
    // precedence. `prerelease` is empty for a release; otherwise each element
    // is one dot-separated identifier.
    struct Version
    {
        // semver::Version uses u64; match it so an absurd component is accepted
        // here exactly when the verifier accepts it.
        quint64 major = 0;
        quint64 minor = 0;
        quint64 patch = 0;
        QStringList prerelease;
        QString build;
    };

    // Strict three-component semver (major.minor.patch), optional
    // -prerelease and +build. Returns false for malformed input, including a
    // leading zero in a numeric identifier.
    static bool parseVersion(QString text, Version *out);
    // Semver precedence: <0, 0, >0. Build metadata is ignored; a numeric
    // prerelease identifier is lower than an alphanumeric one; a release is
    // higher than any of its prereleases.
    static int compareVersions(const Version &a, const Version &b);
    static bool newerThan(const Version &latest, const Version &current);

    void resetResult();
    void resolveChannel(QString *error);
    void resolveManifestUrls(QString *error);
    bool loadVerifier(QString *error);
    bool runVerifiedCheck(const QByteArray &manifest, const QByteArray &signature,
                          const QStringList &publicKeys, QString *error);
    bool applyVerdict(const QJsonObject &verdict, QString *error);
    bool readReply(QNetworkReply *reply, const QString &what, QByteArray *body,
                   QString *error);
    void startManifestRequest();
    void startSignatureRequest();
    void handleManifestReply(QNetworkReply *reply);
    void handleSignatureReply(QNetworkReply *reply);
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
    bool m_waitingForSignature = false;

    // The URL from setManifestUrl(), if any; it outranks the environment and
    // the channel default.
    QString m_manifestUrlOverride;
    QString m_manifestUrl;
    QString m_signatureUrl;
    QByteArray m_manifestBytes;

    // ferrous_update_ffi.dll, loaded lazily on the first check.
    QLibrary *m_verifier = nullptr;
    quint32 (*m_abiVersionFn)() = nullptr;
    const char *(*m_lastErrorFn)() = nullptr;
    qint32 (*m_checkFn)(const char *, const char *, const char *, const char *, const char *,
                        char **) = nullptr;
    void (*m_stringFreeFn)(char *) = nullptr;

    QString m_state = QStringLiteral("idle");
    bool m_checking = false;
    QString m_currentVersion;
    QString m_channel;
    QString m_latestVersion;
    QString m_releaseName;
    QString m_releaseNotes;
    QString m_releaseUrl;
    QString m_lastChecked;
    QString m_reason;
    QString m_keyId;
    QString m_manifestSha256;
    qint64 m_assetSize = 0;
    QString m_assetSha256;
    QString m_assetKind;
    bool m_mandatory = false;
};
