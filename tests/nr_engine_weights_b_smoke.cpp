// x64 MSVC: cl /std:c++20 /EHsc /W4 /O2 /I. /IOptiScaler tests/nr_engine_weights_b_smoke.cpp cabinet.lib
// [DlssNr] WeightsSetB on an INT8 engine set (OptiScaler/dlssnr/DlssNr_EngineWeightsB.h, driven by DlssNr_Engine.h) on
// real folders, with real difference files (the Windows packer) and a stand-in plugin: a good INT8 file is unpacked once
// and handed to the plugin under a number of its own, a second start takes it from the cache, stock is back at once, and
// everything that can be wrong with the file leaves Model B on the kernel set's own records and Model A alone.
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <compressapi.h>

#define NR_ENGINE_HOST_TEST
static int g_warns = 0;
#define LOG_INFO(...) ((void) 0)
#define LOG_WARN(...) (++g_warns)
#define LOG_ERROR(...) ((void) 0)

#include "../OptiScaler/dlssnr/DlssNr_Engine.h"

#include <atomic>
#include <cstdio>
#include <fstream>

namespace fs = std::filesystem;
using namespace DlssNr;
using Bytes = std::vector<unsigned char>;
using WeightsBState = EngineRules::WeightsBState;

static int failures = 0;
#define CHECK(c)                                                                                                       \
    do                                                                                                                 \
    {                                                                                                                  \
        if (!(c))                                                                                                      \
        {                                                                                                              \
            printf("FAIL line %d: %s\n", __LINE__, #c);                                                                \
            ++failures;                                                                                                \
        }                                                                                                              \
    } while (0)

// ---- a stand-in plugin that remembers the Model B folder and number it was given
static int g_feature = 0;
static std::wstring g_folderB;
static int g_numberB = 0;
static void* __cdecl StubCreate(const wchar_t*, const wchar_t*, ID3D12Device*, ID3D12GraphicsCommandList*, void*,
                                unsigned, unsigned, int, float, int, float, float, float, int, int)
{
    return &g_feature;
}
static int __cdecl StubEval(ID3D12GraphicsCommandList*, void*, void*, ID3D12Resource*, ID3D12Resource*, ID3D12Resource*,
                            ID3D12Resource*, unsigned, unsigned, unsigned, unsigned, unsigned, unsigned, unsigned,
                            unsigned, unsigned, unsigned, int, int, float, int, float, float, float, int, float, float)
{
    return 1;
}
static void __cdecl StubRelease(void*) {}
static int StubConfigure(const wchar_t*, int) { return 1; }
static int StubConfigureB(const wchar_t* folder, int number)
{
    g_folderB = folder;
    g_numberB = number;
    return 1;
}
static void StubSetReuse(int) {}
static void StubReleaseDevice(ID3D12Device*) {}
static bool StubLoader(const fs::path&, EngineRouter::Plugin& plugin, std::string&)
{
    plugin.create = StubCreate;
    plugin.evaluate = StubEval;
    plugin.release = StubRelease;
    plugin.configure = StubConfigure;
    plugin.configureB = StubConfigureB;
    plugin.setReuse = StubSetReuse;
    plugin.releaseDevice = StubReleaseDevice;
    plugin.id = 77;
    return true;
}

// ---- files
static Bytes Text(const std::string& s) { return Bytes(s.begin(), s.end()); }
static uint32_t Crc(const Bytes& b) { return WeightsDiff::Crc32(b.data(), b.size()); }
static void Put(const fs::path& file, const Bytes& data)
{
    std::error_code ec;
    fs::create_directories(file.parent_path(), ec);
    std::ofstream(file, std::ios::binary | std::ios::trunc)
        .write(reinterpret_cast<const char*>(data.data()), (std::streamsize) data.size());
}
static Bytes Get(const fs::path& file)
{
    std::ifstream in(file, std::ios::binary);
    return Bytes(std::istreambuf_iterator<char>(in), {});
}
static Bytes Records(size_t size, unsigned seed)
{
    Bytes b(size);
    unsigned x = 12345;
    for (size_t i = 0; i < size; ++i)
    {
        x = x * 1664525u + 1013904223u;
        b[i] = (unsigned char) ((x >> 24) + (i % 5 == 0 ? seed : 0));
    }
    return b;
}
static Bytes Diff(const Bytes& stock, const Bytes& full)
{
    Bytes d(stock.size());
    for (size_t i = 0; i < d.size(); ++i)
        d[i] = (unsigned char) (full[i] - stock[i]);
    COMPRESSOR_HANDLE h = nullptr;
    CreateCompressor(COMPRESS_ALGORITHM_LZMS, nullptr, &h);
    Bytes packed(d.size() + 4096);
    SIZE_T n = 0;
    CHECK(Compress(h, d.data(), d.size(), packed.data(), packed.size(), &n));
    CloseCompressor(h);
    Bytes file = WeightsDiff::MakeHeader(stock.size(), Crc(stock), Crc(full), n);
    file.insert(file.end(), packed.begin(), packed.begin() + n);
    return file;
}
static std::string Entry(int n, const char* path, const Bytes& data)
{
    return "fileb." + std::to_string(n) + "=" + path + "|" + std::to_string(data.size()) + "|" +
           EngineRules::Hex8(Crc(data)) + "\r\n";
}
static void WaitForCheck()
{
    for (int i = 0; i < 1000 && Engine::Checking(); ++i)
        Sleep(10);
    CHECK(!Engine::Checking());
}

int main()
{
    std::error_code ec;
    const fs::path os = fs::temp_directory_path() / "nr_engine_weights_b_smoke";
    fs::remove_all(os, ec);
    const fs::path root = os / "nr_kernels", weights = os / "nr_weights", cache = root / "cache";
    const std::string set = "INT8 (RTX 30+)";

    const Bytes a = Text("twelve bytes"), plan = Text("the plan"), stock = Records(200000, 0);
    const Bytes list = Text("launch block_0 0 4096\nlaunch block_1 4096 8192\nblendweight 3A00\n");
    const Bytes otherBlend = Text("launch block_0 0 4096\nlaunch block_1 4096 8192\nblendweight 3B00\n");
    const Bytes one = Records(200000, 1), two = Records(200000, 2);
    Put(os / "nvfp4" / "int8" / "b.bin", a);
    Put(root / set / "modelB" / "modelB_i8.plan", plan);
    Put(root / set / "modelB" / "int8_set3.bin", stock);
    Put(root / set / "modelB" / "int8_set3.txt", list);
    Put(root / set / "set.txt",
        Text("format=2\r\nname=" + set + "\r\nengine=int8\r\nengine_dll=nr_engine.dll\r\nfiles_from=nvfp4\r\n"
             "host_version=v0.10.3.2\r\nweights.Original=1\r\nfile.1=int8/b.bin|" + std::to_string(a.size()) + "|" +
             EngineRules::Hex8(Crc(a)) + "\r\nmodel_b=3\r\n" + Entry(1, "modelB/modelB_i8.plan", plan) +
             Entry(2, "modelB/int8_set3.bin", stock) + Entry(3, "modelB/int8_set3.txt", list)));

    const std::string diffName = EngineRules::Int8WeightsFile(Crc(stock), ".diff");
    const std::string listName = EngineRules::Int8WeightsFile(Crc(stock), ".txt");
    const auto putSet = [&](const char* name, const Bytes& diff, const Bytes& txt)
    {
        Put(weights / name / diffName, diff);
        Put(weights / name / listName, txt);
    };
    const Bytes goodDiff = Diff(stock, one);
    putSet("One", goodDiff, otherBlend);
    putSet("Two", Diff(stock, two), list);
    const fs::path cacheOne = cache / ("modelB_" + EngineRules::Hex8(Crc(one)));

    // ---- the preparation alone: what a game start does, with its own numbers and nothing verified yet
    {
        EngineWeightsB::Job job;
        job.choice = { "One", weights / "One" };
        job.ownDir = root / set / "modelB";
        job.cacheRoot = cache;
        job.kernelSet = set;
        job.stockNumber = 3;
        job.stock = { "modelB/int8_set3.bin", stock.size(), Crc(stock), {} };
        int unpacks = 0;
        const WeightsDiff::Unpack counting = [&](const unsigned char* p, size_t n, unsigned char* out, size_t size)
        {
            ++unpacks;
            return WeightsDiff::UnpackLzms(p, n, out, size);
        };
        std::atomic<bool> cancel { false };
        const auto start = [&](EngineRules::WeightsBNumbers& numbers)
        {
            EngineRules::VerifiedSets verified;
            return EngineWeightsB::Prepare(job, numbers, verified, cancel, counting);
        };
        EngineRules::WeightsBNumbers first, second, third;
        auto r = start(first);
        CHECK(r.state == WeightsBState::InUse && r.unpacked && !r.cancelled && unpacks == 1 && r.number == 1);
        CHECK(r.folder == cacheOne && r.crc == Crc(one));
        CHECK(Get(cacheOne / "int8_set1.bin") == one && Get(cacheOne / "int8_set1.txt") == otherBlend &&
              Get(cacheOne / "modelB_i8.plan") == plan);
        // second start: nothing is unpacked, the content is what is trusted
        r = start(second);
        CHECK(r.state == WeightsBState::InUse && !r.unpacked && unpacks == 1 && r.number == 1);
        // its number is taken by other records in this session: the same file under another number, not unpacked again
        CHECK(third.Assign(set, 3, "other") == 1);
        r = start(third);
        CHECK(r.state == WeightsBState::InUse && !r.unpacked && unpacks == 1 && r.number == 2);
        CHECK(Get(cacheOne / "int8_set2.bin") == one && !fs::exists(cacheOne / "int8_set1.bin") &&
              Get(cacheOne / "int8_set2.txt") == otherBlend);
        // the cache was damaged at the same size: found by its content and made again
        Bytes bad = one;
        bad[5] ^= 1;
        Put(cacheOne / "int8_set2.bin", bad);
        EngineRules::WeightsBNumbers fourth;
        r = start(fourth);
        CHECK(r.state == WeightsBState::InUse && r.unpacked && unpacks == 2);
        CHECK(Get(r.folder / EngineWeightsB::RecordsName(r.number, ".bin")) == one);
        CHECK(!fs::exists(cacheOne / "int8_set2.bin") || r.number == 2);
        // only the list changed in the weights set: it is copied, the records stay
        Put(weights / "One" / listName, list);
        r = start(fourth);
        CHECK(!r.unpacked && Get(r.folder / EngineWeightsB::RecordsName(r.number, ".txt")) == list);
        Put(weights / "One" / listName, otherBlend);
        // a newer version of the same weights set replaces the older unpacked one
        const Bytes newer = Records(200000, 9);
        Put(weights / "One" / diffName, Diff(stock, newer));
        r = start(fourth);
        CHECK(r.state == WeightsBState::InUse && r.unpacked && !fs::exists(cacheOne) &&
              Get(r.folder / EngineWeightsB::RecordsName(r.number, ".bin")) == newer);
        Put(weights / "One" / diffName, goodDiff);
        // no number left
        EngineRules::WeightsBNumbers full;
        for (int i = 0; i < 6; ++i)
            CHECK(full.Assign(set, 3, "taken" + std::to_string(i)) != 0);
        r = start(full);
        CHECK(r.state == WeightsBState::NoNumber && r.folder.empty() && !fs::exists(cacheOne));
        // no unpacker in this Windows, and no memory: this PC's fault, not a damaged file
        for (const auto result : { WeightsDiff::UnpackResult::System, WeightsDiff::UnpackResult::OutOfMemory })
        {
            EngineRules::WeightsBNumbers numbers;
            EngineRules::VerifiedSets verified;
            r = EngineWeightsB::Prepare(job, numbers, verified, cancel,
                                        [&](const unsigned char*, size_t, unsigned char*, size_t)
                                        { return WeightsDiff::Unpacked { result, 126 }; });
            CHECK(r.state == WeightsBState::CannotUnpack && !fs::exists(cacheOne));
        }
        // the cache folder cannot be made (a file is in its place)
        {
            job.cacheRoot = os / "blocked";
            Put(job.cacheRoot, a);
            EngineRules::WeightsBNumbers numbers;
            CHECK(start(numbers).state == WeightsBState::CannotUnpack);
            job.cacheRoot = cache;
        }
        // cancelled while the unpacker runs: back at once, and nothing half made is left. The unpacker ends later, on
        // its own buffers; the next preparation waits for it.
        {
            static std::atomic<bool> inside { false }, letGo { false };
            const WeightsDiff::Unpack slow = [](const unsigned char* p, size_t n, unsigned char* out, size_t size)
            {
                inside = true;
                while (!letGo)
                    Sleep(1);
                return WeightsDiff::UnpackLzms(p, n, out, size);
            };
            EngineRules::WeightsBNumbers numbers;
            EngineRules::VerifiedSets verified;
            std::thread worker([&] { r = EngineWeightsB::Prepare(job, numbers, verified, cancel, slow); });
            while (!inside)
                Sleep(1);
            const ULONGLONG t0 = GetTickCount64();
            cancel = true;
            worker.join();
            CHECK(GetTickCount64() - t0 < 1000 && r.cancelled && !fs::exists(cacheOne));
            cancel = false;
            letGo = true;
            r = start(numbers);
            CHECK(r.state == WeightsBState::InUse && r.unpacked && !r.cancelled);
        }
        fs::remove_all(cache, ec);
    }

    // ---- the engine's state: A -> B -> stock, live, as the render thread calls it
    Engine::TestLoader() = StubLoader;
    Engine::SetAdapter("NVIDIA GeForce RTX 5070 Ti", 0x10DE);
    const auto choose = [&](const std::string& name, bool again = false)
    {
        Engine::OnLatch(set, root, "", again, { name, name.empty() ? fs::path() : weights / name });
        WaitForCheck();
    };
    // the folder and number the next Model B create really runs with; Model A must always run
    const auto createB = [&]
    {
        g_folderB.clear();
        g_numberB = 0;
        void* b = Engine::Route().Create(L"s", L"d", nullptr, nullptr, nullptr, 64, 64, 2, 1.f, 0, 1.f, 0.f, -1.f, 1, 1);
        CHECK(Engine::Route().Owns(b));
        Engine::Route().Release(b);
    };
    const auto isStock = [&]
    {
        createB();
        CHECK(fs::path(g_folderB) == root / set / "modelB" && g_numberB == 3);
        CHECK(Engine::KeyPart() == "|e=1b");
        CHECK(Engine::Route().PassRunsOnEngine(1) && Engine::Route().PassRunsOnEngine(2));
        CHECK(Engine::Input().modelBReady && Engine::Input().modelBFile.empty() && !Engine::Input().dllFailed);
    };
    choose("");
    isStock();
    CHECK(Engine::WeightsBNow("") == WeightsBState::Stock && !Engine::NeedsRetry());

    // One -> Two -> One -> stock
    Engine::OnLatch(set, root, "", false, { "One", weights / "One" });
    CHECK(Engine::Checking() || Engine::WeightsBNow("One") == WeightsBState::InUse); // on the worker, never here
    WaitForCheck();
    CHECK(Engine::WeightsBNow("One") == WeightsBState::InUse && !Engine::NeedsRetry());
    createB();
    const int numberOne = g_numberB;
    const std::string keyOne = Engine::KeyPart();
    CHECK(fs::path(g_folderB) == cacheOne && numberOne != 3 && numberOne != 0);
    CHECK(Get(fs::path(g_folderB) / EngineWeightsB::RecordsName(numberOne, ".bin")) == one);
    CHECK(keyOne == "|e=1b|w" + std::to_string(numberOne) + ":" + EngineRules::Hex8(Crc(one)));
    CHECK(Engine::WeightsBNow("Two") == WeightsBState::Stock); // the setting moved, the check has not looked yet
    choose("Two");
    createB();
    CHECK(Engine::WeightsBNow("Two") == WeightsBState::InUse && g_numberB != numberOne && g_numberB != 3);
    CHECK(Get(fs::path(g_folderB) / EngineWeightsB::RecordsName(g_numberB, ".bin")) == two);
    CHECK(Engine::KeyPart() != keyOne && Engine::Route().PassRunsOnEngine(1));
    choose("One"); // its number is kept for the session
    createB();
    CHECK(g_numberB == numberOne && Engine::KeyPart() == keyOne);
    choose("");
    isStock();
    CHECK(fs::exists(cacheOne)); // kept for the next time
    // the same choice again does not look again
    const int warnsBefore = g_warns;
    choose("");
    CHECK(g_warns == warnsBefore);

    // Everything that can be wrong: the kernel set's own records, Model A untouched, one warning, a retry where the
    // player can put it right
    const auto refused = [&](const char* name, WeightsBState state)
    {
        g_warns = 0;
        choose(name);
        if (Engine::WeightsBNow(name) != state)
            printf("  '%s': state %d\n", name, (int) Engine::WeightsBNow(name));
        CHECK(Engine::WeightsBNow(name) == state && g_warns == 1);
        isStock();
        CHECK(Engine::NeedsRetry() == EngineRules::WeightsBRetry(state));
        choose(name); // looked at once
        CHECK(g_warns == 1);
    };
    Put(weights / "Fp8" / "WEIGHTS_CC_SMALL_FP8.12345678.diff", a);
    refused("Fp8", WeightsBState::NoInt8File);
    refused("Missing", WeightsBState::NoInt8File); // no such folder
    Put(weights / "Other" / EngineRules::Int8WeightsFile(Crc(stock) ^ 1, ".diff"), goodDiff);
    Put(weights / "Other" / EngineRules::Int8WeightsFile(Crc(stock) ^ 1, ".txt"), list);
    refused("Other", WeightsBState::OtherStock);
    Put(weights / "NoList" / diffName, goodDiff);
    refused("NoList", WeightsBState::Damaged);
    putSet("BadList", goodDiff, Text("launch block_0 0 4096\nblendweight 3A00\n"));
    refused("BadList", WeightsBState::Damaged);
    putSet("Cut", Bytes(goodDiff.begin(), goodDiff.end() - 1), list);
    refused("Cut", WeightsBState::Damaged);
    putSet("Tiny", a, list);
    refused("Tiny", WeightsBState::Damaged);
    Bytes flipped = Diff(stock, Records(200000, 3));
    // (every byte: the packer leaves a gap in the middle of so small a file, where a change means nothing)
    for (size_t i = WeightsDiff::kHeaderSize; i < flipped.size(); ++i)
        flipped[i] ^= 0xA5;
    putSet("Flipped", flipped, list);
    refused("Flipped", WeightsBState::Damaged);
    Bytes wrongStock = goodDiff; // the name fits, the header does not
    wrongStock[16] ^= 1;
    putSet("WrongStock", wrongStock, list);
    refused("WrongStock", WeightsBState::Damaged);
    Bytes huge = goodDiff; // claims a size nothing may allocate
    huge[15] = 0x7F;
    putSet("Huge", huge, list);
    refused("Huge", WeightsBState::Damaged);

    // The file is put right and the player flips the switch (or presses Try again): it runs
    putSet("Huge", Diff(stock, Records(200000, 4)), list);
    Engine::Retry();
    WaitForCheck();
    CHECK(Engine::WeightsBNow("Huge") == WeightsBState::InUse && !Engine::NeedsRetry());

    // The set's own Model B is damaged: today's line for it, nothing about the weights set, Model A runs
    Bytes damaged = stock;
    damaged[1] ^= 1;
    Sleep(30);
    Put(root / set / "modelB" / "int8_set3.bin", damaged);
    choose("One");
    CHECK(Engine::Input().modelBFile == "int8_set3.bin" && Engine::WeightsBNow("One") == WeightsBState::Stock);
    CHECK(Engine::Route().PassRunsOnEngine(1) && !Engine::Route().PassRunsOnEngine(2) && Engine::KeyPart() == "|e=1");

    Engine::Shutdown();
    Engine::TestLoader() = nullptr;
    fs::remove_all(os, ec);
    printf(failures ? "nr_engine_weights_b_smoke: %d FAILED\n" : "nr_engine_weights_b_smoke: OK\n", failures);
    return failures ? 1 : 0;
}
