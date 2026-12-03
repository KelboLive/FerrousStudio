#include "soundboardstore.h"

#include <QDateTime>
#include <QDebug>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QSaveFile>

namespace {

constexpr const char *kSchema = "ferrous.soundboard-pads";
constexpr int kSchemaVersion = 1;

// The panel's model roles. Keeping this list explicit means a future settings
// schema can add fields deliberately instead of persisting QML junk.
const char *const kRoles[] = {
    "padId",  "label",    "soundName", "soundSlot", "hotkey",
    "color",  "holdMode", "retrigger", "volume",    "playing",
};

QJsonObject normalizePad(const QVariantMap &pad)
{
    QJsonObject object;
    for (const char *role : kRoles) {
        const QVariant value = pad.value(QString::fromLatin1(role));
        if (!value.isValid())
            continue;
        if (role == QLatin1String("playing"))
            object.insert(QString::fromLatin1(role), value.toBool());
        else if (role == QLatin1String("volume"))
            object.insert(QString::fromLatin1(role), value.toDouble());
        else
            object.insert(QString::fromLatin1(role), value.toString());
    }
    return object;
}

} // namespace

SoundboardStore::SoundboardStore(QObject *parent)
    : QObject(parent)
{
}

void SoundboardStore::setStoragePath(const QString &path)
{
    if (m_storagePath == path)
        return;
    m_storagePath = path;
    emit storagePathChanged();
    setStatus(QStringLiteral("soundboard: %1").arg(QFileInfo(path).fileName()));
    qInfo().noquote() << "[soundboard] store:" << QDir::toNativeSeparators(path);
}

void SoundboardStore::setStatus(const QString &status)
{
    if (m_statusText == status)
        return;
    m_statusText = status;
    emit statusTextChanged();
}

void SoundboardStore::setLastAction(const QString &action)
{
    if (m_lastAction == action)
        return;
    m_lastAction = action;
    emit lastActionChanged();
}

QVariantList SoundboardStore::load()
{
    QVariantList pads;
    if (m_storagePath.isEmpty() || !QFileInfo::exists(m_storagePath)) {
        setStatus(QStringLiteral("soundboard: no pads loaded"));
        return pads;
    }

    QFile file(m_storagePath);
    if (!file.open(QIODevice::ReadOnly)) {
        setStatus(QStringLiteral("soundboard: cannot read %1")
                      .arg(QFileInfo(m_storagePath).fileName()));
        qWarning().noquote() << "[soundboard] cannot read"
                             << QDir::toNativeSeparators(m_storagePath);
        return pads;
    }

    QJsonParseError parseError {};
    const auto doc = QJsonDocument::fromJson(file.readAll(), &parseError);
    if (parseError.error != QJsonParseError::NoError) {
        setStatus(QStringLiteral("soundboard: invalid JSON (%1)").arg(parseError.errorString()));
        qWarning().noquote() << "[soundboard] invalid JSON:"
                             << QDir::toNativeSeparators(m_storagePath) << parseError.errorString();
        return pads;
    }

    QJsonArray array;
    if (doc.isArray()) {
        array = doc.array();
    } else {
        const QJsonObject envelope = doc.object();
        if (envelope.value("schema").toString() != QString::fromLatin1(kSchema)
            || envelope.value("schemaVersion").toInt(-1) != kSchemaVersion) {
            setStatus(QStringLiteral("soundboard: unsupported pad document"));
            qWarning().noquote() << "[soundboard] unsupported pad document"
                                 << QDir::toNativeSeparators(m_storagePath);
            return pads;
        }
        array = envelope.value("pads").toArray();
    }

    pads.reserve(array.size());
    for (const auto &value : array)
        pads.append(value.toObject().toVariantMap());

    m_padCount = pads.size();
    setStatus(QStringLiteral("soundboard: loaded %1 pad(s)").arg(m_padCount));
    qInfo().noquote() << "[soundboard] loaded" << m_padCount << "pad(s) from"
                      << QDir::toNativeSeparators(m_storagePath);
    return pads;
}

bool SoundboardStore::persist(const QVariantList &pads)
{
    if (m_storagePath.isEmpty()) {
        setStatus(QStringLiteral("soundboard: no storage path"));
        return false;
    }

    const QString dir = QFileInfo(m_storagePath).absolutePath();
    if (!QDir().mkpath(dir)) {
        setStatus(QStringLiteral("soundboard: cannot create storage directory"));
        return false;
    }

    QJsonArray array;
    for (const auto &value : pads)
        array.append(normalizePad(value.toMap()));

    QJsonObject envelope {
        { "schema", QString::fromLatin1(kSchema) },
        { "schemaVersion", kSchemaVersion },
        { "app", QStringLiteral("FerrousStudio") },
        { "savedAt", QDateTime::currentDateTimeUtc().toString(Qt::ISODate) },
        { "padCount", array.size() },
        { "pads", array },
    };

    QSaveFile file(m_storagePath);
    if (!file.open(QIODevice::WriteOnly)) {
        setStatus(QStringLiteral("soundboard: cannot write %1")
                      .arg(QFileInfo(m_storagePath).fileName()));
        return false;
    }
    const QByteArray bytes = QJsonDocument(envelope).toJson(QJsonDocument::Indented);
    if (file.write(bytes) != bytes.size() || !file.commit()) {
        setStatus(QStringLiteral("soundboard: atomic write failed"));
        return false;
    }

    m_padCount = array.size();
    setStatus(QStringLiteral("soundboard: saved %1 pad(s)").arg(m_padCount));
    setLastAction(QStringLiteral("saved %1 pad(s)").arg(m_padCount));
    qInfo().noquote() << "[soundboard] saved" << m_padCount << "pad(s)" << bytes.size()
                      << "bytes to" << QDir::toNativeSeparators(m_storagePath);
    return true;
}

void SoundboardStore::noteTriggered(const QVariantMap &pad)
{
    const QString label = pad.value(QStringLiteral("label")).toString();
    const QString hold = pad.value(QStringLiteral("holdMode")).toString();
    const QString padId = pad.value(QStringLiteral("padId")).toString();
    const QString sound = pad.value(QStringLiteral("soundName")).toString();
    const QString action = QStringLiteral("triggered %1 · %2")
                               .arg(label.isEmpty() ? padId : label, hold);
    setLastAction(action);
    qInfo().noquote() << "[soundboard] padTriggered" << padId << label << hold
                      << (sound.isEmpty() ? QStringLiteral("(no sound)") : sound)
                      << "- stub: no audio backend yet";
}

void SoundboardStore::noteReleased(const QString &padId)
{
    setLastAction(QStringLiteral("released %1").arg(padId));
    qInfo().noquote() << "[soundboard] padReleased" << padId << "- stub: no audio backend yet";
}

void SoundboardStore::noteStopAll()
{
    setLastAction(QStringLiteral("stop all"));
    qInfo().noquote() << "[soundboard] stopAllRequested - stub: no audio backend yet";
}

void SoundboardStore::noteBrowse(const QString &padId)
{
    setLastAction(QStringLiteral("browse %1 (no picker yet)").arg(padId));
    qInfo().noquote() << "[soundboard] browseRequested" << padId
                      << "- stub: native file picker comes with the backend";
}
