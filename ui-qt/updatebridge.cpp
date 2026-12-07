#include "updatebridge.h"

#include <QCoreApplication>
#include <QCryptographicHash>
#include <QDateTime>
#include <QDebug>
#include <QDesktopServices>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QGuiApplication>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonParseError>
#include <QJsonValue>
#include <QLibrary>
#include <QNetworkAccessManager>
#include <QNetworkReply>
#include <QNetworkRequest>
#include <QSettings>
#include <QTemporaryDir>
#include <QUrl>

namespace {

// The whole check - manifest, signature and verification - gets this bound. The
// timer is not restarted for the second request, so a slow server cannot double
// it.
constexpr int kTimeoutMs = 10000;

// ferrous_update_ffi.h: FERROUS_UPDATE_ABI_VERSION.
constexpr quint32 kUpdateAbiVersion = 0x0001'0000;
// ferrous_update.h: FERROUS_UPDATE_E_BAD_SIGNATURE.
constexpr qint32 kBadSignature = -9;
constexpr char kVerifierDll[] = "ferrous_update_ffi.dll";

// Channel endpoints. The pair (manifest, manifest.sig) is published per channel
// as assets of a fixed GitHub release tag; the URL stays stable across uploads.
// FERROUS_UPDATE_MANIFEST_URL overrides this for a mirror or a test server.
constexpr char kStableManifestUrl[] =
    "https://github.com/KelboLive/FerrousStudio/releases/download/update-stable/update.json";
constexpr char kBetaManifestUrl[] =
    "https://github.com/KelboLive/FerrousStudio/releases/download/update-beta/update.json";
constexpr char kNightlyManifestUrl[] =
    "https://github.com/KelboLive/FerrousStudio/releases/download/update-nightly/update.json";

// The trusted Update-manifest Ed25519 public keys (64 lowercase hex characters
// each). Separate from the Authenticode certificate: a stolen code-signing key
// must not be able to sign manifests, and vice versa (docs/SIGNING.md).
//
// Beta-channel key, created 2026-12-07; key id 364410d52fe9f547 (the first 8
// bytes of SHA-256 of the raw key).
//
// Rotation (docs/UPDATE-CHANNEL.md): add the NEXT public key here in the same
// release that still ships a manifest signed by the current key. During the
// window both keys are accepted (runVerifiedCheck tries each in order). Remove
// the old key only after a release signed by the new key has shipped, then bump
// the app version. A burned key is removed the same way; there is no CRL.
constexpr char kUpdatePublicKeys[][65] = {
    "b710919c611278924220045e0f2948e5f0c89194412f2d085cf9c5351795f746",
};

QString defaultManifestUrl(const QString &channel)
{
    if (channel == QLatin1String("beta"))
        return QString::fromLatin1(kBetaManifestUrl);
    if (channel == QLatin1String("nightly"))
        return QString::fromLatin1(kNightlyManifestUrl);
    return QString::fromLatin1(kStableManifestUrl);
}

QString keyIdOfHex(const QString &hex)
{
    const QByteArray raw = QByteArray::fromHex(hex.toLatin1());
    if (raw.size() != 32)
        return QString();
    return QString::fromLatin1(
        QCryptographicHash::hash(raw, QCryptographicHash::Sha256).left(8).toHex());
}

QString stripTagPrefix(QString text)
{
    text = text.trimmed();
    while (!text.isEmpty()
           && (text.at(0) == QLatin1Char('v') || text.at(0) == QLatin1Char('V')))
        text.remove(0, 1);
    return text;
}

bool isAsciiDigit(QChar c)
{
    return c >= QLatin1Char('0') && c <= QLatin1Char('9');
}

bool isIdentifierChar(QChar c)
{
    const ushort u = c.unicode();
    return (u >= '0' && u <= '9') || (u >= 'A' && u <= 'Z') || (u >= 'a' && u <= 'z')
        || u == '-';
}

// Semver precedence for two numeric prerelease identifiers: no leading zero, so
// the longer string is the larger number (and the same length compares
// lexically).
int compareNumericIdentifiers(const QString &a, const QString &b)
{
    if (a.size() != b.size())
        return a.size() < b.size() ? -1 : 1;
    const int cmp = QString::compare(a, b, Qt::CaseSensitive);
    return cmp == 0 ? 0 : (cmp < 0 ? -1 : 1);
}

bool isNumericIdentifier(const QString &value)
{
    if (value.isEmpty())
        return false;
    for (const QChar c : value) {
        if (!isAsciiDigit(c))
            return false;
    }
    return true;
}

} // namespace

