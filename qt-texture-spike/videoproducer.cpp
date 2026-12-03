#include "videoproducer.h"

#include <QDebug>
#include <QDir>
#include <QImage>
#include <QSize>

#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstring>
#include <memory>

#include <d3dcompiler.h>
#include <dxgi1_3.h>
#include <wrl/client.h>

using Microsoft::WRL::ComPtr;

namespace {

const char *kShaderSource = R"(
cbuffer Frame : register(b0)
{
    float  gTime;
    float2 gResolution;
    float  gPad;
};

struct VSOut
{
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

VSOut vs_main(uint id : SV_VertexID)
{
    VSOut o;
    float2 uv = float2((id == 1) ? 2.0 : 0.0, (id == 2) ? 2.0 : 0.0);
    o.pos = float4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    o.uv = uv;
    return o;
}

float hash(float2 p)
{
    return frac(sin(dot(p, float2(12.9898, 78.233))) * 43758.5453);
}

float4 ps_main(VSOut i) : SV_Target
{
    float2 uv = i.uv;
    float  t  = gTime;

    float2 p = uv * float2(1.6, 1.0);

    float3 a = float3(0.08, 0.30, 0.72);
    float3 b = float3(0.86, 0.18, 0.52);
    float3 c = float3(0.08, 0.78, 0.62);

    float n1 = 0.5 + 0.5 * sin(p.x * 3.1 + t * 0.9 + sin(p.y * 4.0 - t * 0.6));
    float n2 = 0.5 + 0.5 * sin(p.y * 2.7 - t * 0.7 + cos(p.x * 5.0 + t * 0.4));

    float3 col = lerp(a, b, n1);
    col = lerp(col, c, n2 * 0.55);

    float band = 0.5 + 0.5 * sin((p.x + p.y) * 2.0 - t * 1.1);
    col += 0.10 * band;

    float2 d = uv - 0.5;
    col *= 1.0 - 0.35 * dot(d, d);

    // Orientation markers. They make it obvious whether the texture arrives
    // in Qt with v=0 at the top (D3D convention) rather than vertically flipped.
    if (uv.x < 0.080 && uv.y < 0.080) col = float3(1.0, 1.0, 0.0); // top-left: yellow
    if (uv.y < 0.025)                 col = float3(0.10, 1.0, 0.15); // top: green
    if (uv.y > 0.975)                 col = float3(1.0, 0.05, 0.05); // bottom: red
    if (uv.x < 0.012)                 col = float3(1.0, 1.0, 1.0);  // left: white
    if (uv.x > 0.988)                 col = float3(0.0, 0.0, 0.0);  // right: black

    // A moving bar proves the texture is being updated every frame.
    float bar = 1.0 - step(0.012, abs(uv.x - frac(t * 0.12)));
    col = lerp(col, float3(1.0, 0.85, 0.1), bar * 0.75);

    // Slight dither so 8-bit BGRA does not band too obviously.
    col += (hash(uv * gResolution) - 0.5) / 255.0;

    return float4(saturate(col), 1.0);
}
)";

struct FrameConstants
{
    float time = 0.0f;
    float width = 1.0f;
    float height = 1.0f;
    float pad = 0.0f;
};
static_assert(sizeof(FrameConstants) == 16, "constant buffer must be 16 bytes");

QString hresultText(HRESULT hr)
{
    return QStringLiteral("0x%1").arg(static_cast<quint32>(hr), 8, 16, QLatin1Char('0'));
}

QString featureLevelText(D3D_FEATURE_LEVEL level)
{
    switch (level) {
    case D3D_FEATURE_LEVEL_11_1: return QStringLiteral("11_1");
    case D3D_FEATURE_LEVEL_11_0: return QStringLiteral("11_0");
    case D3D_FEATURE_LEVEL_10_1: return QStringLiteral("10_1");
    case D3D_FEATURE_LEVEL_10_0: return QStringLiteral("10_0");
    default: return QStringLiteral("other");
    }
}

ComPtr<ID3DBlob> compileShader(const char *entry, const char *target, QString *error)
{
    ComPtr<ID3DBlob> blob;
    ComPtr<ID3DBlob> errors;
    const HRESULT hr = D3DCompile(
        kShaderSource, std::strlen(kShaderSource), "gradient.hlsl", nullptr, nullptr,
        entry, target, D3DCOMPILE_OPTIMIZATION_LEVEL3, 0, blob.GetAddressOf(),
        errors.GetAddressOf());
    if (FAILED(hr)) {
        if (errors) {
            *error = QString::fromUtf8(static_cast<const char *>(errors->GetBufferPointer()),
                                       static_cast<int>(errors->GetBufferSize()));
        } else {
            *error = hresultText(hr);
        }
        return {};
    }
    return blob;
}

} // namespace

