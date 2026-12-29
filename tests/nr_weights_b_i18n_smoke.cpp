// x64 MSVC: cl /std:c++20 /utf-8 /EHsc /W4 /O2 /I. /IOptiScaler tests/nr_weights_b_i18n_smoke.cpp
// The Preset B weights lines of an INT8 or NVFP4 kernel set (EngineRules::WeightsBLine) in the Chinese menu: every state's
// sentence, with the kernel set's name in it, looked up through the real Chinese table and the real lookup rules.
#include "dlssnr/DlssNr_EngineRules.h"
#include "menu/i18n_tr.h"

#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <deque>
#include <map>
#include <set>
#include <string>
#include <string_view>
#include <unordered_map>
#include <unordered_set>
#include <vector>

struct Pair
{
    const char* en;
    const char8_t* zh;
};

constexpr Pair kPairs[] = {
#include "menu/i18n_strings.inc"
    { "", u8"" },
};

constexpr size_t kPairCount = sizeof(kPairs) / sizeof(kPairs[0]);

const char* LookupExact(std::string_view text)
{
    static const std::unordered_map<std::string_view, const char8_t*> table = []
    {
        std::unordered_map<std::string_view, const char8_t*> rows;
        for (const Pair& pair : kPairs)
            if (pair.en[0] != '\0')
                rows.emplace(pair.en, pair.zh);
        return rows;
    }();
    const auto found = table.find(text);
    return found == table.end() ? nullptr : reinterpret_cast<const char*>(found->second);
}

#include "menu/i18n_prefixes.inc"
#include "menu/i18n_lookup.inc"

int main()
{
    using DlssNr::EngineRules::Kind;
    using DlssNr::EngineRules::WeightsBState;
    int failures = 0;
    const auto check = [&](const std::string& line, const std::string& keeps)
    {
        gLookupBudget = kLookupBudget;
        gMatchBudget = kMatchBudget;
        int length = 0;
        const char* out = LookupWithRules(line, &length, 0);
        const std::string got = out != nullptr ? std::string(out, static_cast<size_t>(length)) : std::string();
        // Chinese, the kernel set's name kept as it is, and no English sentence left in it
        if (!HasCjkIdeograph(got) || got.find(keeps) == std::string::npos || got.find("set") != std::string::npos ||
            got.find("Not used") != std::string::npos)
        {
            std::printf("FAIL: '%s' -> '%s'\n", line.c_str(), got.c_str());
            ++failures;
        }
        ResetArena();
    };
    for (const auto& [kernelSet, kind] : std::vector<std::pair<std::string, Kind>> { { "INT8 (RTX 30+)", Kind::Int8 },
                                                                                     { "INT8 (RTX 20)", Kind::Int8 },
                                                                                     { "INT8 A+B 2", Kind::Int8 },
                                                                                     { "NVFP4 (RTX 50)", Kind::Nvfp4 },
                                                                                     { "NVFP4 A+B 2", Kind::Nvfp4 } })
        for (int state = (int) WeightsBState::InUse; state <= (int) WeightsBState::CannotStart; ++state)
            check(DlssNr::EngineRules::WeightsBLine((WeightsBState) state, kernelSet, kind),
                  state == (int) WeightsBState::Reading ? DlssNr::EngineRules::KindLabel(kind) : kernelSet);
    // the few words of the Status page's Model row, whole rows of the table
    for (const Kind kind : { Kind::Int8, Kind::Nvfp4 })
        for (int state = (int) WeightsBState::NoFile; state <= (int) WeightsBState::CannotStart; ++state)
        {
            const std::string words = DlssNr::EngineRules::WeightsBShort((WeightsBState) state, kind);
            if (words.empty() || LookupExact(words) == nullptr)
            {
                std::printf("FAIL: state %d, '%s'\n", state, words.c_str());
                ++failures;
            }
        }
    // the combo's entry and the Status page's row
    DlssNr::EngineRules::ModelBFacts engine;
    engine.usable = true;
    for (const Kind kind : { Kind::Int8, Kind::Nvfp4 })
    {
        engine.kind = kind;
        check("Mine" + DlssNr::EngineRules::WeightsBSuffix({}, engine, WeightsBState::Stock), "Mine");
    }
    check("  Preset B weights", "B");
    // a file of the pack that only Model B needs
    check(DlssNr::EngineRules::ModelBLine("k.cubin", "nvfp4", "v0.10.3.2"), "k.cubin");
    check(DlssNr::EngineRules::ModelBLine("k.bin"), "k.bin");
    std::printf(failures == 0 ? "passed\n" : "%d failures\n", failures);
    return failures == 0 ? 0 : 1;
}