UpdateBridge::UpdateBridge(QObject *parent)
    : QObject(parent)
{
    m_currentVersion = QGuiApplication::applicationVersion().trimmed();

    // Best effort for the startup log and the endpoint property; checkNow()
    // re-resolves both and reports a configuration error properly.
    QString ignored;
    resolveChannel(&ignored);
    resolveManifestUrls(&ignored);
    if (m_manifestUrl.isEmpty())
        m_manifestUrl = QString::fromLatin1(kStableManifestUrl);

    m_timeout.setSingleShot(true);
    m_timeout.setInterval(kTimeoutMs);
    connect(&m_timeout, &QTimer::timeout, this, [this]() {
        if (m_reply == nullptr)
            return;
        m_timedOut = true;
        m_reply->abort();
    });
    loadLastChecked();
}

UpdateBridge::~UpdateBridge()
{
    m_timeout.stop();
    if (m_reply != nullptr) {
        disconnect(m_reply, nullptr, this, nullptr);
        m_reply->abort();
        delete m_reply;
        m_reply = nullptr;
    }
}

bool UpdateBridge::canOpenRelease() const
{
    return m_state == QLatin1String("available") && !m_checking && !m_releaseUrl.isEmpty();
}

void UpdateBridge::setManifestUrl(const QString &url)
{
    m_manifestUrlOverride = url.trimmed();
    m_manifestUrl = m_manifestUrlOverride;
    QUrl parsed(m_manifestUrl);
    QUrl signature(parsed);
    if (parsed.isValid())
        signature.setPath(signature.path() + QStringLiteral(".sig"));
    m_signatureUrl = signature.toString();
    emit changed();
}

void UpdateBridge::resetResult()
{
    m_latestVersion.clear();
    m_releaseName.clear();
    m_releaseNotes.clear();
    m_releaseUrl.clear();
    m_keyId.clear();
    m_manifestSha256.clear();
    m_assetSize = 0;
    m_assetSha256.clear();
    m_assetKind.clear();
    m_mandatory = false;
    m_manifestBytes.clear();
    m_waitingForSignature = false;
}

void UpdateBridge::resolveChannel(QString *error)
{
    const QString override = qEnvironmentVariable("FERROUS_UPDATE_CHANNEL").trimmed().toLower();
    if (!override.isEmpty()) {
        if (override != QLatin1String("stable") && override != QLatin1String("beta")
            && override != QLatin1String("nightly")) {
            *error = QStringLiteral("FERROUS_UPDATE_CHANNEL must be stable, beta or nightly, not "
                                    "\"%1\".")
                         .arg(override);
            return;
        }
        m_channel = override;
        return;
    }

    Version version;
    if (!parseVersion(m_currentVersion, &version)) {
        *error = QStringLiteral("This build's version number (%1) could not be read, so it cannot "
                                "be compared to a signed update manifest.")
                     .arg(m_currentVersion.isEmpty() ? QStringLiteral("empty") : m_currentVersion);
        return;
    }
    if (version.prerelease.isEmpty()) {
        m_channel = QStringLiteral("stable");
    } else if (version.prerelease.first() == QLatin1String("nightly")) {
        m_channel = QStringLiteral("nightly");
    } else {
        m_channel = QStringLiteral("beta");
    }
    error->clear();
}

void UpdateBridge::resolveManifestUrls(QString *error)
{
    const QString environment = qEnvironmentVariable("FERROUS_UPDATE_MANIFEST_URL").trimmed();
    const QString chosen = !m_manifestUrlOverride.isEmpty()
        ? m_manifestUrlOverride
        : (environment.isEmpty() ? defaultManifestUrl(m_channel) : environment);
    const QUrl url(chosen);
    if (!url.isValid() || url.scheme() != QLatin1String("https")) {
        *error = QStringLiteral("The update manifest URL must be a valid https:// URL, not \"%1\".")
                     .arg(chosen);
        return;
    }
    m_manifestUrl = url.toString();
    QUrl signature(url);
    signature.setPath(signature.path() + QStringLiteral(".sig"));
    m_signatureUrl = signature.toString();
    error->clear();
}

bool UpdateBridge::checkNow()
{
    // One check in flight: a second click is ignored rather than queued.
    if (m_checking || m_reply != nullptr)
        return false;

    QString error;
    Version current;
    if (!parseVersion(m_currentVersion, &current)) {
        resetResult();
        finish(QStringLiteral("error"),
               QStringLiteral("This build's version number (%1) could not be read, so it cannot "
                              "be compared to a signed update manifest.")
                   .arg(m_currentVersion.isEmpty() ? QStringLiteral("empty")
                                                   : m_currentVersion),
               false);
        return true;
    }

    resolveChannel(&error);
    if (!error.isEmpty()) {
        resetResult();
        finish(QStringLiteral("error"), error, false);
        return true;
    }
    resolveManifestUrls(&error);
    if (!error.isEmpty()) {
        resetResult();
        finish(QStringLiteral("error"), error, false);
        return true;
    }

    resetResult();
    m_state = QStringLiteral("checking");
    m_checking = true;
    m_reason.clear();
    m_timedOut = false;
    emit changed();

    if (m_network == nullptr)
        m_network = new QNetworkAccessManager(this);

    startManifestRequest();
    m_timeout.start();
    return true;
}

