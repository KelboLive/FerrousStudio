#pragma once

#include <QObject>
#include <QString>

#include <atomic>
#include <cstdint>
#include <mutex>
#include <thread>

#include <windows.h>
#include <d3d11.h>
#include <dxgi1_2.h>

// Standalone D3D11 producer. It owns its own ID3D11Device/context, renders a
// moving gradient into a shared NT-handle texture, and publishes a duplicated
// handle that the Qt render thread can open on Qt's own RHI device.
//
// Synchronisation is a DXGI keyed mutex:
//   producer: AcquireSync(0) -> draw -> ReleaseSync(1)
//   consumer: AcquireSync(1) -> sample -> ReleaseSync(0)
// A watchdog in the producer reclaims key 0 if no consumer is consuming, so a
// hidden/stopped Qt window cannot permanently wedge the producer.
class VideoProducer : public QObject
{
    Q_OBJECT

public:
    enum class Format {
        Bgra8,
        Rgba8,
        Rgba16f,
    };
    Q_ENUM(Format)

    struct SharedFrame {
        HANDLE handle = nullptr; // duplicate, owned by the caller
        int width = 0;
        int height = 0;
        quint64 generation = 0;
        DXGI_FORMAT dxgiFormat = DXGI_FORMAT_B8G8R8A8_UNORM;
        Format format = Format::Bgra8;

        bool isValid() const { return handle != nullptr && width > 0 && height > 0; }
    };

    explicit VideoProducer(QObject *parent = nullptr);
    ~VideoProducer() override;

    bool start(int widthPx, int heightPx, Format format);
    void stop();
    void setFormat(Format format);
    void resize(int widthPx, int heightPx);
    void setPaused(bool paused);
    void setDebugDumpPath(const QString &path);

    // Called from the Qt render thread. The returned handle is a duplicate and
    // must be closed by the caller. Marks that a consumer exists.
    SharedFrame takeFrame();

    quint64 frameSerial() const { return m_generation.load(); }
    quint64 frames() const { return m_frames.load(); }
    double fps() const { return m_fps.load(); }
    double cpuMs() const { return m_cpuMs.load(); }
    bool isRunning() const { return m_running.load(); }
    bool isPaused() const { return m_paused.load(); }
    int width() const { return m_width.load(); }
    int height() const { return m_height.load(); }
    Format format() const { return static_cast<Format>(m_format.load()); }
    QString info() const;
    QString formatName() const;
    static QString formatName(Format format);

signals:
    void frameReady();
    void infoChanged();

private:
    void run();
    void setInfo(const QString &text);
    static DXGI_FORMAT dxgiFormatFor(Format format);

    std::thread m_thread;
    std::atomic<bool> m_running{false};
    std::atomic<bool> m_paused{false};
    std::atomic<int> m_pendingWidth{0};
    std::atomic<int> m_pendingHeight{0};
    std::atomic<int> m_width{0};
    std::atomic<int> m_height{0};
    std::atomic<int> m_format{int(Format::Bgra8)};
    std::atomic<bool> m_consumerAttached{false};
    std::atomic<quint64> m_generation{0};
    std::atomic<quint64> m_frames{0};
    std::atomic<quint64> m_skippedFrames{0};
    std::atomic<double> m_fps{0.0};
    std::atomic<double> m_cpuMs{0.0};

    mutable std::mutex m_publishMutex;
    SharedFrame m_published;

    mutable std::mutex m_infoMutex;
    QString m_info;

    mutable std::mutex m_dumpMutex;
    QString m_debugDumpPath;
};
