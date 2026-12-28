// Opt-in NVIDIA hardware probe: which render preset does a given nvngx_dlss.dll really run when Superior Scaling hints
// D, E or K? NGX accepts a preset it does not have and runs another, so only the DLSS's own NGX log tells the truth.
// The table in DlssNr_SuperiorScaling.h (PresetAvailable) comes from this, and after the three hints it checks that
// table against the DLSS: what RunnablePreset asks for must be what RunningPreset says the DLSS's log reports.
//
//   dlss_presets <installed _nvngx.dll> <folder holding your own nvngx_dlss.dll> <log folder>
//
// Reads the DLSS in place: nothing is copied, downloaded or injected into a game. ngx.log and whatever NGX writes go
// into the log folder. Exit code: 0 the rule agrees, 2 it differs, 3 not measured (no DLSS version, a failed creation
// or no model line in the log), 1 the probe could not run (more than one DLSS SR loaded included).
//   cl /std:c++20 /EHsc /O2 /I external/nvngx_dlss_sdk tools/dlss_presets/dlss_presets.cpp d3d12.lib dxgi.lib
#define NOMINMAX
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <psapi.h>
#include <wrl/client.h>
#include <nvsdk_ngx.h>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <stdexcept>
#include <string>
#include "../../OptiScaler/dlssnr/DlssNr_SuperiorScaling.h"
namespace Sup = DlssNr::SuperiorScaling;
using Microsoft::WRL::ComPtr;

static void expect(bool ok, const char* why)
{
    if (!ok)
        throw std::runtime_error(why);
}
template <class T> static T proc(HMODULE m, const char* name)
{
    auto p = GetProcAddress(m, name);
    expect(p != nullptr, name);
    return reinterpret_cast<T>(p);
}

// The preset letter the DLSS's last DLAA line named (0: it wrote none).
static char g_reported = 0;
static std::filesystem::path g_logFolder;

// The lines that say which snippet was loaded and which preset runs; everything goes to ngx.log.
static void NVSDK_CONV NgxLog(const char* message, NVSDK_NGX_Logging_Level, NVSDK_NGX_Feature)
{
    static FILE* log = nullptr;
    if (!log)
        _wfopen_s(&log, (g_logFolder / L"ngx.log").c_str(), L"w");
    if (log)
    {
        std::fputs(message, log);
        std::fflush(log);
    }
    const char* named = std::strstr(message, "Preset ");
    if (std::strstr(message, "NgxDltss") && std::strstr(message, "(DLAA)"))
        while (named)
        {
            g_reported = named[7];
            named = std::strstr(named + 7, "Preset ");
        }
    if ((std::strstr(message, "NgxDltss") && std::strstr(message, "(DLAA)")) ||
        std::strstr(message, "feature dlss snippet"))
        std::printf("  log: %s%s", message, std::strchr(message, '\n') ? "" : "\n");
}

// The version of the loaded DLSS SR, found as OptiScaler finds it. Two of them would leave it open which one the log's
// lines are from, so that fails the run.
static unsigned Loaded(const char* when)
{
    HMODULE modules[1024];
    DWORD needed = 0;
    expect(EnumProcessModules(GetCurrentProcess(), modules, sizeof(modules), &needed) != 0, "module list");
    expect(needed <= sizeof(modules), "too many modules");

    unsigned found = 0, count = 0;
    for (DWORD i = 0; i < needed / sizeof(HMODULE); ++i)
    {
        wchar_t path[1024] {};
        if (!GetModuleFileNameW(modules[i], path, 1024) || !Sup::IsDlssSrModulePath(path))
            continue;
        using Version = unsigned (*)();
        const auto version = reinterpret_cast<Version>(GetProcAddress(modules[i], "NVSDK_NGX_GetSnippetVersion"));
        found = version ? version() : 0u;
        ++count;
        std::printf("module %s: %ls, snippet version %s\n", when, path, Sup::DlssVersionText(found).c_str());
    }
    if (!count)
        std::printf("module %s: no DLSS SR loaded\n", when);
    expect(count <= 1, "more than one DLSS SR module is loaded");
    return found;
}

