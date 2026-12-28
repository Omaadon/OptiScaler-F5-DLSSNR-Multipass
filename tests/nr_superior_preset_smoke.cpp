// Which DLSS SR render preset really runs (DlssNr::SuperiorScaling::PresetAvailable / RunnablePreset / RunningPreset).
// A DLSS takes a hint for a preset it does not have and runs another, so a CNN D that was really K ran without the
// disocclusion field. The rows are the table in DlssNr_SuperiorScaling.h; tools/dlss_presets measures them.
// nr_superior_preset_sites_smoke covers the call sites. Run from the repo root:
// cl /std:c++20 /EHsc /W4 /O2 tests\nr_superior_preset_smoke.cpp
#include <cstdio>
#include <string>
#include "../OptiScaler/dlssnr/DlssNr_SuperiorScaling.h"

using namespace DlssNr::SuperiorScaling;

static int failures = 0;

static void Check(bool ok, const std::string& what)
{
    if (!ok)
    {
        std::printf("FAIL: %s\n", what.c_str());
        failures++;
    }
}

constexpr unsigned D = CnnD, E = CnnE, K = TransformerK;

// What is asked for, and runs, per choice: the CNN preference in motion (D) and still (E), and the Transformer with
// either of them as the CNN that stands in for it. keepsE: a running D keeps the resident E.
struct Row
{
    const char* name;
    uint32_t version;
    unsigned d, e, kOverD, kOverE;
    bool keepsE;
};

#define OLD D, D, D, D, false // no E, no K
#define PRE D, E, D, E, true  // 3.7 to 3.9: no K
#define ALL D, E, K, K, true
#define ONLYK K, K, K, K, false
#define NO_D E, E, K, K, false

static const Row kRows[] = {
    { "not known", 0u, ALL },
    { "2.2.6", DlssVersion(2, 2, 6), OLD },
    { "2.5.1", DlssVersion(2, 5, 1), OLD },
    { "3.1.30", DlssVersion(3, 1, 30), OLD },
    { "3.5.0", DlssVersion(3, 5, 0), OLD },
    { "3.6.0", DlssVersion(3, 6, 0), OLD },
    { "3.7.0", DlssVersion(3, 7, 0), PRE },
    { "3.8.0", DlssVersion(3, 8, 0), PRE },
    { "3.8.10", DlssVersion(3, 8, 10), PRE },
    { "3.9.0", DlssVersion(3, 9, 0), PRE },
    { "310.0.0", DlssVersion(310, 0, 0), ALL },
    { "310.2.1", DlssVersion(310, 2, 1), ALL },
    { "310.3.0", DlssVersion(310, 3, 0), ALL },
    { "310.4.0", DlssVersion(310, 4, 0), ONLYK },
    { "310.4.1", DlssVersion(310, 4, 1), ONLYK },
    { "310.5.0", DlssVersion(310, 5, 0), ONLYK },
    { "310.5.2", DlssVersion(310, 5, 2), ALL },
    { "310.5.3", DlssVersion(310, 5, 3), ONLYK },
    { "310.6.0", DlssVersion(310, 6, 0), NO_D },
    { "310.7.0", DlssVersion(310, 7, 0), NO_D },
    { "310.8.0", DlssVersion(310, 8, 0), NO_D },
    { "310.9.0", DlssVersion(310, 9, 0), ALL },
    { "310.9.1", DlssVersion(310, 9, 1), NO_D },
    { "310.9.16", DlssVersion(310, 9, 16), NO_D },
    { "310.10.0", DlssVersion(310, 10, 0), NO_D },
    { "310.10.5", DlssVersion(310, 10, 5), NO_D },
    { "311.0.0", DlssVersion(311, 0, 0), NO_D },
};

static const char* kNoCnn = "This DLSS version has no CNN model. The Transformer runs instead.";
static const char* kNoTransformer = "This DLSS version has no Transformer model. The CNN runs instead.";

// One choice on one row: `wanted` with `cnn` as the stand-in gives `expected`, asked and running, with the right line
static void Choice(const Row& r, const char* choice, unsigned wanted, unsigned cnn, unsigned expected)
{
    const std::string at = std::string(r.name) + ", " + choice;
    const unsigned asked = RunnablePreset(r.version, wanted, cnn);
    const unsigned running = RunningPreset(r.version, asked);
    Check(asked == expected, at + ": asks " + std::to_string(asked));
    Check(running == expected, at + ": runs " + std::to_string(running));
    Check(NeedsGhostField(running) == (expected == K), at + ": the field follows what runs");

    const std::string line = expected == K && wanted != K   ? kNoCnn
                             : expected != K && wanted == K ? kNoTransformer
                                                            : "";
    Check(StandingNote(true, wanted, running) == line, at + ": status line");
    Check(std::string(StandingNote(false, wanted, running)).empty(), at + ": no line before it is ready");
}