void UpdateBridge::startManifestRequest()
{
    QNetworkRequest request{QUrl(m_manifestUrl)};
    request.setRawHeader("Accept", "application/json");
    // The user agent carries the version only; nothing identifies the user or
    // this machine.
    request.setRawHeader("User-Agent",
                         QByteArrayLiteral("FerrousStudio/") + m_currentVersion.toUtf8());
    request.setAttribute(QNetworkRequest::RedirectPolicyAttribute,
                         QNetworkRequest::NoLessSafeRedirectPolicy);

    m_reply = m_network->get(request);
    connect(m_reply, &QNetworkReply::finished, this,
            [this, reply = m_reply]() { handleManifestReply(reply); });
}

void UpdateBridge::startSignatureRequest()
{
    QNetworkRequest request{QUrl(m_signatureUrl)};
    request.setRawHeader("Accept", "text/plain");
    request.setRawHeader("User-Agent",
                         QByteArrayLiteral("FerrousStudio/") + m_currentVersion.toUtf8());
    request.setAttribute(QNetworkRequest::RedirectPolicyAttribute,
                         QNetworkRequest::NoLessSafeRedirectPolicy);

    m_reply = m_network->get(request);
    connect(m_reply, &QNetworkReply::finished, this,
            [this, reply = m_reply]() { handleSignatureReply(reply); });
}

bool UpdateBridge::readReply(QNetworkReply *reply, const QString &what, QByteArray *body,
                             QString *error)
{
    const int status = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
    const QString phrase =
        reply->attribute(QNetworkRequest::HttpReasonPhraseAttribute).toString().trimmed();
    const QNetworkReply::NetworkError networkError = reply->error();
    const QString networkText = reply->errorString();
    const QByteArray data = reply->readAll();
    const QString host = reply->url().host().isEmpty() ? QUrl(m_manifestUrl).host()
                                                       : reply->url().host();

    if (networkError != QNetworkReply::NoError && status == 0) {
        switch (networkError) {
        case QNetworkReply::HostNotFoundError:
        case QNetworkReply::NetworkSessionFailedError:
        case QNetworkReply::TemporaryNetworkFailureError:
            *error = QStringLiteral("Offline: %1 could not be reached (%2). Nothing was "
                                    "downloaded; try again when you are online.")
                         .arg(host, networkText);
            break;
        case QNetworkReply::ConnectionRefusedError:
        case QNetworkReply::RemoteHostClosedError:
        case QNetworkReply::ProxyConnectionRefusedError:
        case QNetworkReply::ProxyNotFoundError:
        case QNetworkReply::ProxyTimeoutError:
            *error = QStringLiteral("The connection to %1 failed (%2). Check your network or proxy "
                                    "settings and try again.")
                         .arg(host, networkText);
            break;
        default:
            *error = QStringLiteral("The update check could not reach %1 (%2).")
                         .arg(host, networkText);
            break;
        }
        return false;
    }

    if (status != 200) {
        if (status == 404) {
            *error = QStringLiteral("The update server has no %1 at %2 (HTTP 404). This channel "
                                    "may not be published yet; nothing was downloaded.")
                         .arg(what, reply->url().toString());
            return false;
        }
        *error = QStringLiteral("The update server answered HTTP %1%2 while fetching the %3. "
                                "Nothing was downloaded.")
                     .arg(status)
                     .arg(phrase.isEmpty() ? QString() : QStringLiteral(" ") + phrase, what);
        return false;
    }

    if (data.isEmpty()) {
        *error = QStringLiteral("The update server returned an empty %1.").arg(what);
        return false;
    }
    *body = data;
    return true;
}

void UpdateBridge::handleManifestReply(QNetworkReply *reply)
{
    if (reply == nullptr || reply != m_reply) {
        if (reply != nullptr)
            reply->deleteLater();
        return;
    }
    m_reply = nullptr;

    if (m_timedOut) {
        m_timedOut = false;
        reply->deleteLater();
        m_timeout.stop();
        finish(QStringLiteral("error"),
               QStringLiteral("The update check timed out after 10 seconds. Check your internet "
                              "connection and try again."),
               true);
        return;
    }

    QString error;
    QByteArray body;
    const bool ok = readReply(reply, QStringLiteral("update manifest"), &body, &error);
    reply->deleteLater();
    if (!ok) {
        m_timeout.stop();
        finish(QStringLiteral("error"), error, true);
        return;
    }

    m_manifestBytes = body;
    m_waitingForSignature = true;
    // The same 10 s timer keeps running: it is a bound on the whole check.
    startSignatureRequest();
}

