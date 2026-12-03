#include "d3drenderer.h"

#include <QDebug>

#include <algorithm>
#include <chrono>
#include <cstring>

#include <d3d11.h>
#include <d3dcompiler.h>
#include <dxgi1_2.h>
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

D3DRenderer::~D3DRenderer()
{
    stop();
}

bool D3DRenderer::start(HWND childHwnd, int widthPx, int heightPx)
{
    if (m_running.load()) {
        return true;
    }
    if (!IsWindow(childHwnd) || widthPx < 2 || heightPx < 2) {
        return false;
    }

    m_hwnd = childHwnd;
    m_pendingWidth.store(widthPx);
    m_pendingHeight.store(heightPx);
    m_paused.store(false);
    m_fps.store(0.0);
    m_frames.store(0);
    m_running.store(true);
    m_thread = std::thread(&D3DRenderer::run, this);
    return true;
}

void D3DRenderer::stop()
{
    m_running.store(false);
    m_paused.store(false);
    if (m_thread.joinable()) {
        m_thread.join();
    }
    m_fps.store(0.0);
}

void D3DRenderer::resize(int widthPx, int heightPx)
{
    if (widthPx < 2 || heightPx < 2) {
        return;
    }
    m_pendingWidth.store(widthPx);
    m_pendingHeight.store(heightPx);
}

void D3DRenderer::setPaused(bool paused)
{
    m_paused.store(paused);
}

QString D3DRenderer::info() const
{
    std::lock_guard<std::mutex> lock(m_infoMutex);
    return m_info;
}

void D3DRenderer::setInfo(const QString &info)
{
    {
        std::lock_guard<std::mutex> lock(m_infoMutex);
        m_info = info;
    }
    qInfo().noquote() << "[preview-d3d]" << info;
}