int main()
{
    for (const Row& r : kRows)
    {
        Choice(r, "CNN D", D, D, r.d);
        Choice(r, "CNN E", E, E, r.e);
        Choice(r, "Transformer over D", K, D, r.kOverD);
        Choice(r, "Transformer over E", K, E, r.kOverE);
        // Direct DLSS SR: its own CNN pick is E; the cheaper variant asks for D whatever the preference
        Choice(r, "Direct CNN", DirectSrPreset(CnnPreference, false), DirectSrPreset(CnnPreference, false), r.e);
        Choice(r, "Direct Transformer", DirectSrPreset(K, false), DirectSrPreset(CnnPreference, false), r.kOverE);
        for (const unsigned saved : { CnnPreference, K })
            Choice(r, "Direct cheaper", DirectSrPreset(saved, true), DirectSrPreset(CnnPreference, true), r.d);
        Check(WantsResidentCnnE(r.version, r.d) == r.keepsE, std::string(r.name) + ": resident E");
        Check(!WantsResidentCnnE(r.version, E) && !WantsResidentCnnE(r.version, K),
              std::string(r.name) + ": only a CNN D keeps a resident E");
        Check(RunnablePreset(r.version, NoPrivateDlss, D) == NoPrivateDlss, std::string(r.name) + ": No DLSS");
    }

    // The stand-in CNN is latched with the D / E choice, from the same scale
    PrivatePresetChoice choice;
    Check(choice.Select(K, false, .65f, .65f) == K && choice.cnn == D, "Transformer at 65%: D stands by");
    Check(choice.Select(K, false, .65f, 1.f) == K && choice.cnn == D, "a moving Auto scale keeps the stand-in");
    Check(choice.Select(K, false, 1.f, 1.f) == K && choice.cnn == E, "Transformer at 100%: E stands by");

    Check(std::string(RunningPresetNote(D, E)).empty() && std::string(RunningPresetNote(E, D)).empty(),
          "one CNN for the other: the log only");
    Check(std::string(RunningPresetNote(K, 0u)) ==
              "This DLSS version does not have the selected model; it runs its own default model instead.",
          "a refused hint: the default");
    Check(DlssVersionText(DlssVersion(310, 9, 16)) == "310.9.16" && DlssVersionText(0) == "unknown", "version text");

    // Every DLSS SR module counts towards the version, under its own name, the configured one or a driver download's
    Check(IsDlssSrModulePath(L"C:\\Some\\Folder\\NVNGX_DLSS.dll"), "the dll by name");
    Check(IsDlssSrModulePath(L"nvngx_dlss.dll"), "a bare name");
    Check(IsDlssSrModulePath(L"C:\\ProgramData\\NVIDIA\\NGX\\models\\dlss\\versions\\1\\files\\160_X.bin"),
          "the driver's download");
    Check(IsDlssSrModulePath(L"c:/programdata/nvidia/ngx/models//dlss_override/versions/1/files/160_X"),
          "the override folder, either slash");
    Check(IsDlssSrModulePath(L"C:\\x\\My-DLSS_310.dll", L"my-dlss_310.DLL"), "the configured name, any case");
    Check(!IsDlssSrModulePath(L"C:\\x\\My-DLSS_310.dll"), "that name when it is not configured");
    Check(!IsDlssSrModulePath(L"C:\\x\\other.dll", L"my-dlss_310.dll"), "another file than the configured one");
    Check(IsDlssSrModulePath(L"C:\\x\\nvngx_dlss.dll", L"my-dlss_310.dll"), "the usual name stays one");
    Check(!IsDlssSrModulePath(L"C:\\x\\nvngx_dlssd.dll") && !IsDlssSrModulePath(L"C:\\x\\nvngx_dlssg.dll"),
          "not DLSS-D or -G");
    Check(!IsDlssSrModulePath(L"C:\\n\\models\\dlss\\versions\\1\\files\\nvngx_dlssd.dll") &&
              !IsDlssSrModulePath(L"C:\\n\\models\\dlss_override\\versions\\1\\files\\NVNGX_DLSSG.dll"),
          "not DLSS-D or -G in the download folders either");
    Check(!IsDlssSrModulePath(L"C:\\n\\models\\dlssd\\versions\\1\\files\\160_X.bin"), "nor their own folders");

    if (failures)
        return 1;
    std::printf("PASS: DLSS preset availability\n");
    return 0;
}