void UpdateBridge::handleSignatureReply(QNetworkReply *reply)
{
    if (reply == nullptr || reply != m_reply) {
        if (reply != nullptr)
            reply->deleteLater();
        return;
    }
    m_reply = nullptr;

    if (m_timedOut) {
        m_timedOut = false;
        reply->deleteLater();
        m_timeout.stop();
        finish(QStringLiteral("error"),
               QStringLiteral("The update check timed out after 10 seconds. Check your internet "
                              "connection and try again."),
               true);
        return;
    }

    QString error;
    QByteArray signature;
    const bool ok = readReply(reply, QStringLiteral("manifest signature"), &signature, &error);
    reply->deleteLater();
    m_timeout.stop();
    m_waitingForSignature = false;
    if (!ok) {
        finish(QStringLiteral("error"), error, true);
        return;
    }

    QStringList keys;
    for (const auto &key : kUpdatePublicKeys)
        keys.append(QString::fromLatin1(key));

    if (!runVerifiedCheck(m_manifestBytes, signature, keys, &error)) {
        finish(QStringLiteral("error"), error, true);
        return;
    }
    const QString result = m_state;
    finish(result, QString(), true);
}

bool UpdateBridge::loadVerifier(QString *error)
{
    if (m_verifier != nullptr)
        return true;

    QStringList tried;
    QStringList candidates;
    const QString envPath = qEnvironmentVariable("FERROUS_UPDATE_DLL").trimmed();
    if (!envPath.isEmpty()) {
        QString path = envPath;
        if (QFileInfo(path).isDir())
            path = QDir(path).filePath(QString::fromLatin1(kVerifierDll));
        candidates << path;
    }

    const QString appDir = QCoreApplication::applicationDirPath();
    candidates << QDir(appDir).filePath(QString::fromLatin1(kVerifierDll));
    candidates << QDir(appDir).filePath(QStringLiteral("../../target/release/") +
                                        QString::fromLatin1(kVerifierDll));
    candidates << QDir(appDir).filePath(QStringLiteral("../../target/debug/") +
                                        QString::fromLatin1(kVerifierDll));
    candidates << QDir::current().filePath(QStringLiteral("target/release/") +
                                           QString::fromLatin1(kVerifierDll));
    candidates << QDir::current().filePath(QStringLiteral("target/debug/") +
                                           QString::fromLatin1(kVerifierDll));

    for (const QString &candidate : candidates) {
        const QString absolute = QFileInfo(candidate).absoluteFilePath();
        tried << absolute;
        if (!QFileInfo::exists(absolute))
            continue;
        auto *library = new QLibrary(absolute, this);
        library->setLoadHints(QLibrary::PreventUnloadHint);
        if (!library->load()) {
            qWarning().noquote() << "[update] QLibrary load failed" << absolute
                                 << library->errorString();
            delete library;
            continue;
        }

        m_abiVersionFn = reinterpret_cast<quint32 (*)()>(
            library->resolve("ferrous_update_abi_version"));
        m_lastErrorFn = reinterpret_cast<const char *(*)()>(
            library->resolve("ferrous_update_last_error"));
        m_checkFn = reinterpret_cast<qint32 (*)(const char *, const char *, const char *,
                                                const char *, const char *, char **)>(
            library->resolve("ferrous_update_check_json"));
        m_stringFreeFn = reinterpret_cast<void (*)(char *)>(
            library->resolve("ferrous_update_string_free"));

        if (m_abiVersionFn == nullptr || m_lastErrorFn == nullptr || m_checkFn == nullptr
            || m_stringFreeFn == nullptr) {
            qWarning().noquote() << "[update] verifier is missing entry points:" << absolute;
            m_abiVersionFn = nullptr;
            m_lastErrorFn = nullptr;
            m_checkFn = nullptr;
            m_stringFreeFn = nullptr;
            delete library;
            continue;
        }

        const quint32 abi = m_abiVersionFn();
        if (abi != kUpdateAbiVersion) {
            *error = QStringLiteral("The update verifier has ABI 0x%1, but this shell expects 0x%2. "
                                    "Update both together.")
                         .arg(abi, 8, 16, QLatin1Char('0'))
                         .arg(kUpdateAbiVersion, 8, 16, QLatin1Char('0'));
            delete library;
            m_abiVersionFn = nullptr;
            m_lastErrorFn = nullptr;
            m_checkFn = nullptr;
            m_stringFreeFn = nullptr;
            return false;
        }

        m_verifier = library;
        qInfo().noquote() << "[update] verifier:" << absolute
                          << QStringLiteral("(ABI 0x%1)").arg(abi, 8, 16, QLatin1Char('0'));
        return true;
    }

    *error = QStringLiteral("The update verifier (%1) is not available next to this build. "
                            "Looked in:\n  %2\nBuild it with: cargo build --release -p "
                            "ferrous-update-ffi")
                 .arg(QString::fromLatin1(kVerifierDll), tried.join(QStringLiteral("\n  ")));
    return false;
}

