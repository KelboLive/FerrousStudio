#include "updatebridge.h"

#include <QDateTime>
#include <QDebug>
#include <QDesktopServices>
#include <QGuiApplication>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonParseError>
#include <QNetworkAccessManager>
#include <QNetworkReply>
#include <QNetworkRequest>
#include <QSettings>
#include <QUrl>

namespace {

// The egui app sends a 10 s overall timeout (app/src/update.rs:105-107). The
// single-shot timer below is that bound: it aborts the reply, so a stalled
// connection cannot leave the check spinning.
constexpr int kTimeoutMs = 10000;

// Release notes are a courtesy line, not a document view: the egui app shows
// only the version, so a clipped plain-text body is already more than parity.
constexpr int kNotesMaxChars = 600;

QString stripTagPrefix(QString text)
{
    text = text.trimmed();
    while (!text.isEmpty()
           && (text.at(0) == QLatin1Char('v') || text.at(0) == QLatin1Char('V')))
        text.remove(0, 1);
    return text;
}

QString plainNotes(QString body)
{
    body.replace(QStringLiteral("\r\n"), QStringLiteral("\n"));
    body.replace(QLatin1Char('\r'), QLatin1Char('\n'));
    const QStringList lines = body.split(QLatin1Char('\n'));
    QStringList kept;
    bool lastBlank = false;
    for (const QString &line : lines) {
        const QString trimmed = line.trimmed();
        if (trimmed.isEmpty()) {
            if (lastBlank)
                continue;
            lastBlank = true;
        } else {
            lastBlank = false;
        }
        kept.append(trimmed);
    }
    QString text = kept.join(QLatin1Char('\n')).trimmed();
    if (text.size() > kNotesMaxChars)
        text = text.left(kNotesMaxChars - 1).trimmed() + QChar(0x2026);
    return text;
}

} // namespace

