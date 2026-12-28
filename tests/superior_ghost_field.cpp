// WARP test (no GPU, safe while a game runs) for Superior Scaling's disocclusion field: the production compute blobs
// (superior/precompile/private_ghost_*) with the constants from Fields.h, dispatched in the order of
// superior/PrivateEffects.inl UpdateGhostHistory, on small scenes built here. Four depth texels per field texel.
// The motion gate is 2.5 pixels at 1080p and scales with the height; a mark for ground that is not behind its occluder
// opens above twice the gate.
//   a) a camera follows a box: the box stands still on screen and the ground flows towards the camera past it. The
//      ground coming out from under the box is as near as the box or nearer, so depth order alone does not show it was
//      uncovered. Nearly all of it must be marked, and no new mark may start on open ground away from the box. Run
//      with inverted and with normal depth at a fast step, and at 1920x1080 with the ground moving between two and four
//      gates at the box's contact line.
//   b) a box crossing a still wall, 5 and 20 pixels a frame: every uncovered wall texel is marked, and neither the
//      box's leading edge nor wall that was never covered starts a mark.
//   c) a still frame: nothing is marked.
//   d) one scene per safeguard of the "uncovered beside a followed object" rule, in which only that safeguard keeps a
//      mark from starting.
//   e) a box starting from rest, a known side effect of the rule, pinned to its count.
// "Starts a mark" is read from the state texture: the age field holds the full count only on the frame it was seeded.
//
//   vcvars64, then from the repo root:
//   cl /std:c++20 /EHsc /W4 /O2 /I. /IOptiScaler tests\superior_ghost_field.cpp
#define NOMINMAX
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_6.h>
#include <wrl/client.h>

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <functional>
#include <vector>

#include "../OptiScaler/shaders/dlssnr/superior/Fields.h"

namespace blobs
{
#include "../OptiScaler/shaders/dlssnr/superior/precompile/private_ghost_clear_Shader.h"
#include "../OptiScaler/shaders/dlssnr/superior/precompile/private_ghost_coarse_1_Shader.h"
#include "../OptiScaler/shaders/dlssnr/superior/precompile/private_ghost_coarse_2_Shader.h"
#include "../OptiScaler/shaders/dlssnr/superior/precompile/private_ghost_dilate_Shader.h"
#include "../OptiScaler/shaders/dlssnr/superior/precompile/private_ghost_reference_Shader.h"
} // namespace blobs

#pragma comment(lib, "d3d12.lib")
#pragma comment(lib, "dxgi.lib")

using Microsoft::WRL::ComPtr;
using Constants = DlssNr::Superior::DlssNrConstants;
namespace Fields = DlssNr::Superior::Fields;