VideoProducer::VideoProducer(QObject *parent)
    : QObject(parent)
{
}

VideoProducer::~VideoProducer()
{
    stop();
}

DXGI_FORMAT VideoProducer::dxgiFormatFor(Format format)
{
    switch (format) {
    case Format::Bgra8: return DXGI_FORMAT_B8G8R8A8_UNORM;
    case Format::Rgba8: return DXGI_FORMAT_R8G8B8A8_UNORM;
    case Format::Rgba16f: return DXGI_FORMAT_R16G16B16A16_FLOAT;
    }
    return DXGI_FORMAT_B8G8R8A8_UNORM;
}

QString VideoProducer::formatName(Format format)
{
    switch (format) {
    case Format::Bgra8: return QStringLiteral("BGRA8");
    case Format::Rgba8: return QStringLiteral("RGBA8");
    case Format::Rgba16f: return QStringLiteral("RGBA16F");
    }
    return QStringLiteral("unknown");
}

QString VideoProducer::formatName() const
{
    return formatName(format());
}

bool VideoProducer::start(int widthPx, int heightPx, Format format)
{
    stop();

    if (widthPx < 2 || heightPx < 2) {
        return false;
    }

    m_pendingWidth.store(widthPx);
    m_pendingHeight.store(heightPx);
    m_format.store(int(format));
    m_width.store(0);
    m_height.store(0);
    m_frames.store(0);
    m_skippedFrames.store(0);
    m_fps.store(0.0);
    m_cpuMs.store(0.0);
    m_consumerAttached.store(false);
    m_paused.store(false);
    m_running.store(true);

    {
        std::lock_guard<std::mutex> lock(m_publishMutex);
        if (m_published.handle) {
            CloseHandle(m_published.handle);
            m_published = {};
        }
    }

    m_thread = std::thread(&VideoProducer::run, this);
    return true;
}

void VideoProducer::stop()
{
    m_running.store(false);
    m_paused.store(false);
    if (m_thread.joinable()) {
        m_thread.join();
    }

    {
        std::lock_guard<std::mutex> lock(m_publishMutex);
        if (m_published.handle) {
            CloseHandle(m_published.handle);
            m_published = {};
        }
    }
    m_width.store(0);
    m_height.store(0);
    m_fps.store(0.0);
}

void VideoProducer::setFormat(Format format)
{
    if (isRunning() && this->format() == format) {
        return;
    }
    const int w = m_width.load() > 0 ? m_width.load() : m_pendingWidth.load();
    const int h = m_height.load() > 0 ? m_height.load() : m_pendingHeight.load();
    stop();
    if (w >= 2 && h >= 2) {
        start(w, h, format);
    } else {
        m_format.store(int(format));
    }
}

void VideoProducer::resize(int widthPx, int heightPx)
{
    if (widthPx < 2 || heightPx < 2) {
        return;
    }
    m_pendingWidth.store(widthPx);
    m_pendingHeight.store(heightPx);
}

void VideoProducer::setPaused(bool paused)
{
    m_paused.store(paused);
}

