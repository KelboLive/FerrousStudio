#pragma once

#include <QString>
#include <atomic>
#include <cstdint>
#include <mutex>
#include <thread>

#include <windows.h>

// Renders an animated gradient into a native child HWND using a D3D11
// flip-model swap chain. All D3D objects are created, used and destroyed on
// the render thread; the UI thread only posts resize / pause requests.
//
// Copied from qt-preview-spike/d3drenderer.*, with one addition: the controller
// waits for the first successful Present (hasPresented()) before showing the
// child HWND, so a fresh swap chain never flashes white.
class D3DRenderer
{
public:
    D3DRenderer() = default;
    ~D3DRenderer();

    D3DRenderer(const D3DRenderer &) = delete;
    D3DRenderer &operator=(const D3DRenderer &) = delete;

    bool start(HWND childHwnd, int widthPx, int heightPx);
    void stop();

    // Called from the UI thread. Applied by the render thread before the next
    // present, so ResizeBuffers never races with rendering.
    void resize(int widthPx, int heightPx);
    void setPaused(bool paused);

    double fps() const { return m_fps.load(std::memory_order_relaxed); }
    std::uint64_t frames() const { return m_frames.load(std::memory_order_relaxed); }
    bool hasPresented() const { return frames() > 0; }
    bool running() const { return m_running.load(std::memory_order_relaxed); }
    QString info() const;

private:
    void run();
    void setInfo(const QString &info);

    HWND m_hwnd = nullptr;
    std::thread m_thread;
    std::atomic<bool> m_running{false};
    std::atomic<bool> m_paused{false};
    std::atomic<int> m_pendingWidth{0};
    std::atomic<int> m_pendingHeight{0};
    std::atomic<double> m_fps{0.0};
    std::atomic<std::uint64_t> m_frames{0};

    mutable std::mutex m_infoMutex;
    QString m_info;
};