static int g_fail = 0;
#define CHECK(c)                                                                                                       \
    do                                                                                                                 \
    {                                                                                                                  \
        if (!(c))                                                                                                      \
        {                                                                                                              \
            std::printf("FAIL line %d: %s\n", __LINE__, #c);                                                           \
            ++g_fail;                                                                                                  \
        }                                                                                                              \
    } while (0)
#define OK(hr)                                                                                                         \
    do                                                                                                                 \
    {                                                                                                                  \
        if (FAILED(hr))                                                                                                \
        {                                                                                                              \
            std::printf("FAIL line %d: %s\n", __LINE__, #hr);                                                          \
            std::exit(1);                                                                                              \
        }                                                                                                              \
    } while (0)

namespace
{
int W = 640, H = 360, QW = 160, QH = 90; // set per scene by Size()
void Size(int w, int h)
{
    W = w;
    H = h;
    QW = w / 4;
    QH = h / 4;
}
// Longer than the host test runner's per-test limit, so that limit is the only one a loaded machine can hit.
constexpr DWORD kWaitMs = 600000;
constexpr unsigned kFullAge = 18; // Fields::SetPrivateGhost's frame count
constexpr UINT kSrv = 7, kUav = 2, kTable = kSrv + kUav + 1, kSlots = 8;
constexpr auto Uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
constexpr auto Srv = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;

struct Texture
{
    ComPtr<ID3D12Resource> r;
    D3D12_RESOURCE_STATES state = Uav;
};

struct Gpu
{
    ComPtr<ID3D12Device> device;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> cmd;
    ComPtr<ID3D12Fence> fence;
    ComPtr<ID3D12InfoQueue> info;
    ComPtr<ID3D12RootSignature> root;
    ComPtr<ID3D12DescriptorHeap> heap;
    ComPtr<ID3D12Resource> cb;
    ComPtr<ID3D12PipelineState> clear, scatter, age, reference, dilate;
    unsigned char* cbData = nullptr;
    HANDLE event = nullptr;
    UINT64 serial = 0;
    UINT stride = 0, slot = 0;

    void Init()
    {
        ComPtr<ID3D12Debug> debug;
        if (SUCCEEDED(D3D12GetDebugInterface(IID_PPV_ARGS(&debug))))
            debug->EnableDebugLayer();
        ComPtr<IDXGIFactory4> factory;
        ComPtr<IDXGIAdapter> warp;
        OK(CreateDXGIFactory1(IID_PPV_ARGS(&factory)));
        OK(factory->EnumWarpAdapter(IID_PPV_ARGS(&warp)));
        OK(D3D12CreateDevice(warp.Get(), D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device)));
        device.As(&info);
        D3D12_COMMAND_QUEUE_DESC q {};
        OK(device->CreateCommandQueue(&q, IID_PPV_ARGS(&queue)));
        OK(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, IID_PPV_ARGS(&allocator)));
        OK(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator.Get(), nullptr, IID_PPV_ARGS(&cmd)));
        OK(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)));
        event = CreateEventW(nullptr, FALSE, FALSE, nullptr);

        // As DlssNr_Dx12's table for these passes: seven SRVs, the UAVs, one constant buffer, a linear clamp sampler.
        D3D12_DESCRIPTOR_RANGE ranges[3] {};
        ranges[0] = { D3D12_DESCRIPTOR_RANGE_TYPE_SRV, kSrv, 0, 0, 0 };
        ranges[1] = { D3D12_DESCRIPTOR_RANGE_TYPE_UAV, kUav, 0, 0, kSrv };
        ranges[2] = { D3D12_DESCRIPTOR_RANGE_TYPE_CBV, 1, 0, 0, kSrv + kUav };
        D3D12_ROOT_PARAMETER param {};
        param.ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        param.DescriptorTable = { 3, ranges };
        D3D12_STATIC_SAMPLER_DESC sampler {};
        sampler.Filter = D3D12_FILTER_MIN_MAG_MIP_LINEAR;
        sampler.AddressU = sampler.AddressV = sampler.AddressW = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
        sampler.MaxLOD = D3D12_FLOAT32_MAX;
        D3D12_ROOT_SIGNATURE_DESC rs { 1, &param, 1, &sampler, D3D12_ROOT_SIGNATURE_FLAG_NONE };
        ComPtr<ID3DBlob> blob, error;
        OK(D3D12SerializeRootSignature(&rs, D3D_ROOT_SIGNATURE_VERSION_1, &blob, &error));
        OK(device->CreateRootSignature(0, blob->GetBufferPointer(), blob->GetBufferSize(), IID_PPV_ARGS(&root)));

        D3D12_DESCRIPTOR_HEAP_DESC hd { D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, kSlots * kTable,
                                        D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, 0 };
        OK(device->CreateDescriptorHeap(&hd, IID_PPV_ARGS(&heap)));
        stride = device->GetDescriptorHandleIncrementSize(hd.Type);
        cb = Buffer(kSlots * 256, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
        OK(cb->Map(0, nullptr, reinterpret_cast<void**>(&cbData)));

        auto make = [&](ComPtr<ID3D12PipelineState>& pso, const void* data, size_t bytes)
        {
            D3D12_COMPUTE_PIPELINE_STATE_DESC d {};
            d.pRootSignature = root.Get();
            d.CS = { data, bytes };
            OK(device->CreateComputePipelineState(&d, IID_PPV_ARGS(&pso)));
        };
        make(clear, blobs::private_ghost_clear_cso, sizeof(blobs::private_ghost_clear_cso));
        make(scatter, blobs::private_ghost_coarse_1_cso, sizeof(blobs::private_ghost_coarse_1_cso));
        make(age, blobs::private_ghost_coarse_2_cso, sizeof(blobs::private_ghost_coarse_2_cso));
        make(reference, blobs::private_ghost_reference_cso, sizeof(blobs::private_ghost_reference_cso));
        make(dilate, blobs::private_ghost_dilate_cso, sizeof(blobs::private_ghost_dilate_cso));
    }

    ComPtr<ID3D12Resource> Buffer(UINT64 bytes, D3D12_HEAP_TYPE type, D3D12_RESOURCE_STATES state)
    {
        D3D12_HEAP_PROPERTIES heapProps { type };
        D3D12_RESOURCE_DESC d {};
        d.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        d.Width = bytes;
        d.Height = d.DepthOrArraySize = d.MipLevels = 1;
        d.SampleDesc.Count = 1;
        d.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        ComPtr<ID3D12Resource> r;
        OK(device->CreateCommittedResource(&heapProps, D3D12_HEAP_FLAG_NONE, &d, state, nullptr, IID_PPV_ARGS(&r)));
        return r;
    }

    Texture Make(DXGI_FORMAT format, int w, int h)
    {
        D3D12_HEAP_PROPERTIES heapProps { D3D12_HEAP_TYPE_DEFAULT };
        D3D12_RESOURCE_DESC d {};
        d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
        d.Width = UINT64(w);
        d.Height = UINT(h);
        d.DepthOrArraySize = d.MipLevels = 1;
        d.Format = format;
        d.SampleDesc.Count = 1;
        d.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        Texture t;
        OK(device->CreateCommittedResource(&heapProps, D3D12_HEAP_FLAG_NONE, &d, Uav, nullptr, IID_PPV_ARGS(&t.r)));
        return t;
    }

    void To(Texture& t, D3D12_RESOURCE_STATES next)
    {
        if (t.state == next)
            return;
        D3D12_RESOURCE_BARRIER b {};
        b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        b.Transition = { t.r.Get(), D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, t.state, next };
        cmd->ResourceBarrier(1, &b);
        t.state = next;
    }

    void Submit()
    {
        OK(cmd->Close());
        ID3D12CommandList* lists[] { cmd.Get() };
        queue->ExecuteCommandLists(1, lists);
        OK(queue->Signal(fence.Get(), ++serial));
        OK(fence->SetEventOnCompletion(serial, event));
        if (WaitForSingleObject(event, kWaitMs) != WAIT_OBJECT_0)
        {
            std::printf("WARP timeout: the GPU fence did not signal within %lu s\n", kWaitMs / 1000);
            std::exit(2);
        }
        OK(allocator->Reset());
        OK(cmd->Reset(allocator.Get(), nullptr));
        slot = 0;
    }

    // The returned buffer must live until Submit.
    ComPtr<ID3D12Resource> Upload(Texture& t, const void* data, size_t bytesPerPixel)
    {
        const auto desc = t.r->GetDesc();
        D3D12_PLACED_SUBRESOURCE_FOOTPRINT fp {};
        UINT64 bytes = 0;
        device->GetCopyableFootprints(&desc, 0, 1, 0, &fp, nullptr, nullptr, &bytes);
        auto up = Buffer(bytes, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
        const size_t row = size_t(desc.Width) * bytesPerPixel;
        unsigned char* p = nullptr;
        OK(up->Map(0, nullptr, reinterpret_cast<void**>(&p)));
        for (UINT y = 0; y < desc.Height; ++y)
            std::memcpy(p + y * fp.Footprint.RowPitch, static_cast<const unsigned char*>(data) + y * row, row);
        up->Unmap(0, nullptr);
        To(t, D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_TEXTURE_COPY_LOCATION dst {}, src {};
        dst.pResource = t.r.Get();
        dst.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        src.pResource = up.Get();
        src.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        src.PlacedFootprint = fp;
        cmd->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
        To(t, Srv);
        return up;
    }

    std::vector<unsigned char> Read(Texture& t, size_t bytesPerPixel)
    {
        const auto desc = t.r->GetDesc();
        D3D12_PLACED_SUBRESOURCE_FOOTPRINT fp {};
        UINT64 bytes = 0;
        device->GetCopyableFootprints(&desc, 0, 1, 0, &fp, nullptr, nullptr, &bytes);
        auto back = Buffer(bytes, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);
        const auto before = t.state;
        To(t, D3D12_RESOURCE_STATE_COPY_SOURCE);
        D3D12_TEXTURE_COPY_LOCATION dst {}, src {};
        src.pResource = t.r.Get();
        src.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        dst.pResource = back.Get();
        dst.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        dst.PlacedFootprint = fp;
        cmd->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
        To(t, before);
        Submit();
        const size_t row = size_t(desc.Width) * bytesPerPixel;
        std::vector<unsigned char> out(row * desc.Height);
        unsigned char* p = nullptr;
        OK(back->Map(0, nullptr, reinterpret_cast<void**>(&p)));
        for (UINT y = 0; y < desc.Height; ++y)
            std::memcpy(out.data() + y * row, p + y * fp.Footprint.RowPitch, row);
        back->Unmap(0, nullptr);
        return out;
    }

    // One pass. An absent SRV gets the first one and an absent second output the first, as the host binds them.
    void Pass(ID3D12PipelineState* pso, const Constants& c, std::vector<Texture*> in, Texture& out, Texture* keep)
    {
        for (Texture* t : in)
            To(*t, Srv);
        To(out, Uav);
        if (keep)
            To(*keep, Uav);
        auto cpu = heap->GetCPUDescriptorHandleForHeapStart();
        cpu.ptr += SIZE_T(slot) * kTable * stride;
        auto at = [&](UINT i)
        {
            auto h = cpu;
            h.ptr += SIZE_T(i) * stride;
            return h;
        };
        for (UINT i = 0; i < kSrv; ++i)
        {
            auto* r = (i < in.size() ? in[i] : in[0])->r.Get();
            D3D12_SHADER_RESOURCE_VIEW_DESC v {};
            v.Format = r->GetDesc().Format;
            v.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2D;
            v.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
            v.Texture2D.MipLevels = 1;
            device->CreateShaderResourceView(r, &v, at(i));
        }
        device->CreateUnorderedAccessView(out.r.Get(), nullptr, nullptr, at(kSrv));
        device->CreateUnorderedAccessView(keep ? keep->r.Get() : out.r.Get(), nullptr, nullptr, at(kSrv + 1));
        std::memcpy(cbData + slot * 256, &c, 256);
        D3D12_CONSTANT_BUFFER_VIEW_DESC view { cb->GetGPUVirtualAddress() + slot * 256, 256 };
        device->CreateConstantBufferView(&view, at(kSrv + kUav));
        ID3D12DescriptorHeap* heaps[] { heap.Get() };
        cmd->SetDescriptorHeaps(1, heaps);
        cmd->SetComputeRootSignature(root.Get());
        cmd->SetPipelineState(pso);
        auto gpu = heap->GetGPUDescriptorHandleForHeapStart();
        gpu.ptr += UINT64(slot) * kTable * stride;
        cmd->SetComputeRootDescriptorTable(0, gpu);
        cmd->Dispatch((c.Width + 7) / 8, (c.Height + 7) / 8, 1);
        D3D12_RESOURCE_BARRIER uav {};
        uav.Type = D3D12_RESOURCE_BARRIER_TYPE_UAV;
        cmd->ResourceBarrier(1, &uav);
        ++slot;
    }

    int Errors()
    {
        if (!info)
            return 0;
        int errors = 0;
        for (UINT64 i = 0; i < info->GetNumStoredMessages(); ++i)
        {
            SIZE_T size = 0;
            info->GetMessage(i, nullptr, &size);
            std::vector<char> buf(size);
            auto* m = reinterpret_cast<D3D12_MESSAGE*>(buf.data());
            info->GetMessage(i, m, &size);
            if (m->Severity <= D3D12_MESSAGE_SEVERITY_ERROR && errors++ < 5)
                std::printf("D3D12 %s\n", m->pDescription);
        }
        info->ClearStoredMessages();
        return errors;
    }
};

struct Pixel
{
    float inverseDepth = 0; // near / distance; 0 is sky
    float mx = 0, my = 0;   // to the previous position, in pixels
    bool box = false;
};
using Scene = std::function<Pixel(int frame, int x, int y)>;

struct Result
{
    std::vector<unsigned> age; // per field texel, last frame
    std::vector<float> field;  // dilated mask
};

// UpdateGhostHistory, one frame after another, with a constant edit so the reference history is valid everywhere.
Result Run(Gpu& g, const Scene& scene, int frames, bool inverted)
{
    auto depth = g.Make(DXGI_FORMAT_R32_FLOAT, W, H);
    auto motion = g.Make(DXGI_FORMAT_R32G32_FLOAT, W, H);
    auto proxy = g.Make(DXGI_FORMAT_R32G32B32A32_FLOAT, W, H);
    auto answer = g.Make(DXGI_FORMAT_R32G32B32A32_FLOAT, W, H);
    auto reconstructed = g.Make(DXGI_FORMAT_R32_UINT, QW, QH);
    auto field = g.Make(DXGI_FORMAT_R16_FLOAT, QW, QH);
    auto expanded = g.Make(DXGI_FORMAT_R16G16B16A16_FLOAT, QW, QH);
    Texture state[2], raw[2], reference[2];
    for (int i = 0; i < 2; ++i)
    {
        state[i] = g.Make(DXGI_FORMAT_R32G32_UINT, QW, QH);
        raw[i] = g.Make(DXGI_FORMAT_R16G16B16A16_FLOAT, QW, QH);
        reference[i] = g.Make(DXGI_FORMAT_R16G16B16A16_FLOAT, QW, QH);
    }
    std::vector<float> colour(size_t(W) * H * 4, .2f), graded(size_t(W) * H * 4, .6f);
    auto up1 = g.Upload(proxy, colour.data(), 16);
    auto up2 = g.Upload(answer, graded.data(), 16);
    g.Submit();

    int index = 0;
    for (int frame = 0; frame < frames; ++frame)
    {
        std::vector<float> z(size_t(W) * H), mv(size_t(W) * H * 2);
        for (int y = 0; y < H; ++y)
            for (int x = 0; x < W; ++x)
            {
                const Pixel px = scene(frame, x, y);
                const size_t i = size_t(y) * W + x;
                z[i] = inverted ? px.inverseDepth : 1.f - px.inverseDepth;
                mv[i * 2] = px.mx;
                mv[i * 2 + 1] = px.my;
            }
        auto upZ = g.Upload(depth, z.data(), 4);
        auto upMv = g.Upload(motion, mv.data(), 8);
        const bool previous = frame > 0;
        const int next = previous ? index ^ 1 : 0;
        Texture& old = state[previous ? index : 1];
        Constants c {};
        Fields::SetPrivateGhost(c, W, H, inverted, previous, 0.f);
        if (previous)
        {
            c.Mode = DlssNr::Superior::DlssNrMode_PrivateGhostClear;
            g.Pass(g.clear.Get(), c, { &depth }, reconstructed, nullptr);
        }
        c.Mode = DlssNr::Superior::DlssNrMode_PrivateGhostScatter;
        g.Pass(g.scatter.Get(), c, { &depth, &motion, &old }, reconstructed, &state[next]);
        c.Mode = DlssNr::Superior::DlssNrMode_PrivateGhostAge;
        g.Pass(g.age.Get(), c, { &depth, &motion, &old, &reconstructed }, field, &state[next]);
        c.Mode = DlssNr::Superior::DlssNrMode_PrivateGhostReference;
        g.Pass(g.reference.Get(), c,
               { &state[next], previous ? &raw[index] : &proxy, previous ? &reference[index] : &proxy, &proxy, &answer,
                 &field },
               raw[next], &reference[next]);
        c.Mode = DlssNr::Superior::DlssNrMode_PrivateGhostDilate;
        g.Pass(g.dilate.Get(), c, { &state[next], &reference[next] }, field, &expanded);
        g.Submit();
        index = next;
    }

    Result r;
    const auto bits = g.Read(state[index], 8);
    r.age.resize(size_t(QW) * QH);
    for (size_t i = 0; i < r.age.size(); ++i)
    {
        uint32_t x;
        std::memcpy(&x, bits.data() + i * 8, 4);
        r.age[i] = x & 127u;
    }
    const auto half = g.Read(field, 2);
    r.field.resize(r.age.size());
    for (size_t i = 0; i < r.age.size(); ++i)
    {
        uint16_t v;
        std::memcpy(&v, half.data() + i * 2, 2);
        r.field[i] = v ? 1.f : 0.f; // marked or not
    }
    CHECK(g.Errors() == 0);
    return r;
}

// True when the predicate holds for all 16 pixels of the field texel.
bool All(int qx, int qy, const std::function<bool(int, int)>& pred)
{
    for (int y = 0; y < 4; ++y)
        for (int x = 0; x < 4; ++x)
            if (!pred(qx * 4 + x, qy * 4 + y))
                return false;
    return true;
}

// a) Camera 1.5 m high, a box 5 m ahead that keeps pace with the camera, `step` metres of road per frame. The box's body
// ends above the road and two wheels reach down to it, so road also shows underneath. Sizes are for 640x360 times the
// scale.
struct Follow
{
    static constexpr float kCamera = 1.5f, kBox = 5, kNear = .1f;
    float focal, step;
    int horizon, bottom, left, right, height, clearance, wheel;

    Follow(int scale, float roadStep)
        : focal(512.f * scale), step(roadStep), horizon(120 * scale),
          bottom(horizon + int(focal * kCamera / kBox)), left(240 * scale), right(400 * scale), height(110 * scale),
          clearance(24 * scale), wheel(40 * scale)
    {
    }

    bool InBox(int x, int y) const
    {
        const bool body = x >= left && x < right && y >= bottom - height && y < bottom - clearance;
        const bool wheels = y >= bottom - clearance && y < bottom &&
                            ((x >= left && x < left + wheel) || (x >= right - wheel && x < right));
        return body || wheels;
    }

    Pixel At(int x, int y) const
    {
        Pixel p;
        if (InBox(x, y))
        {
            p.inverseDepth = kNear / kBox;
            p.box = true;
            return p;
        }
        if (y <= horizon)
            return p; // sky
        const float below = y + .5f - horizon, distance = focal * kCamera / below;
        p.inverseDepth = kNear / distance;
        const float scale = distance / (distance + step);
        p.mx = (x + .5f - W / 2) * (scale - 1);
        p.my = below * (scale - 1);
        return p;
    }

    // Road now, and the box a frame ago at the place it came from.
    bool Uncovered(int x, int y) const
    {
        const Pixel p = At(x, y);
        if (p.box || p.inverseDepth <= 0)
            return false;
        return InBox(int(std::floor(x + .5f + p.mx)), int(std::floor(y + .5f + p.my)));
    }
};

// minTruth: the scene must really hold uncovered ground. maxMarkedFar: carried marks on open ground, which flow down
// the road with it for the mark's lifetime; a bound on how much wider the field may get.
void FollowingCamera(Gpu& g, const Follow& scene, const char* name, bool inverted, int minTruth, int maxMarkedFar)
{
    const Result r = Run(g, [&](int, int x, int y) { return scene.At(x, y); }, 6, inverted);
    int truth = 0, marked = 0, seededFar = 0, markedFar = 0;
    for (int qy = 0; qy < QH; ++qy)
        for (int qx = 0; qx < QW; ++qx)
        {
            const size_t i = size_t(qy) * QW + qx;
            if (All(qx, qy, [&](int x, int y) { return scene.Uncovered(x, y); }))
            {
                ++truth;
                marked += r.field[i] > 0;
            }
            const int x = qx * 4 + 2, y = qy * 4 + 2, reach = W / 10;
            const int dx = std::max({ scene.left - x, x - scene.right, 0 }),
                      dy = std::max({ scene.bottom - scene.height - y, y - scene.bottom, 0 });
            if (std::max(dx, dy) > reach)
            {
                seededFar += r.age[i] == kFullAge;
                markedFar += r.field[i] > 0;
            }
        }
    const float recall = truth ? float(marked) / truth : 0.f;
    std::printf("a) following camera, %s, %s depth: uncovered %d, recall %.3f; open ground: seeded %d, marked %d\n",
                name, inverted ? "inverted" : "normal", truth, recall, seededFar, markedFar);
    CHECK(truth >= minTruth);
    CHECK(recall >= .97f);
    CHECK(seededFar == 0);
    CHECK(markedFar <= maxMarkedFar);
}

// b) A box 5 m away moving right over a wall 10 m away.
void Crossing(Gpu& g, int speed, bool inverted)
{
    constexpr int kFrames = 6, kStart = 160, kWidth = 128, kTop = 100, kBottom = 260;
    auto inBox = [=](int frame, int x, int y)
    { return x >= kStart + frame * speed && x < kStart + frame * speed + kWidth && y >= kTop && y < kBottom; };
    const Scene scene = [=](int frame, int x, int y)
    {
        Pixel p;
        p.box = inBox(frame, x, y);
        p.inverseDepth = p.box ? .02f : .01f;
        p.mx = p.box ? float(-speed) : 0.f;
        return p;
    };
    const Result r = Run(g, scene, kFrames, inverted);
    int truth = 0, marked = 0, seededNever = 0, seededInside = 0;
    for (int qy = 0; qy < QH; ++qy)
        for (int qx = 0; qx < QW; ++qx)
        {
            const size_t i = size_t(qy) * QW + qx;
            if (All(qx, qy, [&](int x, int y) { return inBox(kFrames - 2, x, y) && !inBox(kFrames - 1, x, y); }))
            {
                ++truth;
                marked += r.field[i] > 0;
            }
            const bool never = All(qx, qy,
                                   [&](int x, int y)
                                   {
                                       for (int f = 0; f < kFrames; ++f)
                                           if (inBox(f, x, y))
                                               return false;
                                       return true;
                                   });
            seededNever += never && r.age[i] == kFullAge;
            seededInside += All(qx, qy, [&](int x, int y) { return inBox(kFrames - 1, x, y); }) && r.age[i] == kFullAge;
        }
    std::printf("b) crossing %d px, %s depth: uncovered %d, marked %d; seeded on never-covered wall %d, on the box %d\n",
                speed, inverted ? "inverted" : "normal", truth, marked, seededNever, seededInside);
    CHECK(truth > 0);
    CHECK(marked == truth);
    CHECK(seededNever == 0);
    CHECK(seededInside == 0);
}

// c) The same picture twice over: a box, a wall, no motion.
void Still(Gpu& g, bool inverted)
{
    const Scene scene = [](int, int x, int y)
    {
        Pixel p;
        p.inverseDepth = (x >= 240 && x < 400 && y >= 100 && y < 260) ? .02f : .01f;
        return p;
    };
    const Result r = Run(g, scene, 6, inverted);
    int marked = 0;
    for (float f : r.field)
        marked += f > 0;
    std::printf("c) still, %s depth: marked %d\n", inverted ? "inverted" : "normal", marked);
    CHECK(marked == 0);
}
// Field texels whose mark started on the last frame, among those inside the predicate.
int Seeds(const Result& r, const std::function<bool(int, int)>& where)
{
    int n = 0;
    for (int qy = 0; qy < QH; ++qy)
        for (int qx = 0; qx < QW; ++qx)
            n += r.age[size_t(qy) * QW + qx] == kFullAge && All(qx, qy, where);
    return n;
}
const auto kAnywhere = [](int, int) { return true; };

// d) Motion unchanged: a flat moving surface with 8 px stripes of 3 % more depth, moving 8 and 24 px in turn. What the
// previous position held is at the same depth where its old motion would take it, and the stripes break the span in
// between; only its motion, which is not the old one any more, keeps the surface from reading as uncovered.
void UnevenSteps(Gpu& g)
{
    constexpr int kFrames = 7;
    const Scene scene = [](int frame, int x, int y)
    {
        Pixel p;
        // The content's offset on this frame: the motion says where each pixel was on the previous one.
        int offset = 0;
        for (int f = 1; f <= frame; ++f)
            offset += (f & 1) ? 8 : 24;
        p.inverseDepth = (((x + offset + 4096) / 8) & 1) ? .0103f : .01f;
        p.mx = (frame & 1) ? 8.f : 24.f;
        (void) y;
        return p;
    };
    const Result r = Run(g, scene, kFrames, true);
    const int seeds = Seeds(r, [](int x, int) { return x < W - 64; });
    std::printf("d) uneven steps over depth stripes: seeded %d\n", seeds);
    CHECK(seeds == 0);
}

// d) Depth unchanged: a box at rest jumps 20 px, the wall behind it 10 % farther. The box's own pixels look back at
// where the box was, now wall standing still as the box did; only the wall's depth says it is something else. And e)
// the same jump with the wall 2.5 % behind, inside the depth tolerance: the box's trailing strip does start marks. That
// is accepted: it happens on the one frame an object starts from rest, and a tighter depth test loses the objects that
// animate at half the frame rate.
void StartFromRest(Gpu& g, float wall, int expectedOnBox)
{
    constexpr int kFrames = 6, kStart = 200, kWidth = 200, kTop = 100, kBottom = 260, kJump = 20;
    auto inBox = [=](int frame, int x, int y)
    {
        const int left = kStart + (frame == kFrames - 1 ? kJump : 0);
        return x >= left && x < left + kWidth && y >= kTop && y < kBottom;
    };
    const Scene scene = [=](int frame, int x, int y)
    {
        Pixel p;
        p.box = inBox(frame, x, y);
        p.inverseDepth = p.box ? .02f : wall;
        p.mx = p.box && frame == kFrames - 1 ? float(-kJump) : 0.f;
        return p;
    };
    const Result r = Run(g, scene, kFrames, true);
    const int onBox = Seeds(r, [&](int x, int y) { return inBox(kFrames - 1, x, y); });
    std::printf("e) start from rest, wall %.1f %% behind: seeded on the box %d\n", (.02f - wall) / .02f * 100, onBox);
    CHECK(onBox == expectedOnBox);
}

// d) Smooth span: a flat still wall whose vectors turn noisy, 1.75 px on every fourth column beside 0.5 px (the gate is
// 0.83 px here). What was at the previous position is still there and the noisy pixel moves unlike it, but the span
// between the two is one smooth surface.
// d) Unreadable span: 3.2 px on those columns, which the span test alone would call uncovered, with no valid depth at the
// middle of the span. The control, the same vectors with valid depth, does start marks.
// d) Middle depth: the noisy but smooth vectors again, with a 3 % farther column at the middle of the span: a depth
// step between the two places, so they are not one surface and marks do start.
enum class Middle
{
    Flat,
    NoDepth,
    Step
};
void NoisyWall(Gpu& g, float noise, float rest, Middle middle, bool expectSeeds)
{
    constexpr int kFrames = 6;
    const Scene scene = [=](int frame, int x, int y)
    {
        Pixel p;
        p.inverseDepth = .01f;
        (void) y;
        if (frame != kFrames - 1)
            return p;
        p.mx = x % 4 == 0 ? noise : rest;
        if (middle == Middle::NoDepth && x % 4 == 2)
            p.inverseDepth = 2.f; // outside 0..1: no depth
        if (middle == Middle::Step && x % 4 == 1)
            p.inverseDepth = .0097f;
        return p;
    };
    const Result r = Run(g, scene, kFrames, true);
    const int seeds = Seeds(r, [](int x, int) { return x < W - 16; });
    const char* what = middle == Middle::NoDepth ? ", no depth at the middle of the span"
                       : middle == Middle::Step  ? ", a depth step at the middle of the span"
                                                 : "";
    std::printf("d) noisy vectors %.2f / %.2f px on a flat wall%s: seeded %d\n", noise, rest, what, seeds);
    CHECK(expectSeeds ? seeds > 1000 : seeds == 0);
}

// d) The gate: a box 3 % in front of a still wall moving 4 px a frame at 1920x1080, under twice the 2.5 px gate, where
// depth order reads the wall as the same surface. No mark starts.
void BelowTheGate(Gpu& g)
{
    Size(1920, 1080);
    constexpr int kFrames = 6, kStart = 400, kWidth = 400, kTop = 200, kBottom = 600, kSpeed = 4;
    const Scene scene = [](int frame, int x, int y)
    {
        Pixel p;
        p.box = x >= kStart + frame * kSpeed && x < kStart + frame * kSpeed + kWidth && y >= kTop && y < kBottom;
        p.inverseDepth = p.box ? .02f : .0194f;
        p.mx = p.box ? float(-kSpeed) : 0.f;
        return p;
    };
    const Result r = Run(g, scene, kFrames, true);
    const int seeds = Seeds(r, kAnywhere);
    std::printf("d) a box under twice the gate over a wall 3 %% behind: seeded %d\n", seeds);
    CHECK(seeds == 0);
    Size(640, 360);
}
} // namespace