bool UpdateBridge::runVerifiedCheck(const QByteArray &manifest, const QByteArray &signature,
                                    const QStringList &publicKeys, QString *error)
{
    if (!loadVerifier(error))
        return false;

    // The verifier takes paths, not buffers: write the downloaded bytes exactly
    // as received. No QJsonDocument is ever re-serialised onto disk.
    QTemporaryDir directory;
    if (!directory.isValid()) {
        *error = QStringLiteral("Could not create a temporary folder for the update manifest.");
        return false;
    }
    const QString manifestPath = directory.filePath(QStringLiteral("update.json"));
    const QString signaturePath = directory.filePath(QStringLiteral("update.json.sig"));
    const auto writeExact = [](const QString &path, const QByteArray &bytes) {
        QFile file(path);
        if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate))
            return false;
        const bool wrote = file.write(bytes) == bytes.size();
        file.flush();
        return wrote && file.error() == QFile::NoError;
    };
    if (!writeExact(manifestPath, manifest) || !writeExact(signaturePath, signature)) {
        *error = QStringLiteral("Could not write the update manifest to a temporary folder.");
        return false;
    }

    // The verifier's Rust side takes UTF-8 paths, not Windows local 8-bit.
    const QByteArray current = m_currentVersion.toUtf8();
    const QByteArray channel = m_channel.toUtf8();
    const QByteArray manifestUtf8 = manifestPath.toUtf8();
    const QByteArray signatureUtf8 = signaturePath.toUtf8();

    QStringList keyIds;
    for (const QString &publicKey : publicKeys) {
        keyIds << keyIdOfHex(publicKey);
        const QByteArray key = publicKey.toLatin1();
        char *out = nullptr;
        const qint32 code = m_checkFn(current.constData(), channel.constData(),
                                      manifestUtf8.constData(), signatureUtf8.constData(),
                                      key.constData(), &out);
        if (code == 0) {
            const QByteArray json(out != nullptr ? QByteArray(out) : QByteArray());
            if (out != nullptr)
                m_stringFreeFn(out);
            QJsonParseError parseError;
            const QJsonDocument document = QJsonDocument::fromJson(json, &parseError);
            if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
                *error = QStringLiteral("The update verifier returned an unreadable result.");
                return false;
            }
            return applyVerdict(document.object(), error);
        }
        if (out != nullptr)
            m_stringFreeFn(out);
        const QString message =
            m_lastErrorFn != nullptr ? QString::fromUtf8(m_lastErrorFn()) : QString();
        if (code == kBadSignature)
            continue; // A rotation key may have signed it; try the next one.
        *error = QStringLiteral("The signed update manifest could not be verified (error %1): %2")
                     .arg(code)
                     .arg(message.isEmpty() ? QStringLiteral("no detail") : message);
        return false;
    }

    *error = QStringLiteral("The update manifest signature does not match any trusted update key "
                            "(key ids: %1). It was not downloaded by us, or it changed after "
                            "signing.")
                 .arg(keyIds.join(QStringLiteral(", ")));
    return false;
}

