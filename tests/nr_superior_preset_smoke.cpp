// Which DLSS SR render preset really runs (DlssNr::SuperiorScaling::PresetAvailable / RunnablePreset / RunningPreset).
// NGX accepts a preset the DLSS does not have and runs another one, so Superior Scaling has to know beforehand: with a
// CNN D that is not there the Transformer ran without its disocclusion field. The rows are the DLSS versions measured
// with tools/dlss_presets.
// Build: cl /nologo /std:c++20 /EHsc /W4 tests\nr_superior_preset_smoke.cpp
#include <cstdio>
#include <string>
#include "../OptiScaler/dlssnr/DlssNr_SuperiorScaling.h"

using namespace DlssNr::SuperiorScaling;

static int g_failed = 0;
static void Check(bool ok, const char* what, const char* row = "")
{
    if (!ok)
    {
        std::printf("FAIL: %s %s\n", what, row);
        ++g_failed;
    }
}

int main()
{
    constexpr unsigned D = CnnD, E = CnnE, K = TransformerK;
    static_assert(DlssVersion(310, 9, 16) == 0x01360910u, "the packing of NVSDK_NGX_GetSnippetVersion");

    // What the DLSS's own NGX log reported for a hint D, E and K.
    struct Row
    {
        const char* name;
        uint32_t version;
        bool d, e, k;
    };
    const Row rows[] = {
        // Measured.
        { "3.1.30", DlssVersion(3, 1, 30), true, false, false },
        { "3.5.0", DlssVersion(3, 5, 0), true, false, false },
        { "310.4.0", DlssVersion(310, 4, 0), false, false, true },
        { "310.6.0", DlssVersion(310, 6, 0), false, true, true },
        { "310.7.0", DlssVersion(310, 7, 0), false, true, true },
        { "310.8.0", DlssVersion(310, 8, 0), false, true, true },
        { "310.9.0", DlssVersion(310, 9, 0), true, true, true },
        { "310.9.1", DlssVersion(310, 9, 1), false, true, true },
        { "310.9.16", DlssVersion(310, 9, 16), false, true, true },
        // Not measured: the cautious default.
        { "3.7.0", DlssVersion(3, 7, 0), true, true, false },
        { "310.1.0", DlssVersion(310, 1, 0), false, false, true },
        { "310.2.0", DlssVersion(310, 2, 0), false, false, true },
        { "310.5.2", DlssVersion(310, 5, 2), false, false, true },
        { "310.9.17", DlssVersion(310, 9, 17), false, true, true },
        { "311.0.0", DlssVersion(311, 0, 0), false, true, true },
        // Not readable: assumed to have what is asked for, as before this rule existed.
        { "unknown", 0u, true, true, true },
    };
    for (const auto& r : rows)
    {
        Check(PresetAvailable(r.version, D) == r.d, "preset D", r.name);
        Check(PresetAvailable(r.version, E) == r.e, "preset E", r.name);
        Check(PresetAvailable(r.version, K) == r.k, "preset K", r.name);

        // Whatever is asked for, what is reported as running is something this DLSS has (or its default, 0).
        for (const unsigned wanted : { D, E, K })
        {
            const unsigned asked = RunnablePreset(r.version, wanted);
            const unsigned running = RunningPreset(r.version, asked);
            Check(running == 0u || PresetAvailable(r.version, running), "a preset that is there", r.name);
            Check(!PresetAvailable(r.version, wanted) || (asked == wanted && running == wanted),
                  "an available preset is left alone", r.name);
        }
    }

    // CNN D is gone: E where there is one, else the Transformer, which is what runs.
    const auto newest = DlssVersion(310, 9, 16);
    Check(RunnablePreset(newest, D) == E && RunningPreset(newest, E) == E, "D becomes E");
    Check(!NeedsGhostField(RunningPreset(newest, RunnablePreset(newest, D))), "E: no disocclusion field");
    const auto neither = DlssVersion(310, 4, 0);
    Check(RunnablePreset(neither, D) == K && RunnablePreset(neither, E) == K, "D and E become K");
    Check(NeedsGhostField(RunningPreset(neither, RunnablePreset(neither, D))), "K: the field is on");
    Check(DirectSrNeedsGhostField(RunningPreset(neither, RunnablePreset(neither, DirectSrPreset(1, false))), false),
          "Direct DLSS SR, CNN: K runs, the field is on");

    // Before the Transformer: a missing preset runs the DLSS's own default, never counted as K or E.
    const auto old = DlssVersion(3, 5, 0);
    Check(RunnablePreset(old, E) == E && RunningPreset(old, E) == 0u, "E before 3.7 runs the default");
    Check(RunnablePreset(old, K) == K && RunningPreset(old, K) == 0u, "K before 310 runs the default");
    Check(!NeedsGhostField(RunningPreset(old, K)), "no field for a CNN default");

    // The resident CNN E (and its motion probe) of a CNN D run: only where there is an E.
    Check(!WantsResidentCnnE(DlssVersion(3, 5, 0), D) && !WantsResidentCnnE(DlssVersion(3, 1, 30), D),
          "no resident E before 3.7");
    Check(WantsResidentCnnE(DlssVersion(310, 9, 0), D) && WantsResidentCnnE(0u, D), "resident E where there is one");
    Check(!WantsResidentCnnE(newest, E) && !WantsResidentCnnE(newest, K) && !WantsResidentCnnE(0u, 0u),
          "only beside a CNN D");

    // Which loaded modules are a DLSS SR, whatever folder they came from.
    Check(IsDlssSrModulePath(L"C:\\Some\\Folder\\NVNGX_DLSS.dll"), "the dll by name");
    Check(IsDlssSrModulePath(L"nvngx_dlss.dll"), "a bare name");
    Check(IsDlssSrModulePath(L"C:\\ProgramData\\NVIDIA\\NGX\\models\\dlss\\versions\\1\\files\\160_X.bin"),
          "the driver's download");
    Check(IsDlssSrModulePath(L"c:/programdata/nvidia/ngx/models//dlss_override/versions/1/files/160_X"),
          "the driver's override");
    Check(!IsDlssSrModulePath(L"C:\\x\\nvngx_dlssd.dll") && !IsDlssSrModulePath(L"C:\\x\\nvngx_dlssg.dll") &&
              !IsDlssSrModulePath(L"C:\\n\\models\\dlssd\\versions\\1\\files\\160_X.bin"),
          "not DLSS-D or DLSS-G");

    // No DLSS stays No DLSS.
    Check(RunnablePreset(newest, NoPrivateDlss) == NoPrivateDlss && RunningPreset(newest, 0u) == 0u, "No DLSS");

    // The words the menu shows once the private DLSS is ready.
    Check(std::string(RunningPresetNote(D, D)).empty() && std::string(RunningPresetNote(K, K)).empty(), "no note");
    Check(std::string(RunningPresetNote(D, E)) == "This DLSS version has no CNN model D. Running CNN E.", "D to E");
    Check(std::string(RunningPresetNote(D, K)) == "This DLSS version has no CNN model D. Running the Transformer.",
          "D to K");
    Check(std::string(RunningPresetNote(E, K)) == "This DLSS version has no CNN model E. Running the Transformer.",
          "E to K");
    Check(std::string(RunningPresetNote(K, 0u)) ==
              "This DLSS version does not have the selected model; it runs its own default model instead.",
          "default");

    std::printf(g_failed ? "%d FAILED\n" : "PASS\n", g_failed);
    return g_failed ? 1 : 0;
}