int main()
{
    std::setvbuf(stdout, nullptr, _IONBF, 0); // a shader or driver crash must not swallow what was found
    const ULONGLONG start = GetTickCount64();
    Gpu g;
    g.Init();
    for (bool inverted : { true, false })
    {
        FollowingCamera(g, Follow(1, .55f), "fast", inverted, 100, 500);
        Crossing(g, 5, inverted);
        Crossing(g, 20, inverted);
        Still(g, inverted);
    }
    // 8.5 px at the contact line, between two and four times the 2.5 px gate.
    Size(1920, 1080);
    FollowingCamera(g, Follow(3, .094f), "slow", true, 100, 100);
    Size(640, 360);
    UnevenSteps(g);
    StartFromRest(g, .018f, 0);
    StartFromRest(g, .0195f, 200);
    NoisyWall(g, 1.75f, .5f, Middle::Flat, false);
    NoisyWall(g, 1.75f, .5f, Middle::Step, true);
    NoisyWall(g, 3.2f, 0.f, Middle::NoDepth, false);
    NoisyWall(g, 3.2f, 0.f, Middle::Flat, true);
    BelowTheGate(g);
    std::printf("%.1f s\n", (GetTickCount64() - start) / 1000.0);
    std::printf(g_fail ? "%d check(s) failed\n" : "superior ghost field: all passed\n", g_fail);
    return g_fail ? 1 : 0;
}