bool UpdateBridge::applyVerdict(const QJsonObject &verdict, QString *error)
{
    const QString reason = verdict.value(QStringLiteral("reason")).toString();
    const QString version = verdict.value(QStringLiteral("version")).toString();
    const QString notesUrl = verdict.value(QStringLiteral("notes_url")).toString();
    const bool newer = verdict.value(QStringLiteral("newer")).toBool();

    Version latest;
    Version current;
    if (!parseVersion(version, &latest) || !parseVersion(m_currentVersion, &current)) {
        *error = QStringLiteral("The update verifier returned an unreadable version (%1/%2).")
                     .arg(version, m_currentVersion);
        return false;
    }
    const int order = compareVersions(latest, current);
    const bool expectedNewer = newerThan(latest, current);
    const auto inconsistent = [error]() {
        *error = QStringLiteral("The update verifier and the shell disagree about the version "
                                "order; the result was refused.");
        return false;
    };
    if ((reason == QLatin1String("update_available")
         || reason == QLatin1String("no_asset_for_this_build"))
        && (!expectedNewer || !newer))
        return inconsistent();
    if (reason == QLatin1String("up_to_date") && (order != 0 || newer))
        return inconsistent();
    if (reason == QLatin1String("older_than_current") && (expectedNewer || newer))
        return inconsistent();

    if (reason == QLatin1String("older_than_current")) {
        *error = QStringLiteral("The signed manifest is for %1, older than this build (%2). It was "
                                "refused so an update cannot roll this build back.")
                     .arg(version, m_currentVersion);
        return false;
    }
    if (reason == QLatin1String("channel_not_allowed")) {
        *error = QStringLiteral("The signed manifest is on the \"%1\" channel, which this build "
                                "(%2, %3) does not take. Nothing was downloaded.")
                     .arg(verdict.value(QStringLiteral("channel")).toString(), m_currentVersion,
                          m_channel);
        return false;
    }

    m_latestVersion = version;
    m_keyId = verdict.value(QStringLiteral("key_id")).toString();
    m_manifestSha256 = verdict.value(QStringLiteral("manifest_sha256")).toString();
    m_mandatory = verdict.value(QStringLiteral("mandatory")).toBool();
    m_releaseUrl = notesUrl;
    m_releaseName = QStringLiteral("Ferrous Studio %1").arg(version);

    const QJsonValue assetValue = verdict.value(QStringLiteral("asset"));
    if (assetValue.isObject()) {
        const QJsonObject asset = assetValue.toObject();
        m_assetKind = asset.value(QStringLiteral("kind")).toString();
        m_assetSize = static_cast<qint64>(asset.value(QStringLiteral("size")).toDouble());
        m_assetSha256 = asset.value(QStringLiteral("sha256")).toString();
        m_releaseNotes =
            QStringLiteral("%1 asset: %2 bytes, SHA-256 %3. Nothing is downloaded; this check "
                           "only reports.")
                .arg(m_assetKind.isEmpty() ? QStringLiteral("installer") : m_assetKind,
                     QString::number(m_assetSize), m_assetSha256);
    } else {
        m_assetSize = 0;
        m_assetSha256.clear();
        m_assetKind.clear();
        m_releaseNotes = QStringLiteral("This release has no asset for this platform yet. Nothing "
                                        "is downloaded.");
    }
    if (m_mandatory)
        m_releaseNotes = QStringLiteral("This update is required. ") + m_releaseNotes;

    if (reason == QLatin1String("update_available")
        || reason == QLatin1String("no_asset_for_this_build")) {
        m_state = QStringLiteral("available");
    } else if (reason == QLatin1String("up_to_date")) {
        m_state = QStringLiteral("upToDate");
        m_mandatory = false;
        m_releaseNotes.clear();
    } else {
        *error = QStringLiteral("The signed update manifest returned an unknown result (%1).")
                     .arg(reason.isEmpty() ? QStringLiteral("empty") : reason);
        return false;
    }

    qInfo().noquote() << "[update] manifest"
                      << "| channel:" << verdict.value(QStringLiteral("channel")).toString()
                      << "| key_id:" << m_keyId << "| sha256:" << m_manifestSha256
                      << "| mandatory:" << (m_mandatory ? "yes" : "no");
    return true;
}

void UpdateBridge::finish(const QString &state, const QString &reason, bool recordTime)
{
    m_timeout.stop();
    m_state = state;
    m_reason = reason;
    m_checking = false;
    if (recordTime)
        recordChecked();
    // Evidence line for --verify / manual runs: the state, both versions and
    // the reason. No user data is involved, so nothing here needs redaction.
    qInfo().noquote() << "[update]" << m_state
                      << "| current:" << (m_currentVersion.isEmpty() ? QStringLiteral("-")
                                                                    : m_currentVersion)
                      << "| latest:" << (m_latestVersion.isEmpty() ? QStringLiteral("-")
                                                                  : m_latestVersion)
                      << "| reason:" << (m_reason.isEmpty() ? QStringLiteral("-") : m_reason);
    emit changed();
}

void UpdateBridge::recordChecked()
{
    const QDateTime now = QDateTime::currentDateTime();
    m_lastChecked = now.toString(QStringLiteral("yyyy-MM-dd HH:mm"));
    QSettings *settings = makeSettings();
    settings->setValue(QStringLiteral("update/lastChecked"), now.toString(Qt::ISODate));
    settings->sync();
    delete settings;
}

void UpdateBridge::loadLastChecked()
{
    QSettings *settings = makeSettings();
    const QString stored = settings->value(QStringLiteral("update/lastChecked")).toString();
    delete settings;
    const QDateTime when = QDateTime::fromString(stored, Qt::ISODate);
    m_lastChecked = when.isValid() ? when.toLocalTime().toString(QStringLiteral("yyyy-MM-dd HH:mm"))
                                   : QString();
}

