// The call sites of the DLSS preset rule. nr_superior_preset_smoke covers the rule, this one that both APIs ask the
// DLSS for, report and act on what the rule says: the pipelines cannot be built into a host test. Run from the repo root.
// cl /std:c++20 /EHsc /W4 /O2 tests\nr_superior_preset_sites_smoke.cpp
#include <cstdio>
#include <fstream>
#include <initializer_list>
#include <string>
#include <vector>

static int failures = 0;

static void Check(bool ok, const std::string& what)
{
    if (!ok)
    {
        std::printf("FAIL: %s\n", what.c_str());
        failures++;
    }
}

// The file's lines without their // comments
static std::vector<std::string> Lines(const std::string& path)
{
    std::ifstream file("OptiScaler/" + path);
    std::vector<std::string> lines;

    for (std::string line; std::getline(file, line);)
        lines.push_back(line.substr(0, line.find("//")));

    Check(!lines.empty(), "cannot read " + path);
    return lines;
}

static size_t Count(const std::vector<std::string>& lines, const char* text)
{
    size_t count = 0;

    for (const auto& line : lines)
        count += line.find(text) != std::string::npos;

    return count;
}

// The lines of the function whose definition line contains signature, up to the next line starting with '}'
static std::vector<std::string> Body(const std::vector<std::string>& lines, const std::string& signature)
{
    std::vector<std::string> body;
    size_t i = 0;

    while (i < lines.size() && lines[i].find(signature) == std::string::npos)
        i++;

    for (; i < lines.size() && (body.empty() || lines[i].rfind("}", 0) != 0); i++)
        body.push_back(lines[i]);

    Check(!body.empty(), "cannot find " + signature);
    return body;
}

// The index of the first line holding text, lines.size() when none does
static size_t Find(const std::vector<std::string>& lines, const char* text)
{
    for (size_t i = 0; i < lines.size(); i++)
        if (lines[i].find(text) != std::string::npos)
            return i;

    return lines.size();
}

// Every text is there, each on a later line than the one before
static bool InOrder(const std::vector<std::string>& lines, std::initializer_list<const char*> texts)
{
    size_t previous = 0;
    bool first = true;

    for (const char* text : texts)
    {
        const auto at = Find(lines, text);

        if (at == lines.size() || (!first && at <= previous))
            return false;

        previous = at;
        first = false;
    }

    return true;
}

int main()
{
    // D3D12: what is asked for, what is taken to run, and the fields kept from the creation
    const auto pipeline = Lines("shaders/dlssnr/superior/Pipeline.inl");
    const auto create = Body(pipeline, "Created CreateTemporal(");
    Check(InOrder(create, { "RunnablePreset(dlss, g.preset, g.cnnPick)", "RunningPreset(dlss, asked)",
                            "CreateFeature(g.parameters, g.feature, cmd, asked)", "g.actualPreset = running;" }),
          "Pipeline.inl: CreateTemporal asks and reports through the rule");
    Check(Count(create, "g.dlssVersion = dlss;") == 1, "Pipeline.inl: the version is kept for the generation");
    Check(Count(pipeline, "CreateFeature(g.parameters, g.feature, cmd,") == 2,
          "Pipeline.inl: the primary feature is created with the rule's preset or the default, nothing else");
    Check(Count(pipeline, "g.cnnPick = wantDirectSr ?") == 1, "Pipeline.inl: the generation knows its stand-in CNN");
    Check(Count(pipeline, "NeedsGhostField(g.actualPreset)") == 1 && Count(pipeline, "NeedsGhostField(g.preset)") == 0,
          "Pipeline.inl: the field follows the model that runs");

    const auto residentDx = Body(Lines("shaders/dlssnr/superior/PrivateEffects.inl"), "void UpdateResidentCnn(");
    Check(InOrder(residentDx, { "g.actualPreset != CnnD", "WantsResidentCnnE(g.dlssVersion, g.actualPreset)",
                                "cmd, CnnE)" }),
          "PrivateEffects.inl: the resident E goes through the rule");

    // Native Vulkan
    const auto vulkan = Lines("dlssnr/DlssNr_SuperiorPrivate_Vk.inl");
    const auto createVk = Body(vulkan, "bool Create(VkCommandBuffer");
    Check(InOrder(createVk, { "RunnablePreset(dlss, preset, choice.cnn)", "RunningPreset(dlss, asked)",
                              "CreateFeature(cmd, asked)", "actualPreset = running;" }),
          "DlssNr_SuperiorPrivate_Vk.inl: Create asks and reports through the rule");
    Check(Count(createVk, "builtDlss = dlss;") == 1, "DlssNr_SuperiorPrivate_Vk.inl: the version is kept");
    Check(Count(createVk, "CreateFeature(cmd,") == 2, "DlssNr_SuperiorPrivate_Vk.inl: no other preset is asked for");
    Check(InOrder(Body(vulkan, "void UpdateResident(VkCommandBuffer"),
                  { "actualPreset != Sup::CnnD", "WantsResidentCnnE(builtDlss, actualPreset)", "Sup::CnnE)" }),
          "DlssNr_SuperiorPrivate_Vk.inl: the resident E goes through the rule");
    Check(Count(vulkan, "NeedsGhostField(actualPreset)") == 1, "DlssNr_SuperiorPrivate_Vk.inl: the field follows");

    // A passing status line gives way to the standing one again
    Check(Count(Lines("shaders/dlssnr/DlssNr_Dx12.cpp"), "StandingNote(g.PrivateReady(), g.preset") == 1,
          "DlssNr_Dx12.cpp: the no-depth line gives way to the standing one");
    Check(Count(vulkan, "StandingNote(phase == Phase::Ready, wantedPreset, actualPreset)") == 1,
          "DlssNr_SuperiorPrivate_Vk.inl: a failed frame's line gives way to the standing one");

    if (failures == 0)
        std::printf("nr_superior_preset_sites_smoke: PASS\n");

    return failures == 0 ? 0 : 1;
}