UpdateBridge::UpdateBridge(QObject *parent)
    : QObject(parent)
{
    m_currentVersion = QGuiApplication::applicationVersion().trimmed();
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

bool UpdateBridge::checkNow()
{
    // One check in flight: a second click is ignored rather than queued.
    // m_checking covers the window between the "checking" signal and the reply
    // object existing, so a reentrant caller cannot start a second request.
    if (m_checking || m_reply != nullptr)
        return false;

    // app/src/update.rs:125 maps an unreadable current version to "this build's
    // version number could not be read". A "dev" build (main.cpp's fallback
    // when FERROUS_APP_VERSION is missing) cannot be compared, so say so
    // instead of sending a request whose answer could not be used.
    Version current;
    if (!parseVersion(m_currentVersion, &current)) {
        m_latestVersion.clear();
        m_releaseName.clear();
        m_releaseNotes.clear();
        m_releaseUrl.clear();
        finish(QStringLiteral("error"),
               QStringLiteral("This build's version number (%1) could not be read, so it "
                              "cannot be compared to a release.")
                   .arg(m_currentVersion.isEmpty() ? QStringLiteral("empty")
                                                   : m_currentVersion),
               false);
        return true;
    }

    m_state = QStringLiteral("checking");
    m_checking = true;
    m_reason.clear();
    m_latestVersion.clear();
    m_releaseName.clear();
    m_releaseNotes.clear();
    m_releaseUrl.clear();
    m_timedOut = false;
    emit changed();

    if (m_network == nullptr)
        m_network = new QNetworkAccessManager(this);

    QNetworkRequest request{QUrl(m_endpoint)};
    // Same headers as app/src/update.rs:109-117. The user agent carries the
    // version only; nothing identifies the user or this machine.
    request.setRawHeader("Accept", "application/vnd.github+json");
    request.setRawHeader("User-Agent",
                         QByteArrayLiteral("FerrousStudio/") + m_currentVersion.toUtf8());

    m_reply = m_network->get(request);
    connect(m_reply, &QNetworkReply::finished, this,
            [this, reply = m_reply]() { handleReply(reply); });
    m_timeout.start();
    return true;
}

void UpdateBridge::handleReply(QNetworkReply *reply)
{
    if (reply == nullptr || reply != m_reply) {
        if (reply != nullptr)
            reply->deleteLater();
        return;
    }

    m_timeout.stop();
    m_reply = nullptr;

    if (m_timedOut) {
        m_timedOut = false;
        reply->deleteLater();
        finish(QStringLiteral("error"),
               QStringLiteral("The check timed out after 10 seconds. Check your internet "
                              "connection and try again."),
               true);
        return;
    }

    const int status =
        reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
    const QString phrase = reply->attribute(QNetworkRequest::HttpReasonPhraseAttribute)
                               .toString()
                               .trimmed();
    const QByteArray rateRemaining =
        reply->rawHeader(QByteArrayLiteral("X-RateLimit-Remaining")).trimmed();
    const QNetworkReply::NetworkError networkError = reply->error();
    const QString networkText = reply->errorString();
    const QByteArray body = reply->readAll();
    reply->deleteLater();

    if (networkError != QNetworkReply::NoError && status == 0) {
        // No HTTP answer at all: DNS/offline, connection failure, proxy or TLS.
        QString reason;
        switch (networkError) {
        case QNetworkReply::HostNotFoundError:
        case QNetworkReply::NetworkSessionFailedError:
        case QNetworkReply::TemporaryNetworkFailureError:
            reason = QStringLiteral("Offline: github.com could not be reached (%1). "
                                    "Nothing was sent; try again when you are online.")
                         .arg(networkText);
            break;
        case QNetworkReply::ConnectionRefusedError:
        case QNetworkReply::RemoteHostClosedError:
        case QNetworkReply::ProxyConnectionRefusedError:
        case QNetworkReply::ProxyNotFoundError:
        case QNetworkReply::ProxyTimeoutError:
            reason = QStringLiteral("The connection to github.com failed (%1). Check your "
                                    "network or proxy settings and try again.")
                         .arg(networkText);
            break;
        default:
            reason = QStringLiteral("The check could not reach github.com (%1).")
                         .arg(networkText);
            break;
        }
        finish(QStringLiteral("error"), reason, true);
        return;
    }

    if (status != 200) {
        if ((status == 403 || status == 429)
            && rateRemaining == QByteArrayLiteral("0")) {
            finish(QStringLiteral("error"),
                   QStringLiteral("GitHub's API rate limit is exhausted for this address. "
                                  "The check will work again later; nothing is downloaded."),
                   true);
            return;
        }
        if (status == 404) {
            finish(QStringLiteral("error"),
                   QStringLiteral("GitHub has no published release for this repository "
                                  "(HTTP 404)."),
                   true);
            return;
        }
        finish(QStringLiteral("error"),
               QStringLiteral("GitHub answered HTTP %1%2. Nothing was downloaded.")
                   .arg(status)
                   .arg(phrase.isEmpty() ? QString() : QStringLiteral(" ") + phrase),
               true);
        return;
    }

    QString error;
    if (!readRelease(body, &error)) {
        finish(QStringLiteral("error"), error, true);
        return;
    }
    const QString result = m_state;
    finish(result, QString(), true);
}

bool UpdateBridge::parseVersion(QString text, Version *out)
{
    // app/src/update.rs:163-177: trim, drop every leading v/V, then require
    // major and minor; a missing patch reads as 0 and a fourth component makes
    // the version unparsable.
    text = stripTagPrefix(text);
    const QStringList parts = text.split(QLatin1Char('.'), Qt::KeepEmptyParts);
    if (parts.size() < 2 || parts.size() > 3)
        return false;

    const auto part = [](const QString &value, quint32 *number) {
        if (value.isEmpty())
            return false;
        for (const QChar c : value) {
            if (!c.isDigit())
                return false;
        }
        bool ok = false;
        const quint32 parsed = value.toUInt(&ok);
        if (!ok)
            return false;
        *number = parsed;
        return true;
    };

    Version version;
    if (!part(parts.at(0), &version.major) || !part(parts.at(1), &version.minor))
        return false;
    if (parts.size() == 3 && !part(parts.at(2), &version.patch))
        return false;
    if (out != nullptr)
        *out = version;
    return true;
}

bool UpdateBridge::newerThan(const Version &latest, const Version &current)
{
    if (latest.major != current.major)
        return latest.major > current.major;
    if (latest.minor != current.minor)
        return latest.minor > current.minor;
    return latest.patch > current.patch;
}

bool UpdateBridge::readRelease(const QByteArray &body, QString *error)
{
    QJsonParseError parseError;
    const QJsonDocument document = QJsonDocument::fromJson(body, &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        *error = QStringLiteral("GitHub's answer could not be read (it was not JSON). "
                                "Nothing was downloaded; try again later.");
        return false;
    }

    const QJsonObject release = document.object();
    // app/src/update.rs:129-141: drafts and prereleases are ignored. The
    // endpoint normally excludes them, but the check must not advertise one.
    if (release.value(QStringLiteral("draft")).toBool()
        || release.value(QStringLiteral("prerelease")).toBool()) {
        *error = QStringLiteral("GitHub's latest release is marked draft or pre-release, "
                                "which this check ignores. No release was compared.");
        return false;
    }

    const QString tag = release.value(QStringLiteral("tag_name")).toString().trimmed();
    if (tag.isEmpty()) {
        *error = QStringLiteral("GitHub's answer has no release tag; it could not be read.");
        return false;
    }
    const QString version = stripTagPrefix(tag);

    Version latest;
    if (!parseVersion(version, &latest)) {
        *error = QStringLiteral("The release has an unexpected version number (%1).").arg(tag);
        return false;
    }
    Version current;
    if (!parseVersion(m_currentVersion, &current)) {
        *error = QStringLiteral("This build's version number could not be read, so it cannot "
                                "be compared to a release.");
        return false;
    }

    m_latestVersion = version;

    QString name = release.value(QStringLiteral("name")).toString().trimmed();
    if (name.isEmpty())
        name = QStringLiteral("Ferrous Studio %1").arg(version);
    m_releaseName = name;

    m_releaseNotes = plainNotes(release.value(QStringLiteral("body")).toString());

    // app/src/update.rs:145-148: html_url, or the repository's releases page.
    // Only https is accepted, so a malformed answer cannot hand an arbitrary
    // scheme to the shell.
    QString url = release.value(QStringLiteral("html_url")).toString().trimmed();
    const QUrl parsed(url);
    if (url.isEmpty() || !parsed.isValid() || parsed.scheme() != QLatin1String("https"))
        url = m_releasesUrl;
    m_releaseUrl = url;

    m_state = newerThan(latest, current) ? QStringLiteral("available")
                                        : QStringLiteral("upToDate");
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

bool UpdateBridge::openReleasePage()
{
    if (!canOpenRelease())
        return false;
    return QDesktopServices::openUrl(QUrl(m_releaseUrl));
}

bool UpdateBridge::evaluateForVerify(const QString &json)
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

    m_latestVersion.clear();
    m_releaseName.clear();
    m_releaseNotes.clear();
    m_releaseUrl.clear();

    QString error;
    if (!readRelease(json.toUtf8(), &error)) {
        finish(QStringLiteral("error"), error, false);
        return false;
    }
    const QString result = m_state;
    finish(result, QString(), false);
    return true;
}