QSettings *UpdateBridge::makeSettings() const
{
    if (!m_storagePath.isEmpty())
        return new QSettings(m_storagePath, QSettings::IniFormat);
    return new QSettings();
}

void UpdateBridge::setStoragePath(const QString &path)
{
    if (m_storagePath == path)
        return;
    m_storagePath = path;
    loadLastChecked();
    emit changed();
}

void UpdateBridge::setVerifyMode(bool verify)
{
    m_verifyMode = verify;
    if (verify)
        versionPrecedenceSelfCheck();
}

bool UpdateBridge::parseVersion(QString text, Version *out)
{
    // Semver precedence (https://semver.org/#spec-item-11), with the same
    // strictness as the verifier's `semver` crate: major.minor.patch are three
    // numeric components without leading zeros; -prerelease is a dot-separated
    // list of identifiers; +build is carried but ignored by comparison.
    text = stripTagPrefix(text);
    if (text.isEmpty())
        return false;

    QString build;
    const int plus = text.indexOf(QLatin1Char('+'));
    if (plus >= 0) {
        build = text.mid(plus + 1);
        text = text.left(plus);
        if (build.isEmpty())
            return false;
        for (const QString &identifier : build.split(QLatin1Char('.'), Qt::KeepEmptyParts)) {
            if (identifier.isEmpty())
                return false;
            for (const QChar c : identifier) {
                if (!isIdentifierChar(c))
                    return false;
            }
        }
    }

    QString prerelease;
    const int dash = text.indexOf(QLatin1Char('-'));
    if (dash >= 0) {
        prerelease = text.mid(dash + 1);
        text = text.left(dash);
        if (prerelease.isEmpty())
            return false;
    }

    const QStringList core = text.split(QLatin1Char('.'), Qt::KeepEmptyParts);
    if (core.size() != 3)
        return false;

    const auto numeric = [](const QString &value, quint64 *number) {
        if (value.isEmpty())
            return false;
        if (value.size() > 1 && value.at(0) == QLatin1Char('0'))
            return false;
        for (const QChar c : value) {
            if (!isAsciiDigit(c))
                return false;
        }
        bool ok = false;
        const quint64 parsed = value.toULongLong(&ok);
        if (!ok)
            return false;
        *number = parsed;
        return true;
    };

    Version version;
    if (!numeric(core.at(0), &version.major) || !numeric(core.at(1), &version.minor)
        || !numeric(core.at(2), &version.patch))
        return false;

    if (!prerelease.isEmpty()) {
        for (const QString &identifier : prerelease.split(QLatin1Char('.'), Qt::KeepEmptyParts)) {
            if (identifier.isEmpty())
                return false;
            for (const QChar c : identifier) {
                if (!isIdentifierChar(c))
                    return false;
            }
            if (isNumericIdentifier(identifier) && identifier.size() > 1
                && identifier.at(0) == QLatin1Char('0'))
                return false;
            version.prerelease.append(identifier);
        }
    }
    version.build = build;

    if (out != nullptr)
        *out = version;
    return true;
}

int UpdateBridge::compareVersions(const Version &a, const Version &b)
{
    if (a.major != b.major)
        return a.major < b.major ? -1 : 1;
    if (a.minor != b.minor)
        return a.minor < b.minor ? -1 : 1;
    if (a.patch != b.patch)
        return a.patch < b.patch ? -1 : 1;

    // A release outranks all of its prereleases.
    if (a.prerelease.isEmpty() && b.prerelease.isEmpty())
        return 0;
    if (a.prerelease.isEmpty())
        return 1;
    if (b.prerelease.isEmpty())
        return -1;

    const auto shared = qMin(a.prerelease.size(), b.prerelease.size());
    for (qsizetype i = 0; i < shared; ++i) {
        const QString &left = a.prerelease.at(i);
        const QString &right = b.prerelease.at(i);
        const bool leftNumeric = isNumericIdentifier(left);
        const bool rightNumeric = isNumericIdentifier(right);
        if (leftNumeric && rightNumeric) {
            const int cmp = compareNumericIdentifiers(left, right);
            if (cmp != 0)
                return cmp;
        } else if (leftNumeric) {
            return -1; // numeric identifiers have lower precedence
        } else if (rightNumeric) {
            return 1;
        } else {
            const int cmp = QString::compare(left, right, Qt::CaseSensitive);
            if (cmp != 0)
                return cmp < 0 ? -1 : 1;
        }
    }
    if (a.prerelease.size() == b.prerelease.size())
        return 0;
    return a.prerelease.size() < b.prerelease.size() ? -1 : 1;
}

bool UpdateBridge::newerThan(const Version &latest, const Version &current)
{
    return compareVersions(latest, current) > 0;
}