int wmain(int argc, wchar_t** argv)
try
{
    expect(argc == 4, "usage: dlss_presets <_nvngx.dll> <nvngx_dlss.dll folder> <log folder>");
    g_logFolder = argv[3];
    std::filesystem::create_directories(g_logFolder);
    std::setvbuf(stdout, nullptr, _IONBF, 0);
    HMODULE module = LoadLibraryW(argv[1]);
    expect(module != nullptr, "LoadLibrary _nvngx.dll");
    using Init = NVSDK_NGX_Result(NVSDK_CONV*)(unsigned long long, const wchar_t*, ID3D12Device*, NVSDK_NGX_Version,
                                               const NVSDK_NGX_FeatureCommonInfo*);
    const auto init = proc<Init>(module, "NVSDK_NGX_D3D12_Init_Ext");
    const auto allocate =
        proc<decltype(&NVSDK_NGX_D3D12_AllocateParameters)>(module, "NVSDK_NGX_D3D12_AllocateParameters");
    const auto destroy = proc<decltype(&NVSDK_NGX_D3D12_DestroyParameters)>(module, "NVSDK_NGX_D3D12_DestroyParameters");
    const auto create = proc<decltype(&NVSDK_NGX_D3D12_CreateFeature)>(module, "NVSDK_NGX_D3D12_CreateFeature");
    const auto release = proc<decltype(&NVSDK_NGX_D3D12_ReleaseFeature)>(module, "NVSDK_NGX_D3D12_ReleaseFeature");

    ComPtr<IDXGIFactory1> factory;
    expect(SUCCEEDED(CreateDXGIFactory1(IID_PPV_ARGS(&factory))), "DXGI factory");
    ComPtr<IDXGIAdapter1> adapter;
    ComPtr<ID3D12Device> device;
    for (UINT i = 0; factory->EnumAdapters1(i, &adapter) != DXGI_ERROR_NOT_FOUND; ++i)
    {
        DXGI_ADAPTER_DESC1 desc {};
        adapter->GetDesc1(&desc);
        if (desc.VendorId == 0x10de &&
            SUCCEEDED(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device))))
            break;
        adapter.Reset();
    }
    expect(device != nullptr, "no NVIDIA D3D12 adapter");

    const wchar_t* paths[] = { argv[2] };
    NVSDK_NGX_FeatureCommonInfo info {};
    info.PathListInfo.Path = paths;
    info.PathListInfo.Length = 1;
    info.LoggingInfo.LoggingCallback = NgxLog;
    info.LoggingInfo.MinimumLoggingLevel = NVSDK_NGX_LOGGING_LEVEL_VERBOSE;
    info.LoggingInfo.DisableOtherLoggingSinks = true;
    expect(init(0x24480451, g_logFolder.c_str(), device.Get(), NVSDK_NGX_Version_API, &info) == NVSDK_NGX_Result_Success, "NGX init");
    const unsigned dlss = Loaded("after NGX init");

    ComPtr<ID3D12CommandQueue> queue;
    D3D12_COMMAND_QUEUE_DESC q {};
    expect(SUCCEEDED(device->CreateCommandQueue(&q, IID_PPV_ARGS(&queue))), "queue");
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> commands;
    ComPtr<ID3D12Fence> fence;
    expect(SUCCEEDED(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, IID_PPV_ARGS(&allocator))), "alloc");
    expect(SUCCEEDED(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator.Get(), nullptr,
                                               IID_PPV_ARGS(&commands))),
           "list");
    expect(SUCCEEDED(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence))), "fence");
    const HANDLE event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    UINT64 serial = 0;

    // Superior's Residual DLAA creation at 1280x720 (Pipeline.inl SetCreationParameters) with this preset hinted.
    // True when the feature was created and the DLSS's log named a model for it
    const auto Hint = [&](unsigned value)
    {
        g_reported = 0;
        NVSDK_NGX_Parameter* p = nullptr;
        expect(allocate(&p) == NVSDK_NGX_Result_Success, "parameters");
        // Superior's Residual DLAA creation at 1280x720 (Pipeline.inl SetCreationParameters).
        p->Set(NVSDK_NGX_Parameter_Width, 1280u);
        p->Set(NVSDK_NGX_Parameter_Height, 720u);
        p->Set(NVSDK_NGX_Parameter_OutWidth, 1280u);
        p->Set(NVSDK_NGX_Parameter_OutHeight, 720u);
        p->Set(NVSDK_NGX_Parameter_CreationNodeMask, 1u);
        p->Set(NVSDK_NGX_Parameter_VisibilityNodeMask, 1u);
        p->Set(NVSDK_NGX_Parameter_PerfQualityValue, (int) NVSDK_NGX_PerfQuality_Value_DLAA);
        p->Set(NVSDK_NGX_Parameter_DLSS_Feature_Create_Flags,
               (unsigned) (NVSDK_NGX_DLSS_Feature_Flags_MVLowRes | NVSDK_NGX_DLSS_Feature_Flags_AutoExposure |
                           NVSDK_NGX_DLSS_Feature_Flags_IsHDR));
        p->Set(NVSDK_NGX_Parameter_DLSS_Hint_Render_Preset_DLAA, value);
        NVSDK_NGX_Handle* feature = nullptr;
        const auto result = create(commands.Get(), NVSDK_NGX_Feature_SuperSampling, p, &feature);
        std::printf("  create: %08X\n", unsigned(result));
        expect(SUCCEEDED(commands->Close()), "close");
        ID3D12CommandList* lists[] = { commands.Get() };
        queue->ExecuteCommandLists(1, lists);
        expect(SUCCEEDED(queue->Signal(fence.Get(), ++serial)), "signal");
        expect(SUCCEEDED(fence->SetEventOnCompletion(serial, event)), "event");
        expect(WaitForSingleObject(event, 30000) == WAIT_OBJECT_0, "GPU timeout");
        expect(SUCCEEDED(allocator->Reset()) && SUCCEEDED(commands->Reset(allocator.Get(), nullptr)), "reset");
        Loaded("after create");
        if (feature)
            release(feature);
        destroy(p);
        return result == NVSDK_NGX_Result_Success && g_reported != 0;
    };
    const auto Letter = [](unsigned preset) { return preset ? char('A' + preset - 1) : '-'; };

    int unmeasured = 0;
    for (const unsigned preset : { Sup::CnnD, Sup::CnnE, Sup::TransformerK })
    {
        std::printf("== hint %c\n", Letter(preset));
        const bool measured = Hint(preset);
        if (!measured)
            std::printf("  NOT MEASURED\n");
        unmeasured += !measured;
    }

    // Each choice as Superior makes it: the wanted model, and the CNN that stands in for the Transformer
    constexpr unsigned kChoices[][2] = { { Sup::CnnD, Sup::CnnD },
                                         { Sup::CnnE, Sup::CnnE },
                                         { Sup::TransformerK, Sup::CnnD },
                                         { Sup::TransformerK, Sup::CnnE } };
    int wrong = 0;
    for (const auto& [wanted, cnn] : kChoices)
    {
        const unsigned asked = Sup::RunnablePreset(dlss, wanted, cnn), running = Sup::RunningPreset(dlss, asked);
        std::printf("== rule: wanted %c (CNN %c), asks %c, expects %c\n", Letter(wanted), Letter(cnn), Letter(asked),
                    Letter(running));
        if (!Hint(asked) || !dlss)
        {
            std::printf("  NOT MEASURED\n");
            ++unmeasured;
            continue;
        }
        // running 0 (the DLSS's own default): the DLSS must not have taken the hint.
        const bool ok = running ? g_reported == Letter(running) : g_reported != Letter(asked);
        std::printf("  %s: the DLSS reports %c\n", ok ? "agrees" : "DIFFERS", g_reported);
        wrong += !ok;
    }
    std::printf("rule %s\n", wrong ? "DIFFERS" : unmeasured ? "NOT MEASURED" : "agrees");
    CloseHandle(event);
    return wrong ? 2 : unmeasured ? 3 : 0;
}
catch (const std::exception& e)
{
    std::fprintf(stderr, "FAIL: %s\n", e.what());
    return 1;
}
