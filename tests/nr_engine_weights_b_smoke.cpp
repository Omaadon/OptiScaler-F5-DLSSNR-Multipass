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
#include <winioctl.h>

#define NR_ENGINE_HOST_TEST
static int g_warns = 0;
#define LOG_INFO(...) ((void) 0)
#define LOG_WARN(...) (++g_warns)
#define LOG_ERROR(...) ((void) 0)

#include "../OptiScaler/dlssnr/DlssNr_Engine.h"

#include <atomic>
#include <cstdio>
#include <fstream>
#include <functional>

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
static std::wstring g_failUnder;            // Model B's configure says no for folders that start with this
static bool g_hasB = true;                  // the plugin has the Model B export
static int g_loads = 0;                     // engine set checks that reached the plugin
static std::atomic<bool> g_holdLoader { false };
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
    return g_failUnder.empty() || g_folderB.rfind(g_failUnder, 0) != 0 ? 1 : 0;
}
static void StubSetReuse(int) {}
static void StubReleaseDevice(ID3D12Device*) {}
static bool StubLoader(const fs::path&, EngineRouter::Plugin& plugin, std::string&)
{
    ++g_loads;
    for (int i = 0; i < 500 && g_holdLoader; ++i)
        Sleep(10);
    plugin.create = StubCreate;
    plugin.evaluate = StubEval;
    plugin.release = StubRelease;
    plugin.configure = StubConfigure;
    plugin.configureB = g_hasB ? StubConfigureB : nullptr;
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
// Every wait here ends: a fault is a failed line, never a test that hangs
static bool WaitFor(const std::function<bool()>& done)
{
    const ULONGLONG t0 = GetTickCount64();
    while (!done())
    {
        if (GetTickCount64() - t0 > 10000)
            return false;
        Sleep(5);
    }
    return true;
}

// The preparation as a game of its own does it: two of these run at once on one cache folder
static EngineWeightsB::Job MakeJob(const fs::path& os, const std::string& set, const char* name)
{
    EngineWeightsB::Job job;
    job.choice = { name, os / "nr_weights" / name };
    job.ownDir = os / "nr_kernels" / set / "modelB";
    job.cacheRoot = os / "nr_kernels" / "cache";
    job.kernelSet = set;
    job.stockNumber = 3;
    const Bytes stock = Get(job.ownDir / "int8_set3.bin");
    job.stock = { { { "modelB/int8_set3.bin", stock.size(), Crc(stock), {} } }, stock.size(), Crc(stock) };
    return job;
}

static int ChildGame(const fs::path& os, const std::string& set)
{
    const auto job = MakeJob(os, set, "One");
    std::atomic<bool> cancel { false };
    EngineRules::WeightsBNumbers numbers;
    EngineRules::VerifiedSets verified;
    auto r = EngineWeightsB::Prepare(job, numbers, verified, cancel);
    if (r.state != WeightsBState::InUse || !r.hold)
        return 2;
    Sleep(300); // the other game is at it meanwhile
    return Crc(Get(r.folder / EngineWeightsB::RecordsNames(EngineRules::Kind::Int8, r.number)[0])) == r.crc ? 0 : 3;
}

int main(int argc, char** argv)
{
    if (argc == 4 && std::string(argv[1]) == "child")
        return ChildGame(argv[2], argv[3]);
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

    const std::string diffName = EngineRules::WeightsFileName(EngineRules::Kind::Int8, Crc(stock), ".diff");
    const std::string listName = EngineRules::WeightsFileName(EngineRules::Kind::Int8, Crc(stock), ".txt");
    const auto putSet = [&](const char* name, const Bytes& diff, const Bytes& txt)
    {
        Put(weights / name / diffName, diff);
        Put(weights / name / listName, txt);
    };
    const Bytes goodDiff = Diff(stock, one);
    putSet("One", goodDiff, otherBlend);
    putSet("Two", Diff(stock, two), list);
    const auto cacheOf = [&](const Bytes& records, const Bytes& txt)
    { return cache / ("modelB_" + EngineRules::Hex8(Crc(records)) + "_" + EngineRules::Hex8(Crc(txt)) + "_" +
                         EngineRules::Hex8(Crc(plan))); };
    const fs::path cacheOne = cacheOf(one, otherBlend);

    // ---- the preparation alone: what a game start does, with its own numbers and nothing verified yet
    {
        EngineWeightsB::Job job = MakeJob(os, set, "One");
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
              Get(cacheOne / "modelB_i8.plan") == plan && fs::exists(cacheOne / EngineWeightsB::kMadeFor));
        CHECK(r.hold && r.listCrc == Crc(otherBlend));
        CHECK(!DeleteFileW((cacheOne / "int8_set1.bin").c_str())); // nobody takes away what a game uses
        // second start: nothing is unpacked, the content is what is trusted
        r = start(second);
        CHECK(r.state == WeightsBState::InUse && !r.unpacked && unpacks == 1 && r.number == 1);
        // its number is taken by other records in this session: the same file under another number, not unpacked again
        CHECK(third.Assign(set, 3, "other") == 1);
        r = start(third);
        CHECK(r.state == WeightsBState::InUse && !r.unpacked && unpacks == 1 && r.number == 2);
        // (the first name stays: another game may run it)
        CHECK(Get(cacheOne / "int8_set2.bin") == one && fs::exists(cacheOne / "int8_set1.bin") &&
              Get(cacheOne / "int8_set2.txt") == otherBlend);
        // the note that says what the folder is for is put back when it is gone
        fs::remove(cacheOne / EngineWeightsB::kMadeFor, ec);
        r = start(second);
        CHECK(!r.unpacked && fs::exists(cacheOne / EngineWeightsB::kMadeFor));
        r = {}; // the game ends
        // the cache was damaged at the same size: found by its content and made again
        Bytes bad = one;
        bad[5] ^= 1;
        for (const char* file : { "int8_set1.bin", "int8_set2.bin" })
        {
            fs::remove(cacheOne / file, ec);
            Put(cacheOne / file, bad);
        }
        EngineRules::WeightsBNumbers fourth;
        r = start(fourth);
        CHECK(r.state == WeightsBState::InUse && r.unpacked && unpacks == 2);
        CHECK(Get(r.folder / EngineWeightsB::RecordsNames(EngineRules::Kind::Int8, r.number)[0]) == one);
        CHECK(r.number == 1 && !fs::exists(cacheOne / "int8_set2.bin"));
        // only the list changed in the weights set (another blend weight): other weights to the plugin, so another
        // folder and another number
        const int before = r.number;
        Put(weights / "One" / listName, list);
        r = {};
        r = start(fourth);
        CHECK(r.state == WeightsBState::InUse && r.number != before && r.folder == cacheOf(one, list) &&
              Get(r.folder / ("int8_set" + std::to_string(r.number) + ".txt")) == list && !fs::exists(cacheOne));
        Put(weights / "One" / listName, otherBlend);
        // a newer version of the same weights set replaces the older unpacked one, but not while a game runs that one
        const Bytes newer = Records(200000, 9);
        Put(weights / "One" / diffName, Diff(stock, newer));
        {
            const auto otherGame = r;
            r = start(fourth);
            CHECK(r.state == WeightsBState::InUse && r.unpacked && r.folder == cacheOf(newer, otherBlend));
            CHECK(Get(otherGame.folder / EngineWeightsB::RecordsNames(EngineRules::Kind::Int8, otherGame.number)[0]) == one &&
                  fs::exists(otherGame.folder / ("int8_set" + std::to_string(otherGame.number) + ".txt")) &&
                  fs::exists(otherGame.folder / "modelB_i8.plan"));
        }
        r = start(fourth); // that game ended: gone the next time the set is used
        CHECK(!r.unpacked && !fs::exists(cacheOf(one, list)) &&
              Get(r.folder / EngineWeightsB::RecordsNames(EngineRules::Kind::Int8, r.number)[0]) == newer);
        r = {};
        Put(weights / "One" / diffName, goodDiff);
        fs::remove_all(cache, ec);
        // damaged files cost no number, however many are tried
        {
            EngineRules::WeightsBNumbers numbers;
            for (unsigned i = 0; i < 8; ++i)
            {
                Bytes broken = Diff(stock, Records(200000, 20 + i));
                for (size_t at = WeightsDiff::kHeaderSize; at < broken.size(); ++at)
                    broken[at] ^= 0xA5;
                Put(weights / "Broken" / diffName, broken);
                Put(weights / "Broken" / listName, list);
                EngineWeightsB::Job other = MakeJob(os, set, "Broken");
                EngineRules::VerifiedSets verified;
                CHECK(EngineWeightsB::Prepare(other, numbers, verified, cancel).state == WeightsBState::Damaged);
            }
            r = start(numbers);
            CHECK(r.state == WeightsBState::InUse && r.number == 1);
            r = {};
            fs::remove_all(cache, ec);
        }
        // the kernel set's own files cannot be read: that is what it says, not "disk full"
        {
            const fs::path ownList = job.ownDir / "int8_set3.txt";
            fs::remove(ownList, ec);
            EngineRules::WeightsBNumbers numbers;
            CHECK(start(numbers).state == WeightsBState::OwnUnreadable);
            Put(ownList, list);
            Put(job.ownDir / "int8_set3.bin", a);
            CHECK(start(numbers).state == WeightsBState::OwnUnreadable && !fs::exists(cacheOne));
            Put(job.ownDir / "int8_set3.bin", stock);
        }
        // two at once on one folder, with their own numbers and checks: both run it, one after the other in one
        // process and really side by side as two games
        {
            EngineRules::WeightsBNumbers numbersA, numbersB;
            EngineWeightsB::Result ra, rb;
            const WeightsDiff::Unpack slow = [](const unsigned char* p, size_t n, unsigned char* out, size_t size)
            {
                Sleep(200);
                return WeightsDiff::UnpackLzms(p, n, out, size);
            };
            const auto game = [&](EngineRules::WeightsBNumbers& numbers, EngineWeightsB::Result& result)
            {
                EngineRules::VerifiedSets verified;
                result = EngineWeightsB::Prepare(job, numbers, verified, cancel, slow);
            };
            std::thread ta([&] { game(numbersA, ra); }), tb([&] { game(numbersB, rb); });
            ta.join();
            tb.join();
            for (const auto* game1 : { &ra, &rb })
                CHECK(game1->state == WeightsBState::InUse && game1->hold &&
                      Get(game1->folder / EngineWeightsB::RecordsNames(EngineRules::Kind::Int8, game1->number)[0]) == one);
            ra = {};
            rb = {};
            for (int round = 0; round < 5; ++round)
            {
                fs::remove_all(cache, ec);
                PROCESS_INFORMATION games[2] {};
                wchar_t exe[MAX_PATH] {};
                GetModuleFileNameW(nullptr, exe, MAX_PATH);
                for (auto& p : games)
                {
                    std::wstring line = L"\"" + std::wstring(exe) + L"\" child \"" + os.wstring() + L"\" \"" +
                                        std::wstring(set.begin(), set.end()) + L"\"";
                    STARTUPINFOW si { sizeof(si) };
                    CHECK(CreateProcessW(nullptr, line.data(), nullptr, nullptr, FALSE, 0, nullptr, nullptr, &si, &p));
                }
                for (auto& p : games)
                {
                    DWORD code = 99;
                    if (WaitForSingleObject(p.hProcess, 20000) != WAIT_OBJECT_0)
                        TerminateProcess(p.hProcess, 98);
                    GetExitCodeProcess(p.hProcess, &code);
                    if (code != 0)
                        printf("  game ended with %lu\n", code);
                    CHECK(code == 0);
                    CloseHandle(p.hThread);
                    CloseHandle(p.hProcess);
                }
                bool leftovers = false;
                for (const auto& f : fs::directory_iterator(cacheOne, ec))
                    leftovers = leftovers || f.path().extension() == ".tmp";
                CHECK(!leftovers);
            }
            fs::remove_all(cache, ec);
        }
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
        // the records are there and good, but another program has them open for writing: that is what it says
        {
            EngineRules::WeightsBNumbers numbers;
            r = start(numbers);
            const fs::path records = cacheOne / "int8_set1.bin";
            CHECK(r.state == WeightsBState::InUse && fs::exists(records));
            r = {};
            const int before = unpacks;
            // sharing everything, or nothing at all: a file that cannot be read is not a damaged one
            for (const DWORD share : { (DWORD) (FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE), (DWORD) 0 })
            {
                HANDLE other = CreateFileW(records.c_str(), GENERIC_READ | GENERIC_WRITE, share, nullptr, OPEN_EXISTING,
                                           0, nullptr);
                CHECK(other != INVALID_HANDLE_VALUE);
                r = start(numbers);
                CHECK(r.state == WeightsBState::CannotOpen && !r.unpacked && unpacks == before);
                CloseHandle(other);
                CHECK(Get(records) == one);
                r = start(numbers);
                CHECK(r.state == WeightsBState::InUse && !r.unpacked && unpacks == before);
                r = {};
            }
            // the name of another number is the one in use: the same words
            Put(cacheOne / "int8_set2.bin", one);
            EngineRules::WeightsBNumbers taken;
            CHECK(taken.Assign(set, 3, "other") == 1);
            HANDLE other = CreateFileW((cacheOne / "int8_set2.bin").c_str(), GENERIC_READ, 0, nullptr, OPEN_EXISTING, 0,
                                       nullptr);
            r = start(taken);
            CHECK(r.state == WeightsBState::CannotOpen && unpacks == before);
            CloseHandle(other);
            r = {};
            fs::remove_all(cache, ec);
        }
        // two kernel sets with the same own records and another plan: a folder each, with its own plan, and neither
        // takes the other's away
        {
            const fs::path otherOwn = os / "other_own";
            const Bytes otherPlan = Text("another plan");
            Put(otherOwn / "modelB_i8.plan", otherPlan);
            Put(otherOwn / "int8_set3.bin", stock);
            Put(otherOwn / "int8_set3.txt", list);
            EngineWeightsB::Job other = job;
            other.ownDir = otherOwn;
            other.kernelSet = "INT8 (RTX 20)";
            EngineRules::WeightsBNumbers numbers;
            EngineRules::VerifiedSets verified;
            const fs::path here = start(numbers).folder;
            const fs::path there = EngineWeightsB::Prepare(other, numbers, verified, cancel).folder;
            CHECK(!here.empty() && !there.empty() && here != there);
            CHECK(Get(here / "modelB_i8.plan") == plan && Get(there / "modelB_i8.plan") == otherPlan);
            CHECK(!start(numbers).unpacked);
            fs::remove_all(cache, ec);
        }
        // The clean-up only ever touches folders the cache made. Beside them: links to a folder outside under every kind
        // of name, a copy the player made, a file named like a folder; and one of an earlier version, which goes.
        {
            const fs::path outside = os / "outside";
            const auto fill = [&](const fs::path& dir)
            {
                for (const char* file : { "int8_set1.bin", "int8_set3.bin", "int8_set3.txt", "modelB_i8.plan",
                                          "int8_set1.bin.1.2.tmp", "my.tmp" })
                    Put(dir / file, a);
                Put(dir / EngineWeightsB::kMadeFor, Text("One\n" + EngineRules::Hex8(Crc(stock)) + "\n" +
                                                         EngineRules::Hex8(Crc(plan)) + "\n")); // (as for One: RemoveOlder)
                for (const auto& f : fs::directory_iterator(dir))
                    fs::last_write_time(f.path(), fs::file_time_type::clock::now() - std::chrono::hours(24 * 90), ec);
            };
            const auto whole = [&](const fs::path& dir)
            {
                for (const char* file : { "int8_set1.bin", "int8_set3.bin", "int8_set3.txt", "modelB_i8.plan",
                                          "int8_set1.bin.1.2.tmp", "my.tmp", EngineWeightsB::kMadeFor })
                    if (!fs::exists(dir / file))
                        return false;
                return true;
            };
            const auto link = [&](const fs::path& at, const fs::path& target)
            {
                const std::string line = "mklink /J \"" + at.string() + "\" \"" + target.string() + "\" >nul 2>&1";
                system(line.c_str());
                const bool made = EngineWeightsB::IsLink(at);
                if (!made)
                    printf("  SKIPPED: this PC cannot make a junction (%s)\n", at.string().c_str());
                return made;
            };
            // Which reparse points are links: the tags, and a real one that is none
            for (const DWORD tag : { (DWORD) IO_REPARSE_TAG_SYMLINK, (DWORD) IO_REPARSE_TAG_MOUNT_POINT })
                CHECK(EngineWeightsB::IsLinkTag(tag));
            for (const DWORD tag : { (DWORD) IO_REPARSE_TAG_CLOUD, (DWORD) IO_REPARSE_TAG_CLOUD_6,
                                     (DWORD) IO_REPARSE_TAG_ONEDRIVE, (DWORD) IO_REPARSE_TAG_DEDUP,
                                     (DWORD) IO_REPARSE_TAG_WOF })
                CHECK(!EngineWeightsB::IsLinkTag(tag));
            {
                const fs::path synced = cache / "modelB_0000001A_0000001B";
                fs::create_directories(synced, ec);
                REPARSE_GUID_DATA_BUFFER tagged {};
                tagged.ReparseTag = 0x1234; // (no vendor's; not a link)
                tagged.ReparseGuid = { 0x5d1f0c2a, 0x7b1e, 0x4d3c, { 1, 2, 3, 4, 5, 6, 7, 8 } };
                HANDLE h = CreateFileW(synced.c_str(), GENERIC_WRITE, 0, nullptr, OPEN_EXISTING,
                                       FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
                DWORD n = 0;
                const bool made = DeviceIoControl(h, FSCTL_SET_REPARSE_POINT, &tagged,
                                                  REPARSE_GUID_DATA_BUFFER_HEADER_SIZE, nullptr, 0, &n, nullptr) != 0;
                CloseHandle(h);
                if (made)
                {
                    CHECK((GetFileAttributesW(synced.c_str()) & FILE_ATTRIBUTE_REPARSE_POINT) != 0);
                    CHECK(!EngineWeightsB::IsLink(synced) && EngineWeightsB::IsCacheFolder(synced));
                }
                else
                    printf("  SKIPPED: this drive takes no other reparse point\n");
                CHECK(RemoveDirectoryW(synced.c_str()));
            }
            // A junction whose maker still has it open: a link from the first moment
            {
                const fs::path fresh = cache / "modelB_0000002A_0000002B";
                fs::create_directories(fresh, ec);
                const std::wstring target = L"\\??\\" + fs::absolute(os).wstring();
                const WORD bytes = (WORD) (target.size() * sizeof(wchar_t));
                // REPARSE_DATA_BUFFER of a mount point: tag, length, 0, then where the two names are, then the names
                std::vector<BYTE> data(16 + bytes + 4);
                const DWORD tag = IO_REPARSE_TAG_MOUNT_POINT;
                const WORD fields[] = { (WORD) (data.size() - 8), 0, 0, bytes, (WORD) (bytes + 2), 0 };
                memcpy(data.data(), &tag, 4);
                memcpy(data.data() + 4, fields, sizeof(fields));
                memcpy(data.data() + 16, target.data(), bytes);
                HANDLE h = CreateFileW(fresh.c_str(), GENERIC_WRITE, 0, nullptr, OPEN_EXISTING,
                                       FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
                DWORD n = 0;
                if (DeviceIoControl(h, FSCTL_SET_REPARSE_POINT, data.data(), (DWORD) data.size(), nullptr, 0, &n, nullptr))
                    CHECK(EngineWeightsB::IsLink(fresh) && !EngineWeightsB::IsCacheFolder(fresh));
                else
                    printf("  SKIPPED: this drive takes no junction (error %lu)\n", GetLastError());
                CloseHandle(h);
                CHECK(RemoveDirectoryW(fresh.c_str()) && fs::exists(os));
            }
            fill(outside);
            const fs::path linked = cache / "modelB_00000001_00000002_00000003", linkedOld = cache / "modelB_0000000A_0000000B";
            const fs::path copy = cache / "modelB_my backup", old = cache / "modelB_0000000C_0000000d";
            const fs::path nearly = cache / "modelB_0000000C_0000000d_1234567", file = cache / "modelB_0000000E_0000000F";
            fill(copy);
            fill(old);
            fill(nearly);
            Put(file, a);
            // names of the right length that are none of the cache's
            std::vector<fs::path> others;
            for (const char* name : { "modelB_0000000C_0000000G", "modelB_player_copy_of_it", "modelB_0000000C-0000000D",
                                      "modelB_0000000C_0000000D_my_copyy" })
                fill(others.emplace_back(cache / name));
            const auto othersWhole = [&] { return std::all_of(others.begin(), others.end(), whole); };
            for (const fs::path& dir : others)
                CHECK((dir.filename().string().size() == 24 || dir.filename().string().size() == 33) &&
                      !EngineWeightsB::IsCacheFolder(dir));
            // a link in the place of one of our files
            const fs::path linkedFile = old / "int8_set2.bin";
            const bool links = link(linked, outside) && link(linkedOld, outside) && link(linkedFile, outside);
            CHECK(!EngineWeightsB::IsCacheFolder(linked) && !EngineWeightsB::IsCacheFolder(copy) &&
                  !EngineWeightsB::IsCacheFolder(nearly) && !EngineWeightsB::IsCacheFolder(file) &&
                  EngineWeightsB::IsCacheFolder(old));
            EngineRules::WeightsBNumbers numbers;
            r = start(numbers);
            CHECK(r.state == WeightsBState::InUse);
            CHECK(whole(outside) && whole(copy) && whole(nearly) && Get(file) == a);
            CHECK(!links || (fs::exists(linked) && fs::exists(linkedOld) && fs::exists(linkedFile)));
            CHECK(othersWhole());
            // the old one lost our files and kept the player's, so the folder stays
            CHECK(!fs::exists(old / "int8_set1.bin") && !fs::exists(old / "int8_set1.bin.1.2.tmp") &&
                  fs::exists(old / "my.tmp"));
            // asked for by name
            for (const fs::path& dir : { linked, copy, nearly, file })
            {
                EngineWeightsB::RemoveCacheFolder(dir);
                EngineWeightsB::RemoveLeftovers(dir);
            }
            CHECK(whole(outside) && whole(copy) && whole(nearly) && Get(file) == a);
            r = {};
            // The very folder of a set is a link: not used, nothing in it touched
            fs::remove_all(cacheOne, ec);
            if (links && link(cacheOne, outside))
            {
                EngineRules::WeightsBNumbers fresh;
                r = start(fresh);
                CHECK(r.state == WeightsBState::Linked && whole(outside) && Get(outside / "int8_set1.bin") == a);
                CHECK(RemoveDirectoryW(cacheOne.c_str()));
                // ... and one that turns up there while the records are being unpacked: nothing is written through it
                const auto entries = [&]
                { return std::distance(fs::directory_iterator(outside), fs::directory_iterator()); };
                const auto entriesBefore = entries();
                const auto time = fs::last_write_time(outside / EngineWeightsB::kMadeFor);
                EngineRules::VerifiedSets verified;
                bool made = false;
                r = EngineWeightsB::Prepare(job, fresh, verified, cancel,
                                            [&](const unsigned char* p, size_t n, unsigned char* out, size_t size)
                                            {
                                                made = link(cacheOne, outside);
                                                return WeightsDiff::UnpackLzms(p, n, out, size);
                                            });
                CHECK(made && r.state == WeightsBState::Linked && !r.unpacked);
                CHECK(whole(outside) && entries() == entriesBefore && Get(outside / "int8_set1.bin") == a &&
                      fs::last_write_time(outside / EngineWeightsB::kMadeFor) == time);
                CHECK(RemoveDirectoryW(cacheOne.c_str()));
            }
            // The note is a symbolic link: its target keeps its time
            {
                EngineRules::WeightsBNumbers fresh;
                r = start(fresh);
                const fs::path note = cacheOne / EngineWeightsB::kMadeFor, target = outside / EngineWeightsB::kMadeFor;
                fs::remove(note, ec);
                if (CreateSymbolicLinkW(note.c_str(), target.c_str(), SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE))
                {
                    CHECK(EngineWeightsB::IsLink(note));
                    const auto time = fs::last_write_time(target);
                    r = start(fresh);
                    CHECK(r.state == WeightsBState::InUse && fs::last_write_time(target) == time);
                    CHECK(fs::remove(note, ec) && fs::exists(target));
                }
                else
                    printf("  SKIPPED: this user cannot make a symbolic link (error %lu)\n", GetLastError());
                r = {};
            }
            // Damaged records that are a symbolic link in the set's real folder, or a link to nothing: neither they nor
            // their target are deleted, and nothing is unpacked beside them, however often the set is picked
            for (const bool dangling : { false, true })
            {
                const fs::path records = cacheOne / "int8_set1.bin", target = outside / "target.bin";
                fs::remove(records, ec);
                Bytes bad = one;
                bad[100] ^= 1;
                if (!dangling)
                    Put(target, bad);
                if (CreateSymbolicLinkW(records.c_str(), target.c_str(), SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE))
                {
                    const int before = unpacks;
                    for (int i = 0; i < 2; ++i)
                    {
                        EngineRules::WeightsBNumbers fresh;
                        r = start(fresh);
                        CHECK(r.state == WeightsBState::DamagedStays && unpacks == before);
                    }
                    CHECK(EngineWeightsB::IsLink(records) && (dangling || Get(target) == bad));
                    // the link deleted, as the sentence says: it runs
                    CHECK(DeleteFileW(records.c_str()));
                    EngineRules::WeightsBNumbers fresh;
                    r = start(fresh);
                    CHECK(r.state == WeightsBState::InUse && r.unpacked);
                    r = {};
                }
                else
                    printf("  SKIPPED: this user cannot make a symbolic link (error %lu)\n", GetLastError());
                fs::remove(target, ec);
            }
            // The cache folder is a link to a place that is gone: said before anything is unpacked
            {
                const fs::path gone = os / "gone", lost = os / "lost_cache";
                fs::create_directories(gone, ec);
                if (link(lost, gone))
                {
                    fs::remove(gone, ec);
                    job.cacheRoot = lost;
                    EngineRules::WeightsBNumbers fresh;
                    const int before = unpacks;
                    r = start(fresh);
                    CHECK(r.state == WeightsBState::Linked && unpacks == before && !fs::exists(gone));
                    job.cacheRoot = cache;
                    CHECK(RemoveDirectoryW(lost.c_str()));
                }
            }
            // The cache folder itself is a link: it is used, and never cleaned
            const fs::path realCache = os / "real_cache", linkedCache = os / "linked_cache";
            fill(realCache / "modelB_0000000C_0000000D");
            if (link(linkedCache, realCache))
            {
                EngineWeightsB::Job other = job;
                other.cacheRoot = linkedCache;
                EngineRules::WeightsBNumbers fresh;
                EngineRules::VerifiedSets verified;
                CHECK(EngineWeightsB::Prepare(other, fresh, verified, cancel).state == WeightsBState::InUse);
                CHECK(whole(realCache / "modelB_0000000C_0000000D"));
                // damaged records in it are not deleted through the link either, and nothing is unpacked beside them
                const fs::path records = realCache / cacheOne.filename() / "int8_set1.bin";
                Bytes bad = one;
                bad[100] ^= 1;
                Put(records, bad);
                EngineRules::VerifiedSets again;
                const int before = unpacks;
                r = EngineWeightsB::Prepare(other, fresh, again, cancel,
                                            [&](const unsigned char* p, size_t n, unsigned char* out, size_t size)
                                            {
                                                ++unpacks;
                                                return WeightsDiff::UnpackLzms(p, n, out, size);
                                            });
                CHECK(r.state == WeightsBState::DamagedStays && Get(records) == bad && unpacks == before);
                CHECK(RemoveDirectoryW(linkedCache.c_str()));
            }
            CHECK(othersWhole());
            if (links)
                CHECK(RemoveDirectoryW(linkedFile.c_str()) && RemoveDirectoryW(linked.c_str()) && RemoveDirectoryW(linkedOld.c_str()));
            CHECK(whole(outside));
            fs::remove_all(cache, ec);
        }
        // the unpacked records of sets that are not chosen any more: the four used last stay, none longer than a month,
        // and one that a game runs whatever its age
        {
            const auto name = [](unsigned i) { return "Many" + std::to_string(i); };
            const auto use = [&](unsigned i)
            {
                EngineRules::WeightsBNumbers numbers;
                EngineRules::VerifiedSets verified;
                return EngineWeightsB::Prepare(MakeJob(os, set, name(i).c_str()), numbers, verified, cancel);
            };
            const auto age = [&](const fs::path& dir, int hours)
            {
                fs::last_write_time(dir / EngineWeightsB::kMadeFor,
                                    fs::file_time_type::clock::now() - std::chrono::hours(hours), ec);
                CHECK(!ec);
            };
            std::vector<fs::path> dirs;
            for (unsigned i = 0; i < 7; ++i)
                putSet(name(i).c_str(), Diff(stock, Records(200000, 40 + i)), list);
            const auto running = use(0);
            dirs.push_back(running.folder);
            age(dirs[0], 24 * 60);
            for (unsigned i = 1; i < 6; ++i)
            {
                dirs.push_back(use(i).folder);
                age(dirs[i], 24 * (10 - (int) i));
            }
            fs::create_directories(cache / "something else", ec);
            // 5 again: 5, 4, 3, 2 are the four; 1 is over the bound, 0 is run by a game
            CHECK(!use(5).unpacked);
            CHECK(fs::exists(dirs[5]) && fs::exists(dirs[4]) && fs::exists(dirs[3]) && fs::exists(dirs[2]) &&
                  !fs::exists(dirs[1]));
            CHECK(fs::exists(dirs[0] / "int8_set1.bin") && fs::exists(dirs[0] / "int8_set1.txt") &&
                  fs::exists(dirs[0] / "modelB_i8.plan"));
            CHECK(fs::exists(cache / "something else"));
            // using one makes it the newest
            CHECK(!use(2).unpacked);
            use(6);
            CHECK(fs::exists(dirs[2]) && !fs::exists(dirs[3]));
            // a month without use
            age(dirs[2], 24 * 31);
            age(dirs[5], 24 * 29);
            use(6);
            CHECK(!fs::exists(dirs[2]) && fs::exists(dirs[5]));
        }
        CHECK(WaitFor([&] { fs::remove_all(cache, ec); return !fs::exists(cache); }));
        // cancelled while the unpacker runs: back at once, and nothing half made is left. The unpacker ends later, on
        // its own buffers; the next preparation waits for it.
        {
            static std::atomic<bool> inside { false }, letGo { false };
            const WeightsDiff::Unpack slow = [](const unsigned char* p, size_t n, unsigned char* out, size_t size)
            {
                inside = true;
                WaitFor([] { return letGo.load(); });
                return WeightsDiff::UnpackLzms(p, n, out, size);
            };
            EngineRules::WeightsBNumbers numbers;
            EngineRules::VerifiedSets verified;
            std::thread worker([&] { r = EngineWeightsB::Prepare(job, numbers, verified, cancel, slow); });
            CHECK(WaitFor([] { return inside.load(); }));
            const ULONGLONG t0 = GetTickCount64();
            cancel = true;
            worker.join();
            CHECK(GetTickCount64() - t0 < 1000 && r.cancelled && !fs::exists(cacheOne));
            cancel = false;
            letGo = true;
            r = start(numbers);
            CHECK(r.state == WeightsBState::InUse && r.unpacked && !r.cancelled);
        }
        r = {};
        fs::remove_all(cache, ec);
    }

    // ---- the engine's state: A -> B -> stock, live, as the render thread calls it
    Engine::TestLoader() = StubLoader;
    Engine::SetAdapter("NVIDIA GeForce RTX 5070 Ti", 0x10DE);
    std::atomic<int> unpacks { 0 };
    std::atomic<bool> holdUnpack { false };
    Engine::TestUnpack() = [&](const unsigned char* p, size_t n, unsigned char* out, size_t size)
    {
        ++unpacks;
        WaitFor([&] { return !holdUnpack; });
        return WeightsDiff::UnpackLzms(p, n, out, size);
    };
    // One frame of the render thread, and frames until nothing is being read
    const auto frame = [&](const std::string& name, bool wantsB = true, const std::string& latched = std::string())
    {
        Engine::OnLatch(latched.empty() ? set : latched, root, "", false,
                        { name, name.empty() ? fs::path() : weights / name }, wantsB);
    };
    const auto preparing = []
    {
        std::lock_guard<std::mutex> lock(Engine::S().mutex);
        return Engine::S().preparingB;
    };
    const auto settle = [&](const std::string& name)
    {
        CHECK(WaitFor(
            [&]
            {
                frame(name);
                return !Engine::Checking() && !preparing();
            }));
    };
    const auto choose = [&](const std::string& name)
    {
        frame(name);
        settle(name);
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
        // (nor does the name change it: the records are the same)
        CHECK(Engine::BuiltWeightsB("any", { 1, 2 }).empty());
        CHECK(Engine::Route().PassRunsOnEngine(1) && Engine::Route().PassRunsOnEngine(2));
        CHECK(Engine::Input().modelBReady && Engine::Input().modelBFile.empty() && !Engine::Input().dllFailed);
    };
    choose("");
    isStock();
    CHECK(Engine::WeightsBNow("") == WeightsBState::Stock && !Engine::NeedsRetry());

    // One -> Two -> One -> stock
    const int loadsBefore = g_loads;
    frame("One");
    CHECK(!Engine::Checking()); // the engine set is as it was: every pass runs on
    settle("One");
    CHECK(g_loads == loadsBefore);
    CHECK(Engine::WeightsBNow("One") == WeightsBState::InUse && !Engine::NeedsRetry());
    createB();
    const int numberOne = g_numberB;
    const std::string keyOne = Engine::KeyPart();
    CHECK(fs::path(g_folderB) == cacheOne && numberOne != 3 && numberOne != 0);
    CHECK(Get(fs::path(g_folderB) / EngineWeightsB::RecordsNames(EngineRules::Kind::Int8, numberOne)[0]) == one);
    CHECK(keyOne == "|e=1b|w" + std::to_string(numberOne) + ":" + EngineRules::Hex8(Crc(one)) + "." +
                        EngineRules::Hex8(Crc(otherBlend)));
    CHECK(Engine::WeightsBNow("Two") == WeightsBState::Stock); // the setting moved, the check has not looked yet
    choose("Two");
    createB();
    CHECK(Engine::WeightsBNow("Two") == WeightsBState::InUse && g_numberB != numberOne && g_numberB != 3);
    CHECK(Get(fs::path(g_folderB) / EngineWeightsB::RecordsNames(EngineRules::Kind::Int8, g_numberB)[0]) == two);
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
        // a game start with it: the key the features are built with when the engine is ready is the one that stays
        Engine::Shutdown();
        frame(name);
        CHECK(WaitFor([] { return !Engine::Checking(); }));
        const auto key = [&] { return Engine::BuiltWeightsB(name, { 1, 2 }) + Engine::KeyPart(); };
        const std::string ready = key();
        CHECK(ready == "|e=1b");
        settle(name);
        CHECK(Engine::WeightsBNow(name) == state && key() == ready);
        // a pass on the DLL (Default, on a DLL without the small network) uses the set too: its name counts
        CHECK(Engine::BuiltWeightsB(name, { 2, 0 }) == name && Engine::BuiltWeightsB("x", { 2, 0 }) == "x");
        g_warns = 1;
        choose(name); // looked at once
        CHECK(g_warns == 1);
        // the engine set has nothing to check again; the flip of the switch looks at the file alone, and says nothing
        // when it is the same fault
        const int loads = g_loads;
        CHECK(!Engine::NeedsRetry());
        Engine::RequestRetryB();
        choose(name);
        CHECK(g_warns == 1 && g_loads == loads && Engine::WeightsBNow(name) == state);
        isStock();
    };
    Put(weights / "Fp8" / "WEIGHTS_CC_SMALL_FP8.12345678.diff", a);
    refused("Fp8", WeightsBState::NoFile);
    refused("Missing", WeightsBState::NoFile); // no such folder
    Put(weights / "Other" / EngineRules::WeightsFileName(EngineRules::Kind::Int8, Crc(stock) ^ 1, ".diff"), goodDiff);
    Put(weights / "Other" / EngineRules::WeightsFileName(EngineRules::Kind::Int8, Crc(stock) ^ 1, ".txt"), list);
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

    // The file is put right and the player flips the switch, or picks the entry again: it runs
    putSet("Huge", Diff(stock, Records(200000, 4)), list);
    choose("Huge");
    CHECK(Engine::WeightsBNow("Huge") == WeightsBState::Damaged);
    Engine::RequestRetryB();
    choose("Huge");
    CHECK(Engine::WeightsBNow("Huge") == WeightsBState::InUse && !Engine::NeedsRetry());

    // The player copied a newer file over the set that runs: picking the entry again (or the switch) takes it. The same
    // file again is nothing: no unpacking, the same key.
    choose("One");
    {
        const std::string key = Engine::KeyPart();
        const int before = unpacks, loads = g_loads;
        Engine::RequestRetryB();
        frame("One");
        CHECK(preparing() && Engine::KeyPart() == key && Engine::BuiltWeightsB("One", { 2 }).empty());
        settle("One");
        CHECK(unpacks == before && Engine::KeyPart() == key && Engine::WeightsBNow("One") == WeightsBState::InUse);
        const Bytes newer = Records(200000, 30);
        Put(weights / "One" / diffName, Diff(stock, newer));
        choose("One");
        CHECK(Engine::KeyPart() == key); // nobody asked
        Engine::RequestRetryB();
        choose("One");
        createB();
        CHECK(unpacks == before + 1 && Engine::KeyPart() != key && g_loads == loads &&
              Get(fs::path(g_folderB) / EngineWeightsB::RecordsNames(EngineRules::Kind::Int8, g_numberB)[0]) == newer);
        Put(weights / "One" / diffName, goodDiff);
        Engine::RequestRetryB();
        choose("One");
        CHECK(Engine::KeyPart() == key);
        Engine::WeightsBNumbers() = {}; // (the numbers of the sets before are not needed any more)
    }

    // The switch was flipped while no pass ran Model B: the look is still owed when one does
    {
        putSet("Owed", flipped, list);
        choose("Owed");
        CHECK(Engine::WeightsBNow("Owed") == WeightsBState::Damaged);
        putSet("Owed", goodDiff, list);
        frame("Owed", false);
        Engine::RequestRetryB();
        frame("Owed", false);
        frame("Owed", false);
        choose("Owed");
        CHECK(Engine::WeightsBNow("Owed") == WeightsBState::InUse);
        // A flip that has the whole set checked again looks at the weights set once, not twice
        putSet("Owed2", flipped, list);
        const int before = unpacks;
        Engine::RequestRetryB();
        Engine::OnLatch(set, root, "", true, { "Owed2", weights / "Owed2" });
        choose("Owed2");
        choose("Owed2");
        CHECK(Engine::WeightsBNow("Owed2") == WeightsBState::Damaged && unpacks == before + 1);
        Engine::WeightsBNumbers() = {};
    }

    // Only the list of the weights set changed: another key and other weights to the plugin
    choose("One");
    createB();
    {
        const std::string key = Engine::KeyPart();
        const int number = g_numberB;
        choose("");
        Put(weights / "One" / listName, list);
        choose("One");
        createB();
        CHECK(Engine::KeyPart() != key && g_numberB != number && Get(fs::path(g_folderB) /
              ("int8_set" + std::to_string(g_numberB) + ".txt")) == list);
        choose("");
        Put(weights / "One" / listName, otherBlend);
    }

    // No pass runs Model B on the engine: nothing is unpacked. It is picked up when one does.
    {
        putSet("Later", Diff(stock, Records(200000, 5)), list);
        const int before = unpacks;
        for (int i = 0; i < 20; ++i)
        {
            frame("Later", false);
            CHECK(!preparing() && !Engine::Checking());
            Sleep(1);
        }
        CHECK(unpacks == before && Engine::WeightsBNow("Later") == WeightsBState::Stock);
        choose("Later");
        CHECK(unpacks == before + 1 && Engine::WeightsBNow("Later") == WeightsBState::InUse);
        // ... the same at the first look at the set
        putSet("Later2", Diff(stock, Records(200000, 6)), list);
        Engine::Shutdown();
        frame("Later2", false);
        CHECK(WaitFor([] { return !Engine::Checking(); }));
        frame("Later2", false);
        CHECK(unpacks == before + 1 && !preparing());
        isStock();
        choose("Later2");
        CHECK(unpacks == before + 2 && Engine::WeightsBNow("Later2") == WeightsBState::InUse);
    }

    // While a set is unpacked both models run on as they are, with the key they were built with
    {
        choose("Two"); // (still in the cache below)
        choose("One");
        createB();
        const std::string key = Engine::KeyPart();
        const std::wstring folder = g_folderB;
        const int unpacksBefore = unpacks;
        // (all numbers are spent)
        for (int i = 0; i < 7; ++i)
            Engine::WeightsBNumbers().Assign(set, 3, "taken" + std::to_string(i));
        putSet("Held", Diff(stock, Records(200000, 7)), list);
        choose("Held");
        CHECK(Engine::WeightsBNow("Held") == WeightsBState::NoNumber && unpacks == unpacksBefore);
        choose("One");
        Engine::WeightsBNumbers() = {};
        holdUnpack = true;
        frame("Held");
        CHECK(WaitFor(
            [&]
            {
                frame("Held");
                return Engine::WeightsBNow("Held") == WeightsBState::Reading;
            }));
        CHECK(!Engine::Checking() && preparing() && Engine::KeyPart() == key &&
              Engine::BuiltWeightsB("Held", { 1, 2 }).empty());
        createB();
        CHECK(g_folderB == folder && Engine::Route().PassRunsOnEngine(1) && Engine::Route().PassRunsOnEngine(2));
        // another choice meanwhile: this one is let go of at once
        const ULONGLONG t0 = GetTickCount64();
        frame("Two");
        CHECK(GetTickCount64() - t0 < 1000 && Engine::KeyPart() == key);
        settle("Two");
        CHECK(Engine::WeightsBNow("Two") == WeightsBState::InUse && Engine::KeyPart() != key);
        holdUnpack = false;
        choose("Held");
        CHECK(Engine::WeightsBNow("Held") == WeightsBState::InUse && Engine::KeyPart() != key);
    }
    // Before a file for this set is found nothing says that one is being read
    {
        g_holdLoader = true;
        Engine::Shutdown();
        Engine::Verified().Clear(); // (or the check is over at once)
        frame("One");
        CHECK(Engine::Checking() && Engine::WeightsBNow("One") == WeightsBState::Stock);
        g_holdLoader = false;
        settle("One");
    }

    // The plugin does not start with the unpacked records: the kernel set's own in the same create, Model A untouched
    {
        g_failUnder = cache.wstring();
        choose("Two");
        CHECK(Engine::WeightsBNow("Two") == WeightsBState::InUse);
        createB(); // (the engine's, or this fails)
        CHECK(fs::path(g_folderB) == root / set / "modelB" && g_numberB == 3);
        CHECK(Engine::WeightsBNow("Two") == WeightsBState::CannotStart && Engine::KeyPart() == "|e=1b|wf");
        CHECK(Engine::Route().PassRunsOnEngine(1) && Engine::Route().PassRunsOnEngine(2) && !Engine::NeedsRetry());
        createB();
        CHECK(g_numberB == 3); // not tried again by itself
        g_failUnder.clear();
        Engine::RequestRetryB();
        choose("Two");
        createB();
        CHECK(Engine::WeightsBNow("Two") == WeightsBState::InUse && g_numberB != 3 && Engine::KeyPart() != "|e=1b|wf");
    }

    // A game start (or another kernel set) with a set that is not unpacked yet: the engine runs, both models, on the
    // kernel set's own records until it is. Never on the render thread.
    {
        putSet("Start", Diff(stock, Records(200000, 31)), list);
        Engine::Shutdown();
        holdUnpack = true;
        const int before = unpacks;
        const ULONGLONG t0 = GetTickCount64();
        frame("Start");
        CHECK(GetTickCount64() - t0 < 1000);
        CHECK(WaitFor(
            [&]
            {
                frame("Start");
                return unpacks == before + 1;
            }));
        CHECK(!Engine::Checking() && preparing() && Engine::BuiltWeightsB("Start", { 2 }).empty());
        CHECK(Engine::WeightsBNow("Start") == WeightsBState::Reading);
        isStock();
        holdUnpack = false;
        settle("Start");
        createB();
        CHECK(Engine::WeightsBNow("Start") == WeightsBState::InUse && g_numberB != 3);
    }

    // Picked again while it is being unpacked (the player put a newer file there meanwhile): looked at again after it
    {
        Engine::WeightsBNumbers() = {};
        const Bytes newer = Records(200000, 33);
        putSet("Again", Diff(stock, Records(200000, 32)), list);
        holdUnpack = true;
        const int before = unpacks;
        frame("Again");
        CHECK(WaitFor([&] { return unpacks == before + 1; }));
        Put(weights / "Again" / diffName, Diff(stock, newer));
        Engine::RequestRetryB();
        frame("Again");
        frame("Again");
        holdUnpack = false;
        settle("Again");
        createB();
        CHECK(unpacks == before + 2 && Get(fs::path(g_folderB) / EngineWeightsB::RecordsNames(EngineRules::Kind::Int8, g_numberB)[0]) == newer);
    }
    // The pass moved to Preset A while its set was being unpacked: the key stays until a pass runs Model B again
    {
        choose("");
        const std::string key = Engine::KeyPart();
        putSet("Away", Diff(stock, Records(200000, 34)), list);
        frame("Away");
        CHECK(WaitFor([] { return Engine::S().doneB.load(); }));
        for (int i = 0; i < 5; ++i)
        {
            frame("Away", false);
            CHECK(Engine::KeyPart() == key);
        }
        const int before = unpacks;
        choose("Away");
        CHECK(Engine::WeightsBNow("Away") == WeightsBState::InUse && Engine::KeyPart() != key && unpacks == before);
        // ... and one the player has moved on from is never used
        choose("");
        putSet("Away2", Diff(stock, Records(200000, 35)), list);
        frame("Away2");
        CHECK(WaitFor([] { return Engine::S().doneB.load(); }));
        frame("");
        CHECK(Engine::KeyPart() == key && !preparing());
        isStock();
        // ... nor when the player moved on to another set
        putSet("Away3", Diff(stock, Records(200000, 36)), list);
        frame("Away3");
        CHECK(WaitFor([] { return Engine::S().doneB.load(); }));
        const fs::path waiting = Engine::S().resultB.folder;
        holdUnpack = true;
        putSet("Next", Diff(stock, Records(200000, 37)), list);
        frame("Next");
        CHECK(Engine::KeyPart() == key && preparing());
        holdUnpack = false;
        settle("Next");
        const std::string keyNext = Engine::KeyPart();
        CHECK(Engine::WeightsBNow("Next") == WeightsBState::InUse && keyNext != key);
        // While no pass runs Model B it goes too, and its file with it: another set, or none
        for (const char* name : { "Two", "" })
        {
            frame("Away3");
            CHECK(WaitFor([] { return Engine::S().doneB.load(); }));
            const fs::path records = waiting / EngineWeightsB::RecordsNames(EngineRules::Kind::Int8, Engine::S().resultB.number)[0];
            CHECK(Engine::S().resultB.folder == waiting && !DeleteFileW(records.c_str()));
            frame("Away3", false);
            CHECK(!DeleteFileW(records.c_str()));
            frame(name, false);
            CHECK(!preparing() && DeleteFileW(records.c_str()) && Engine::KeyPart() == keyNext);
            frame("Away3", false); // back again, still without such a pass: nothing is said about it
            CHECK(Engine::WeightsBNow("Away3") == WeightsBState::Stock);
        }
        // and it is looked at anew when a pass wants it
        choose("Away3");
        CHECK(Engine::WeightsBNow("Away3") == WeightsBState::InUse && Engine::KeyPart() != keyNext);
        // the kernel set's own weights picked meanwhile: those run
        frame("Next");
        CHECK(WaitFor([] { return Engine::S().doneB.load(); }));
        frame("", false);
        choose("");
        CHECK(Engine::KeyPart() == key);
        isStock();
    }
    // A plugin that cannot run Model B: nothing is unpacked for it, nothing is said
    {
        g_hasB = false;
        putSet("Old", Diff(stock, Records(200000, 8)), list);
        const int before = unpacks;
        Engine::Shutdown();
        choose("Old");
        CHECK(Engine::Input().modelBOld && unpacks == before && Engine::WeightsBNow("Old") == WeightsBState::Stock);
        CHECK(!Engine::ModelBNow("Old").usable);
        g_hasB = true;
    }
    // On a set without Model B, or a card that cannot run the set, a Preset B weights set moves nothing
    {
        const std::string nv = "NVFP4 (RTX 50)";
        Put(os / "nvfp4" / "a.bin", a);
        Put(root / nv / "set.txt",
            Text("format=2\r\nname=" + nv + "\r\nengine=nvfp4\r\nengine_dll=nr_engine.dll\r\nfiles_from=nvfp4\r\n"
                 "host_version=v0.10.3.2\r\nweights.Original=0\r\nfile.1=a.bin|" + std::to_string(a.size()) + "|" +
                 EngineRules::Hex8(Crc(a)) + "\r\n"));
        frame("One", true, nv);
        CHECK(WaitFor([] { return !Engine::Checking(); }));
        const int loads = g_loads;
        for (const char* name : { "Two", "One", "", "Two" })
        {
            frame(name, true, nv);
            CHECK(!Engine::Checking() && !preparing());
        }
        CHECK(g_loads == loads && Engine::KeyPart() == "|e=1" && !Engine::ModelBNow("Two").usable);
        CHECK(Engine::BuiltWeightsB("Two", { 1, 2 }) == "Two"); // the DLL's file: the forwarder's key moves at once
        Engine::SetAdapter("NVIDIA GeForce RTX 2070", 0x10DE);
        frame("One");
        g_warns = 0;
        for (const char* name : { "Two", "One", "", "Two" })
            frame(name);
        CHECK(g_warns == 0 && g_loads == loads && !Engine::Checking() && !Engine::ModelBNow("Two").usable);
        Engine::SetAdapter("NVIDIA GeForce RTX 5070 Ti", 0x10DE);
        Engine::Shutdown();
    }

    // The set's own Model B is damaged: today's line for it, nothing about the weights set, Model A runs
    Bytes damaged = stock;
    damaged[1] ^= 1;
    Sleep(30);
    Put(root / set / "modelB" / "int8_set3.bin", damaged);
    Engine::Shutdown();
    choose("One");
    CHECK(Engine::Input().modelBFile == "int8_set3.bin" && Engine::WeightsBNow("One") == WeightsBState::Stock);
    CHECK(Engine::Route().PassRunsOnEngine(1) && !Engine::Route().PassRunsOnEngine(2) && Engine::KeyPart() == "|e=1");

    Engine::Shutdown();
    Engine::TestLoader() = nullptr;
    Engine::TestUnpack() = nullptr;
    fs::remove_all(os, ec);
    printf(failures ? "nr_engine_weights_b_smoke: %d FAILED\n" : "nr_engine_weights_b_smoke: OK\n", failures);
    return failures ? 1 : 0;
}