bool UpdateBridge::openReleasePage()
{
    if (!canOpenRelease())
        return false;
    return QDesktopServices::openUrl(QUrl(m_releaseUrl));
}

bool UpdateBridge::evaluateManifestForVerify(const QString &manifestJson,
                                             const QString &signatureBase64,
                                             const QString &publicKeyHex,
                                             const QString &clientChannel)
{
    if (!m_verifyMode)
        return false;
    if (m_reply != nullptr) {
        disconnect(m_reply, nullptr, this, nullptr);
        m_reply->abort();
        m_reply->deleteLater();
        m_reply = nullptr;
    }
    m_timeout.stop();
    m_checking = false;
    m_timedOut = false;

    QString error;
    if (!clientChannel.isEmpty()) {
        const QString requested = clientChannel.trimmed().toLower();
        if (requested != QLatin1String("stable") && requested != QLatin1String("beta")
            && requested != QLatin1String("nightly")) {
            resetResult();
            finish(QStringLiteral("error"),
                   QStringLiteral("Unknown test channel \"%1\".").arg(clientChannel), false);
            return false;
        }
        m_channel = requested;
    } else {
        resolveChannel(&error);
        if (!error.isEmpty()) {
            resetResult();
            finish(QStringLiteral("error"), error, false);
            return false;
        }
    }

    const QString key = publicKeyHex.trimmed();
    if (key.size() != 64) {
        resetResult();
        finish(QStringLiteral("error"),
               QStringLiteral("The test public key must be 64 hex characters."), false);
        return false;
    }

    resetResult();
    const QByteArray manifest = manifestJson.toUtf8();
    const QByteArray signature = signatureBase64.toUtf8();
    if (!runVerifiedCheck(manifest, signature, QStringList{key}, &error)) {
        finish(QStringLiteral("error"), error, false);
        return false;
    }
    const QString result = m_state;
    finish(result, QString(), false);
    return m_state == QLatin1String("upToDate") || m_state == QLatin1String("available");
}

bool UpdateBridge::versionPrecedenceSelfCheck()
{
    struct Case
    {
        const char *a;
        const char *b;
        int expected; // -1: a < b, 0: equal, 1: a > b
    };
    static const Case cases[] = {
        { "1.2.0-beta.1", "1.2.0-beta.2", -1 },
        { "1.2.0-beta.2", "1.2.0-beta.10", -1 }, // numeric identifiers, not a string compare
        { "1.2.0-beta.10", "1.2.0-beta.2", 1 },
        { "1.2.0-beta.1", "1.2.0", -1 }, // a release outranks its prereleases
        { "1.2.0", "1.2.0-beta.1", 1 },
        { "1.2.0-beta", "1.2.0-beta.1", -1 }, // shorter list is lower
        { "1.2.0-alpha.1", "1.2.0-beta.1", -1 },
        { "1.2.0-beta.10", "1.2.0-rc.1", -1 },
        { "1.2.0-1", "1.2.0-alpha", -1 }, // numeric < alphanumeric
        { "1.2.0+build.7", "1.2.0", 0 },  // build metadata ignored
        { "1.9.9", "1.10.0", -1 },        // core components are numeric
        { "2.0.0", "10.0.0", -1 },
    };
    static const char *const malformed[] = {
        "",          "dev",         "1.2",        "1.2.0.1", "1.2.0-",
        "1.2.0-+x",  "1.2.0-beta..1", "1.2.0-beta.01", "1.2.0-beta_1", "1.2.0+",
    };

    bool ok = true;
    for (const Case &test : cases) {
        Version a;
        Version b;
        if (!parseVersion(QString::fromLatin1(test.a), &a)
            || !parseVersion(QString::fromLatin1(test.b), &b)) {
            ok = false;
            qWarning().noquote() << "[update] semver self-check: could not parse"
                                 << test.a << "or" << test.b;
            continue;
        }
        const int got = compareVersions(a, b);
        if (got != test.expected) {
            ok = false;
            qWarning().noquote() << "[update] semver self-check:" << test.a << "vs" << test.b
                                 << "expected" << test.expected << "got" << got;
        }
    }
    for (const char *bad : malformed) {
        Version ignored;
        if (parseVersion(QString::fromLatin1(bad), &ignored)) {
            ok = false;
            qWarning().noquote() << "[update] semver self-check: accepted malformed" << bad;
        }
    }

    qInfo().noquote() << "[update] version precedence self-check:" << (ok ? "PASS" : "FAIL")
                      << "| cases:" << static_cast<int>(sizeof(cases) / sizeof(cases[0]))
                      << "| malformed:" << static_cast<int>(sizeof(malformed) / sizeof(malformed[0]));
    return ok;
}