void VideoProducer::setDebugDumpPath(const QString &path)
{
    std::lock_guard<std::mutex> lock(m_dumpMutex);
    m_debugDumpPath = path;
}

VideoProducer::SharedFrame VideoProducer::takeFrame()
{
    std::lock_guard<std::mutex> lock(m_publishMutex);
    if (!m_published.isValid()) {
        return {};
    }

    HANDLE duplicate = nullptr;
    if (!DuplicateHandle(GetCurrentProcess(), m_published.handle, GetCurrentProcess(),
                         &duplicate, 0, FALSE, DUPLICATE_SAME_ACCESS)) {
        qWarning().noquote() << "[producer] DuplicateHandle failed:"
                             << GetLastError();
        return {};
    }

    SharedFrame copy = m_published;
    copy.handle = duplicate;
    m_consumerAttached.store(true);
    return copy;
}

QString VideoProducer::info() const
{
    std::lock_guard<std::mutex> lock(m_infoMutex);
    return m_info;
}

void VideoProducer::setInfo(const QString &text)
{
    {
        std::lock_guard<std::mutex> lock(m_infoMutex);
        m_info = text;
    }
    qInfo().noquote() << "[producer]" << text;
    emit infoChanged();
}

void VideoProducer::run()
{
    const auto fail = [this](const QString &what, HRESULT hr) {
        setInfo(QStringLiteral("FAILED: %1 (%2)").arg(what, hresultText(hr)));
        m_running.store(false);
    };

    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> context;
    D3D_FEATURE_LEVEL featureLevel = D3D_FEATURE_LEVEL_11_0;

    const UINT baseFlags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
    HRESULT hr = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr,
                                   baseFlags | D3D11_CREATE_DEVICE_DEBUG, nullptr, 0,
                                   D3D11_SDK_VERSION, device.GetAddressOf(),
                                   &featureLevel, context.GetAddressOf());
    if (FAILED(hr)) {
        hr = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, baseFlags,
                               nullptr, 0, D3D11_SDK_VERSION, device.GetAddressOf(),
                               &featureLevel, context.GetAddressOf());
    }
    if (FAILED(hr)) {
        hr = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_WARP, nullptr, baseFlags,
                               nullptr, 0, D3D11_SDK_VERSION, device.GetAddressOf(),
                               &featureLevel, context.GetAddressOf());
    }
    if (FAILED(hr)) {
        fail(QStringLiteral("D3D11CreateDevice"), hr);
        return;
    }

    ComPtr<IDXGIDevice> dxgiDevice;
    ComPtr<IDXGIAdapter> dxgiAdapter;
    DXGI_ADAPTER_DESC adapterDesc{};
    QString adapterName = QStringLiteral("unknown");
    LUID adapterLuid{};
    if (SUCCEEDED(device->QueryInterface(IID_PPV_ARGS(dxgiDevice.GetAddressOf()))) &&
        SUCCEEDED(dxgiDevice->GetAdapter(dxgiAdapter.GetAddressOf())) &&
        SUCCEEDED(dxgiAdapter->GetDesc(&adapterDesc))) {
        adapterName = QString::fromWCharArray(adapterDesc.Description).trimmed();
        adapterLuid = adapterDesc.AdapterLuid;
    }

    QString shaderError;
    ComPtr<ID3DBlob> vsBlob = compileShader("vs_main", "vs_5_0", &shaderError);
    ComPtr<ID3DBlob> psBlob;
    if (vsBlob) {
        psBlob = compileShader("ps_main", "ps_5_0", &shaderError);
    }
    if (!vsBlob || !psBlob) {
        setInfo(QStringLiteral("FAILED: shader compile: %1").arg(shaderError));
        m_running.store(false);
        return;
    }

    ComPtr<ID3D11VertexShader> vs;
    ComPtr<ID3D11PixelShader> ps;
    if (FAILED(device->CreateVertexShader(vsBlob->GetBufferPointer(),
                                          vsBlob->GetBufferSize(), nullptr,
                                          vs.GetAddressOf())) ||
        FAILED(device->CreatePixelShader(psBlob->GetBufferPointer(),
                                         psBlob->GetBufferSize(), nullptr,
                                         ps.GetAddressOf()))) {
        fail(QStringLiteral("CreateShader"), E_FAIL);
        return;
    }

    D3D11_BUFFER_DESC cbDesc{};
    cbDesc.ByteWidth = sizeof(FrameConstants);
    cbDesc.Usage = D3D11_USAGE_DYNAMIC;
    cbDesc.BindFlags = D3D11_BIND_CONSTANT_BUFFER;
    cbDesc.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE;
    ComPtr<ID3D11Buffer> constantBuffer;
    if (FAILED(device->CreateBuffer(&cbDesc, nullptr, constantBuffer.GetAddressOf()))) {
        fail(QStringLiteral("CreateConstantBuffer"), E_FAIL);
        return;
    }

    context->IASetInputLayout(nullptr);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    context->VSSetShader(vs.Get(), nullptr, 0);
    context->PSSetShader(ps.Get(), nullptr, 0);
    context->VSSetConstantBuffers(0, 1, constantBuffer.GetAddressOf());
    context->PSSetConstantBuffers(0, 1, constantBuffer.GetAddressOf());

    struct TextureSet
    {
        ComPtr<ID3D11Texture2D> texture;
        ComPtr<ID3D11RenderTargetView> rtv;
        ComPtr<IDXGIKeyedMutex> mutex;
        HANDLE sharedHandle = nullptr;
        int width = 0;
        int height = 0;
        Format format = Format::Bgra8;
        DXGI_FORMAT dxgi = DXGI_FORMAT_UNKNOWN;

        void reset()
        {
            rtv.Reset();
            mutex.Reset();
            texture.Reset();
            if (sharedHandle) {
                CloseHandle(sharedHandle);
                sharedHandle = nullptr;
            }
        }

        ~TextureSet() { reset(); }
    };

    auto createTextureSet = [&](TextureSet *set, int w, int h, Format fmt) -> bool {
        set->reset();

        D3D11_TEXTURE2D_DESC desc{};
        desc.Width = static_cast<UINT>(w);
        desc.Height = static_cast<UINT>(h);
        desc.MipLevels = 1;
        desc.ArraySize = 1;
        desc.Format = dxgiFormatFor(fmt);
        desc.SampleDesc.Count = 1;
        desc.SampleDesc.Quality = 0;
        desc.Usage = D3D11_USAGE_DEFAULT;
        desc.BindFlags = D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE;
        desc.CPUAccessFlags = 0;
        desc.MiscFlags = D3D11_RESOURCE_MISC_SHARED_NTHANDLE |
                         D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX;

        HRESULT r = device->CreateTexture2D(&desc, nullptr, set->texture.GetAddressOf());
        if (FAILED(r)) {
            setInfo(QStringLiteral("FAILED: CreateTexture2D %1x%2 %3 (%4)")
                        .arg(w).arg(h)
                        .arg(formatName(fmt), hresultText(r)));
            return false;
        }

        r = device->CreateRenderTargetView(set->texture.Get(), nullptr,
                                           set->rtv.GetAddressOf());
        if (FAILED(r)) {
            setInfo(QStringLiteral("FAILED: CreateRenderTargetView (%1)")
                        .arg(hresultText(r)));
            return false;
        }

        r = set->texture.As(&set->mutex);
        if (FAILED(r)) {
            setInfo(QStringLiteral("FAILED: IDXGIKeyedMutex (%1)").arg(hresultText(r)));
            return false;
        }

        ComPtr<IDXGIResource1> resource;
        r = set->texture.As(&resource);
        if (FAILED(r)) {
            setInfo(QStringLiteral("FAILED: IDXGIResource1 (%1)").arg(hresultText(r)));
            return false;
        }

        r = resource->CreateSharedHandle(
            nullptr, DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE,
            nullptr, &set->sharedHandle);
        if (FAILED(r)) {
            setInfo(QStringLiteral("FAILED: CreateSharedHandle (%1)").arg(hresultText(r)));
            return false;
        }

        set->width = w;
        set->height = h;
        set->format = fmt;
        set->dxgi = desc.Format;
        return true;
    };

    auto dumpTexture = [&](TextureSet *set) {
        QString directory;
        {
            std::lock_guard<std::mutex> lock(m_dumpMutex);
            directory = m_debugDumpPath;
        }
        if (directory.isEmpty()) {
            return;
        }
        QDir().mkpath(directory);

        D3D11_TEXTURE2D_DESC desc{};
        set->texture->GetDesc(&desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
        desc.MiscFlags = 0;

        ComPtr<ID3D11Texture2D> staging;
        if (FAILED(device->CreateTexture2D(&desc, nullptr, staging.GetAddressOf()))) {
            return;
        }
        context->CopyResource(staging.Get(), set->texture.Get());

        D3D11_MAPPED_SUBRESOURCE mapped{};
        if (FAILED(context->Map(staging.Get(), 0, D3D11_MAP_READ, 0, &mapped))) {
            return;
        }

        QImage image;
        if (set->format == Format::Rgba16f) {
            image = QImage(set->width, set->height, QImage::Format_RGB32);
            for (int y = 0; y < set->height; ++y) {
                const quint16 *src = reinterpret_cast<const quint16 *>(
                    static_cast<const uchar *>(mapped.pData) + y * mapped.RowPitch);
                QRgb *dst = reinterpret_cast<QRgb *>(image.scanLine(y));
                for (int x = 0; x < set->width; ++x) {
                    const int i = x * 4;
                    auto halfToByte = [](quint16 h) {
                        const int sign = (h >> 15) & 1;
                        const int exp = (h >> 10) & 0x1f;
                        const int mant = h & 0x3ff;
                        float v = 0.0f;
                        if (exp == 0) {
                            v = mant ? std::ldexp(float(mant), -24) : 0.0f;
                        } else if (exp != 31) {
                            v = std::ldexp(float(mant + 1024), exp - 25);
                        } else {
                            v = mant ? 1.0f : 0.0f;
                        }
                        if (sign) {
                            v = -v;
                        }
                        return int(std::clamp(v, 0.0f, 1.0f) * 255.0f + 0.5f);
                    };
                    dst[x] = qRgb(halfToByte(src[i]), halfToByte(src[i + 1]),
                                  halfToByte(src[i + 2]));
                }
            }
        } else {
            const QImage::Format qformat = set->format == Format::Bgra8
                                               ? QImage::Format_ARGB32
                                               : QImage::Format_RGBA8888;
            image = QImage(set->width, set->height, qformat);
            for (int y = 0; y < set->height; ++y) {
                std::memcpy(image.scanLine(y),
                            static_cast<const uchar *>(mapped.pData) +
                                y * mapped.RowPitch,
                            size_t(set->width) * 4);
            }
        }

        context->Unmap(staging.Get(), 0);

        const QString path = QDir(directory).filePath(
            QStringLiteral("producer_%1.png").arg(formatName(set->format)));
        if (image.save(path)) {
            qInfo().noquote() << "[producer] debug readback ->" << path
                              << image.size();
        }
    };

    auto publishTexture = [&](TextureSet *set) {
        HANDLE duplicate = nullptr;
        if (!DuplicateHandle(GetCurrentProcess(), set->sharedHandle,
                             GetCurrentProcess(), &duplicate, 0, FALSE,
                             DUPLICATE_SAME_ACCESS)) {
            qWarning().noquote() << "[producer] publish DuplicateHandle failed:"
                                 << GetLastError();
            return;
        }

        const quint64 generation = m_generation.fetch_add(1) + 1;
        {
            std::lock_guard<std::mutex> lock(m_publishMutex);
            if (m_published.handle) {
                CloseHandle(m_published.handle);
            }
            m_published.handle = duplicate;
            m_published.width = set->width;
            m_published.height = set->height;
            m_published.generation = generation;
            m_published.dxgiFormat = set->dxgi;
            m_published.format = set->format;
        }

        m_width.store(set->width);
        m_height.store(set->height);
        emit frameReady();
    };

    const Format initialFormat = format();
    int wantWidth = m_pendingWidth.load();
    int wantHeight = m_pendingHeight.load();

    std::unique_ptr<TextureSet> current(new TextureSet);
    if (!createTextureSet(current.get(), wantWidth, wantHeight, initialFormat)) {
        m_running.store(false);
        return;
    }

    setInfo(QStringLiteral("%1 | FL %2 | %3 %4x%5 | shared NT handle + keyed mutex | "
                           "producer device LUID %6:%7")
                .arg(adapterName, featureLevelText(featureLevel),
                     formatName(initialFormat))
                .arg(wantWidth)
                .arg(wantHeight)
                .arg(static_cast<quint32>(adapterLuid.HighPart), 8, 16, QLatin1Char('0'))
                .arg(static_cast<quint32>(adapterLuid.LowPart), 8, 16, QLatin1Char('0')));

    const auto shaderStart = std::chrono::steady_clock::now();
    auto nextFrame = shaderStart;
    auto fpsWindowStart = shaderStart;
    std::uint64_t fpsWindowFrames = 0;
    bool publishPending = true;
    bool loggedAttached = false;

    while (m_running.load()) {
        if (m_paused.load()) {
            std::this_thread::sleep_for(std::chrono::milliseconds(15));
            fpsWindowStart = std::chrono::steady_clock::now();
            fpsWindowFrames = 0;
            nextFrame = fpsWindowStart;
            m_fps.store(0.0);
            continue;
        }

        const int pendingWidth = m_pendingWidth.load();
        const int pendingHeight = m_pendingHeight.load();
        const Format pendingFormat = format();
        if (pendingWidth >= 2 && pendingHeight >= 2 &&
            (pendingWidth != current->width || pendingHeight != current->height ||
             pendingFormat != current->format)) {
            if (createTextureSet(current.get(), pendingWidth, pendingHeight,
                                 pendingFormat)) {
                publishPending = true;
                qInfo().noquote() << "[producer] recreated shared texture"
                                  << pendingWidth << "x" << pendingHeight
                                  << formatName(pendingFormat);
            } else {
                // Keep the previous texture alive; try again next tick.
                std::this_thread::sleep_for(std::chrono::milliseconds(50));
                continue;
            }
        }

        HRESULT acquire = current->mutex->AcquireSync(0, 20);
        if (acquire == static_cast<HRESULT>(WAIT_TIMEOUT)) {
            // No consumer has handed key 0 back. This happens when the Qt
            // window is hidden, when the consumer crashed, or on a very long
            // render frame. Reclaim key 1 only if it is still ours.
            if (current->mutex->AcquireSync(1, 0) == S_OK) {
                current->mutex->ReleaseSync(0);
                acquire = current->mutex->AcquireSync(0, 20);
            }
        }
        if (acquire != S_OK) {
            ++m_skippedFrames;
            if (m_skippedFrames.load() == 1 || (m_skippedFrames.load() % 120) == 0) {
                qWarning().noquote()
                    << "[producer] keyed mutex acquire timed out; skipped="
                    << m_skippedFrames.load()
                    << "consumerAttached=" << m_consumerAttached.load();
            }
            std::this_thread::sleep_for(std::chrono::milliseconds(2));
            continue;
        }

        const auto drawStart = std::chrono::steady_clock::now();
        const float seconds =
            std::chrono::duration<float>(drawStart - shaderStart).count();

        FrameConstants constants;
        constants.time = seconds;
        constants.width = static_cast<float>(current->width);
        constants.height = static_cast<float>(current->height);

        D3D11_MAPPED_SUBRESOURCE mapped{};
        if (SUCCEEDED(context->Map(constantBuffer.Get(), 0, D3D11_MAP_WRITE_DISCARD,
                                   0, &mapped))) {
            std::memcpy(mapped.pData, &constants, sizeof(constants));
            context->Unmap(constantBuffer.Get(), 0);
        }

        D3D11_VIEWPORT viewport{};
        viewport.Width = static_cast<float>(current->width);
        viewport.Height = static_cast<float>(current->height);
        viewport.MinDepth = 0.0f;
        viewport.MaxDepth = 1.0f;

        const float clear[4] = {0.02f, 0.03f, 0.05f, 1.0f};
        context->ClearRenderTargetView(current->rtv.Get(), clear);
        context->OMSetRenderTargets(1, current->rtv.GetAddressOf(), nullptr);
        context->RSSetViewports(1, &viewport);
        context->Draw(3, 0);

        const quint64 frameIndex = m_frames.load();
        if (frameIndex == 20 || frameIndex == 120 || frameIndex == 240) {
            dumpTexture(current.get());
        }

        const HRESULT release = current->mutex->ReleaseSync(1);
        if (release == DXGI_ERROR_DEVICE_REMOVED ||
            release == DXGI_ERROR_DEVICE_RESET) {
            setInfo(QStringLiteral("FAILED: device removed (%1)").arg(hresultText(release)));
            break;
        }

        if (publishPending) {
            publishTexture(current.get());
            publishPending = false;
        }

        if (!m_consumerAttached.load()) {
            // Keep the producer alive before the first consumer appears. Once a
            // consumer exists, it is responsible for releasing key 0.
            if (current->mutex->AcquireSync(1, 0) == S_OK) {
                current->mutex->ReleaseSync(0);
            }
        } else if (!loggedAttached) {
            loggedAttached = true;
            qInfo().noquote() << "[producer] consumer attached; keyed mutex handshake active";
        }

        ++m_frames;
        ++fpsWindowFrames;

        const auto now = std::chrono::steady_clock::now();
        const double cpuMs =
            std::chrono::duration<double, std::milli>(now - drawStart).count();
        const double oldCpu = m_cpuMs.load();
        m_cpuMs.store(oldCpu <= 0.0 ? cpuMs : oldCpu * 0.9 + cpuMs * 0.1);

        const double elapsed =
            std::chrono::duration<double>(now - fpsWindowStart).count();
        if (elapsed >= 1.0) {
            m_fps.store(static_cast<double>(fpsWindowFrames) / elapsed);
            fpsWindowStart = now;
            fpsWindowFrames = 0;
        }

        // 60 Hz target even on a 144 Hz panel. The consumer renders on Qt's
        // own vsync, so the two are intentionally decoupled.
        nextFrame += std::chrono::microseconds(16667);
        if (nextFrame > now) {
            std::this_thread::sleep_until(nextFrame);
        } else if (now - nextFrame > std::chrono::milliseconds(100)) {
            nextFrame = now;
        }
    }

    m_running.store(false);

    // After the last ReleaseSync(1) the texture is unlocked. If a consumer is
    // not holding it, take key 1 and restore key 0 so the resource is left in
    // its initial state. If the consumer owns key 1, leave it alone.
    if (current && current->mutex) {
        if (current->mutex->AcquireSync(1, 0) == S_OK) {
            current->mutex->ReleaseSync(0);
        }
    }

    qInfo().noquote() << "[producer] render thread stopped after" << m_frames.load()
                      << "frames (" << m_skippedFrames.load() << "skipped)";

    context->ClearState();
    context->Flush();
    current.reset();
    constantBuffer.Reset();
    ps.Reset();
    vs.Reset();
    context.Reset();
    device.Reset();
}