void D3DRenderer::run()
{
    const auto fail = [this](const QString &what, HRESULT hr) {
        setInfo(QStringLiteral("FAILED: %1 (%2)").arg(what, hresultText(hr)));
        m_running.store(false);
    };

    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> context;
    D3D_FEATURE_LEVEL featureLevel = D3D_FEATURE_LEVEL_11_0;

    UINT createFlags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
    HRESULT hr = D3D11CreateDevice(
        nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr,
        createFlags | D3D11_CREATE_DEVICE_DEBUG, nullptr, 0, D3D11_SDK_VERSION,
        device.GetAddressOf(), &featureLevel, context.GetAddressOf());

    if (FAILED(hr)) {
        // Debug layer not installed on the box: retry without it.
        hr = D3D11CreateDevice(
            nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, createFlags, nullptr, 0,
            D3D11_SDK_VERSION, device.GetAddressOf(), &featureLevel,
            context.GetAddressOf());
    }
    if (FAILED(hr)) {
        hr = D3D11CreateDevice(
            nullptr, D3D_DRIVER_TYPE_WARP, nullptr, createFlags, nullptr, 0,
            D3D11_SDK_VERSION, device.GetAddressOf(), &featureLevel,
            context.GetAddressOf());
    }
    if (FAILED(hr)) {
        fail(QStringLiteral("D3D11CreateDevice"), hr);
        return;
    }

    ComPtr<IDXGIDevice> dxgiDevice;
    ComPtr<IDXGIAdapter> dxgiAdapter;
    DXGI_ADAPTER_DESC adapterDesc{};
    QString adapterName = QStringLiteral("unknown");
    if (SUCCEEDED(device->QueryInterface(IID_PPV_ARGS(dxgiDevice.GetAddressOf()))) &&
        SUCCEEDED(dxgiDevice->GetAdapter(dxgiAdapter.GetAddressOf())) &&
        SUCCEEDED(dxgiAdapter->GetDesc(&adapterDesc))) {
        adapterName = QString::fromWCharArray(adapterDesc.Description).trimmed();
    }

    ComPtr<IDXGIFactory2> factory;
    hr = CreateDXGIFactory2(0, IID_PPV_ARGS(factory.GetAddressOf()));
    if (FAILED(hr)) {
        fail(QStringLiteral("CreateDXGIFactory2"), hr);
        return;
    }

    const int initialWidth = m_pendingWidth.load();
    const int initialHeight = m_pendingHeight.load();

    DXGI_SWAP_CHAIN_DESC1 desc{};
    desc.Width = static_cast<UINT>(initialWidth);
    desc.Height = static_cast<UINT>(initialHeight);
    desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    desc.SampleDesc.Count = 1;
    desc.SampleDesc.Quality = 0;
    desc.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    desc.BufferCount = 2;
    desc.Scaling = DXGI_SCALING_STRETCH;
    desc.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
    desc.AlphaMode = DXGI_ALPHA_MODE_IGNORE;
    desc.Flags = 0;

    ComPtr<IDXGISwapChain1> swapChain;
    hr = factory->CreateSwapChainForHwnd(
        device.Get(), m_hwnd, &desc, nullptr, nullptr, swapChain.GetAddressOf());

    QString swapEffectText = QStringLiteral("FLIP_DISCARD");
    if (FAILED(hr)) {
        // Keep the shell usable if this driver / OS refuses flip model on a
        // child HWND, but make the fallback visible in the log.
        qWarning().noquote() << "[preview-d3d] FLIP_DISCARD on child HWND failed:"
                             << hresultText(hr) << "- retrying with DISCARD";
        DXGI_SWAP_CHAIN_DESC1 legacy = desc;
        legacy.BufferCount = 2;
        legacy.SwapEffect = DXGI_SWAP_EFFECT_DISCARD;
        legacy.Scaling = DXGI_SCALING_STRETCH;
        hr = factory->CreateSwapChainForHwnd(
            device.Get(), m_hwnd, &legacy, nullptr, nullptr, swapChain.GetAddressOf());
        swapEffectText = QStringLiteral("DISCARD (fallback)");
    }
    if (FAILED(hr)) {
        fail(QStringLiteral("CreateSwapChainForHwnd"), hr);
        return;
    }

    ComPtr<ID3D11Texture2D> backBuffer;
    ComPtr<ID3D11RenderTargetView> rtv;
    const auto createRtv = [&]() -> bool {
        rtv.Reset();
        backBuffer.Reset();
        HRESULT r = swapChain->GetBuffer(0, IID_PPV_ARGS(backBuffer.GetAddressOf()));
        if (FAILED(r)) {
            return false;
        }
        return SUCCEEDED(device->CreateRenderTargetView(
            backBuffer.Get(), nullptr, rtv.GetAddressOf()));
    };
    if (!createRtv()) {
        fail(QStringLiteral("CreateRenderTargetView"), E_FAIL);
        return;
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

    D3D11_VIEWPORT viewport{};
    viewport.Width = static_cast<float>(initialWidth);
    viewport.Height = static_cast<float>(initialHeight);
    viewport.MinDepth = 0.0f;
    viewport.MaxDepth = 1.0f;

    setInfo(QStringLiteral("%1 | FL %2 | BGRA8 initial %3x%4 | swapchain %5 | 2 buffers")
                .arg(adapterName, featureLevelText(featureLevel))
                .arg(initialWidth)
                .arg(initialHeight)
                .arg(swapEffectText));

    context->IASetInputLayout(nullptr);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    context->VSSetShader(vs.Get(), nullptr, 0);
    context->PSSetShader(ps.Get(), nullptr, 0);
    context->VSSetConstantBuffers(0, 1, constantBuffer.GetAddressOf());
    context->PSSetConstantBuffers(0, 1, constantBuffer.GetAddressOf());

    const auto shaderStart = std::chrono::steady_clock::now();
    auto nextFrame = shaderStart;
    auto fpsWindowStart = shaderStart;
    std::uint64_t fpsWindowFrames = 0;
    int currentWidth = initialWidth;
    int currentHeight = initialHeight;

    while (m_running.load()) {
        if (m_paused.load()) {
            std::this_thread::sleep_for(std::chrono::milliseconds(15));
            fpsWindowStart = std::chrono::steady_clock::now();
            fpsWindowFrames = 0;
            nextFrame = fpsWindowStart;
            continue;
        }

        const int wantWidth = m_pendingWidth.load();
        const int wantHeight = m_pendingHeight.load();
        if (wantWidth >= 2 && wantHeight >= 2 &&
            (wantWidth != currentWidth || wantHeight != currentHeight)) {
            context->OMSetRenderTargets(0, nullptr, nullptr);
            rtv.Reset();
            backBuffer.Reset();
            const HRESULT resizeHr =
                swapChain->ResizeBuffers(0, static_cast<UINT>(wantWidth),
                                         static_cast<UINT>(wantHeight),
                                         DXGI_FORMAT_UNKNOWN, 0);
            if (FAILED(resizeHr)) {
                qWarning() << "[preview-d3d] ResizeBuffers failed" << hresultText(resizeHr);
            } else if (createRtv()) {
                currentWidth = wantWidth;
                currentHeight = wantHeight;
                viewport.Width = static_cast<float>(currentWidth);
                viewport.Height = static_cast<float>(currentHeight);
                qInfo().noquote() << "[preview-d3d] ResizeBuffers ->" << currentWidth << "x"
                                  << currentHeight;
            } else {
                qWarning() << "[preview-d3d] CreateRenderTargetView after resize failed";
            }
        }

        const float seconds =
            std::chrono::duration<float>(std::chrono::steady_clock::now() - shaderStart)
                .count();

        FrameConstants constants;
        constants.time = seconds;
        constants.width = static_cast<float>(currentWidth);
        constants.height = static_cast<float>(currentHeight);

        D3D11_MAPPED_SUBRESOURCE mapped{};
        if (SUCCEEDED(context->Map(constantBuffer.Get(), 0, D3D11_MAP_WRITE_DISCARD,
                                   0, &mapped))) {
            std::memcpy(mapped.pData, &constants, sizeof(constants));
            context->Unmap(constantBuffer.Get(), 0);
        }

        const float clear[4] = {0.02f, 0.03f, 0.05f, 1.0f};
        context->ClearRenderTargetView(rtv.Get(), clear);
        context->OMSetRenderTargets(1, rtv.GetAddressOf(), nullptr);
        context->RSSetViewports(1, &viewport);
        context->Draw(3, 0);

        const HRESULT presentHr = swapChain->Present(1, 0);
        if (presentHr == DXGI_ERROR_DEVICE_REMOVED || presentHr == DXGI_ERROR_DEVICE_RESET) {
            setInfo(QStringLiteral("FAILED: device removed (%1)").arg(hresultText(presentHr)));
            break;
        }
        if (presentHr == DXGI_STATUS_OCCLUDED) {
            std::this_thread::sleep_for(std::chrono::milliseconds(50));
        }

        ++m_frames;
        ++fpsWindowFrames;

        const auto now = std::chrono::steady_clock::now();
        const double elapsed =
            std::chrono::duration<double>(now - fpsWindowStart).count();
        if (elapsed >= 1.0) {
            m_fps.store(static_cast<double>(fpsWindowFrames) / elapsed);
            fpsWindowStart = now;
            fpsWindowFrames = 0;
        }

        // Target ~60 presents/sec even on a higher-refresh display. Present(1)
        // already paces on a 60 Hz panel; the sleep only kicks in above that.
        nextFrame += std::chrono::microseconds(16667);
        const auto afterPresent = std::chrono::steady_clock::now();
        if (nextFrame > afterPresent) {
            std::this_thread::sleep_until(nextFrame);
        } else if (afterPresent - nextFrame > std::chrono::milliseconds(100)) {
            nextFrame = afterPresent;
        }
    }

    m_running.store(false);
    qInfo().noquote() << "[preview-d3d] render thread stopped after" << m_frames.load()
                      << "frames";

    // Release D3D objects here, on the render thread, before the UI thread is
    // allowed to destroy the child HWND (stop() joins this thread).
    context->ClearState();
    context->Flush();
    constantBuffer.Reset();
    ps.Reset();
    vs.Reset();
    rtv.Reset();
    backBuffer.Reset();
    swapChain.Reset();
    factory.Reset();
    dxgiAdapter.Reset();
    dxgiDevice.Reset();
    context.Reset();
    device.Reset();
}
