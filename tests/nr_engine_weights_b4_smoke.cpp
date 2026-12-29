// x64 MSVC: cl /std:c++20 /EHsc /W4 /O2 /I. /IOptiScaler tests/nr_engine_weights_b4_smoke.cpp cabinet.lib
// [DlssNr] WeightsSetB on an NVFP4 engine set (OptiScaler/dlssnr/DlssNr_EngineWeightsB.h, driven by DlssNr_Engine.h):
// what is different from INT8, where the plugin reads one file of records (nr_engine_weights_b_smoke.cpp has everything
// that is the same). Here a weights set's file rebuilds four, with two lists: all of them are used, checked, linked,
// held and cleaned up together, and a half of them is never taken for the whole.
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

#include <array>
#include <cstdio>
#include <functional>

namespace fs = std::filesystem;
using namespace DlssNr;
using Bytes = std::vector<unsigned char>;
using EngineRules::Kind;
using State = EngineRules::WeightsBState;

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
static std::wstring g_failUnder;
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
    plugin.create = StubCreate;
    plugin.evaluate = StubEval;
    plugin.release = StubRelease;
    plugin.configure = StubConfigure;
    plugin.configureB = StubConfigureB;
    plugin.modelBKinds = [] { return 3; };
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

// The four .bin files of one set of records, of the sizes below (they differ, and none is a round number)
constexpr size_t kSizes[4] = { 120001, 37003, 20011, 19001 };
using Four = std::array<Bytes, 4>;
static Four Records(unsigned seed)
{
    Four four;
    unsigned x = 12345;
    for (size_t f = 0; f < 4; ++f)
        for (size_t i = 0; i < kSizes[f]; ++i)
        {
            x = x * 1664525u + 1013904223u;
            four[f].push_back((unsigned char) ((x >> 24) + (i % 5 == 0 ? seed : 0)));
        }
    return four;
}
static Bytes Joined(const Four& four)
{
    Bytes all;
    for (const Bytes& part : four)
        all.insert(all.end(), part.begin(), part.end());
    return all;
}
static const char* const kStems[4] = { "fp8b_set", "ffn4b_set", "split4b_set", "vit4b_set" };
static std::string Bin(int part, int number) { return kStems[part] + std::to_string(number) + ".bin"; }
static bool Has(const fs::path& dir, int number, const Four& four)
{
    for (int i = 0; i < 4; ++i)
        if (Get(dir / Bin(i, number)) != four[i])
            return false;
    return true;
}

static std::string Ffn(const char* scale)
{
    return std::string("kernels stages 2 steps 2\nblock 0 w1 0 w2 16 gain 32 tx ") + scale +
           " out1 0x39800000 th 0x3f800000 out2 0x38800000\nsmall_direct max_tokens 640 file k.cubin\n";
}
static std::string Fp8List(const char* blend)
{
    return std::string("evaluation 2\nblendweight ") + blend + "\nlaunch 1 name a offset 0 bytes 60000\n" +
           "launch 2 name b offset 60032 bytes 59969\n";
}
static std::string Head()
{
    return "nvfp4b 1\npart fp8 120001\npart ffn 37003\npart split 20011\npart vit 19001\n";
}
static Bytes SetText(const std::string& fp8, const std::string& ffn)
{
    return Text(Head() + "[fp8.txt]\n" + fp8 + "[ffn.txt]\n" + ffn);
}

int main(int argc, char** argv)
{
    std::error_code ec;
    const fs::path os = argc == 4 ? fs::path(argv[2]) : fs::temp_directory_path() / "nr_engine_weights_b4_smoke";
    const fs::path root = os / "nr_kernels", weights = os / "nr_weights", cache = root / "cache";
    const std::string set = "NVFP4 (RTX 50)";
    const auto makeJob = [&](const char* name)
    {
        EngineWeightsB::Job job;
        job.choice = { name, weights / name };
        job.ownDir = root / set / "modelB";
        job.cacheRoot = cache;
        job.kernelSet = set;
        const Bytes text = Get(root / set / "set.txt");
        const auto manifest = EngineRules::ParseManifest(std::string_view((const char*) text.data(), text.size()));
        job.kind = manifest.kind;
        job.stockNumber = manifest.modelB;
        job.stock = EngineRules::OwnRecordsOf(manifest);
        return job;
    };
    std::atomic<bool> cancel { false };
    if (argc == 4) // "child <folder> <set>": a game of its own on the same folder
    {
        EngineRules::WeightsBNumbers numbers;
        EngineRules::VerifiedSets verified;
        const auto r = EngineWeightsB::Prepare(makeJob(argv[3]), numbers, verified, cancel);
        if (r.state != State::InUse || !r.hold)
        {
            printf("  child: state %d, %s\n", (int) r.state, r.detail.c_str());
            return 2;
        }
        Sleep(200);
        return Has(r.folder, r.number, Records(1)) ? 0 : 3;
    }
    fs::remove_all(os, ec);

    const Bytes a = Text("twelve bytes"), plan = Text("the plan");
    const Four stock = Records(0), one = Records(1), two = Records(2);
    const std::string ownFp8 = Fp8List("3A23"), ownFfn = Ffn("0x3f800000");
    Put(os / "nvfp4" / "b.bin", a);
    std::string manifest = "format=2\r\nname=" + set +
                           "\r\nengine=nvfp4\r\nengine_dll=nr_engine.dll\r\nfiles_from=nvfp4\r\n"
                           "host_version=v0.10.3.2\r\nweights.Original=0\r\nfile.1=b.bin|" +
                           std::to_string(a.size()) + "|" + EngineRules::Hex8(Crc(a)) + "\r\npackb.1=fp8/k.bin|" +
                           std::to_string(a.size()) + "|" + EngineRules::Hex8(Crc(a)) + "\r\nmodel_b=3\r\n";
    Put(os / "nvfp4" / "fp8" / "k.bin", a);
    int line = 0;
    const auto own = [&](const std::string& name, const Bytes& data)
    {
        Put(root / set / "modelB" / name, data);
        manifest += "fileb." + std::to_string(++line) + "=modelB/" + name + "|" + std::to_string(data.size()) + "|" +
                    EngineRules::Hex8(Crc(data)) + "\r\n";
    };
    own("vit4b_set3.bin", stock[3]); // (their order in the list is nobody's business)
    own("modelB_fp4.plan", plan);
    own("fp8b_set3.bin", stock[0]);
    own("fp8b_set3.txt", Text(ownFp8));
    own("ffn4b_set3.bin", stock[1]);
    own("ffn4b_set3.txt", Text(ownFfn));
    own("split4b_set3.bin", stock[2]);
    Put(root / set / "set.txt", Text(manifest));

    // The name of a weights set's file: the CRC32 of the four joined, without reading them
    const uint32_t stockCrc = Crc(Joined(stock));
    CHECK(makeJob("One").stock.crc == stockCrc && makeJob("One").stock.size == Joined(stock).size());
    const std::string diffName = EngineRules::WeightsFileName(Kind::Nvfp4, stockCrc, ".diff");
    const std::string listName = EngineRules::WeightsFileName(Kind::Nvfp4, stockCrc, ".txt");
    const std::string fp8One = Fp8List("3A20"), ffnOne = Ffn("0x3f400000");
    const Bytes textOne = SetText(fp8One, ffnOne);
    const Bytes goodDiff = Diff(Joined(stock), Joined(one));
    const auto putSet = [&](const char* name, const Bytes& diff, const Bytes& txt)
    {
        Put(weights / name / diffName, diff);
        Put(weights / name / listName, txt);
    };
    putSet("One", goodDiff, textOne);
    putSet("Two", Diff(Joined(stock), Joined(two)), SetText(ownFp8, ownFfn));
    const fs::path dirOne = cache / ("modelB_" + EngineRules::Hex8(Crc(Joined(one))) + "_" +
                                     EngineRules::Hex8(Crc(textOne)) + "_" + EngineRules::Hex8(Crc(plan)));

    int unpacks = 0;
    const WeightsDiff::Unpack counting = [&](const unsigned char* p, size_t n, unsigned char* out, size_t size)
    {
        ++unpacks;
        return WeightsDiff::UnpackLzms(p, n, out, size);
    };
    // A game start: its own numbers, nothing verified yet
    const auto start = [&](EngineRules::WeightsBNumbers& numbers, const char* name = "One")
    {
        EngineRules::VerifiedSets verified;
        return EngineWeightsB::Prepare(makeJob(name), numbers, verified, cancel, counting);
    };
    EngineWeightsB::Result r;

    // ---- unpacked once: four files, two lists and the plan, held until the game lets go; then from the cache
    {
        EngineRules::WeightsBNumbers first, second, third;
        r = start(first);
        CHECK(r.state == State::InUse && r.unpacked && unpacks == 1 && r.number == 1 && r.folder == dirOne);
        CHECK(r.crc == Crc(Joined(one)) && r.listCrc == Crc(textOne) && Has(dirOne, 1, one));
        CHECK(Get(dirOne / "fp8b_set1.txt") == Text(fp8One) && Get(dirOne / "ffn4b_set1.txt") == Text(ffnOne) &&
              Get(dirOne / "modelB_fp4.plan") == plan && fs::exists(dirOne / EngineWeightsB::kMadeFor));
        for (int i = 0; i < 4; ++i)
            CHECK(!DeleteFileW((dirOne / Bin(i, 1)).c_str()));
        r = start(second);
        CHECK(r.state == State::InUse && !r.unpacked && unpacks == 1 && r.number == 1);
        // another number: second names, not a second unpacking
        CHECK(third.Assign(set, 3, "other") == 1);
        r = start(third);
        CHECK(r.state == State::InUse && !r.unpacked && unpacks == 1 && r.number == 2 && Has(dirOne, 2, one) &&
              Has(dirOne, 1, one));
        CHECK(Get(dirOne / "fp8b_set2.txt") == Text(fp8One) && Get(dirOne / "ffn4b_set2.txt") == Text(ffnOne));
        // half of those second names are missing, or one is somebody's old file: put right, nothing is unpacked
        r = {};
        fs::remove(dirOne / Bin(2, 2), ec);
        fs::remove(dirOne / Bin(3, 2), ec);
        Put(dirOne / Bin(3, 2), stock[3]);
        r = start(third);
        CHECK(r.state == State::InUse && unpacks == 1 && r.number == 2 && Has(dirOne, 2, one));
        r = {};
        fs::remove_all(cache, ec);
    }
    // ---- one of the four is damaged at the same size, too short, or gone: all are made again
    for (int part = 0; part < 4; ++part)
        for (int fault = 0; fault < 3; ++fault)
        {
            EngineRules::WeightsBNumbers numbers;
            r = start(numbers);
            r = {};
            const fs::path file = dirOne / Bin(part, 1);
            Bytes bad = one[part];
            bad[7] ^= 1;
            if (fault == 1)
                bad.pop_back();
            fs::remove(file, ec);
            if (fault != 2)
                Put(file, bad);
            const int before = unpacks;
            EngineRules::WeightsBNumbers fresh;
            r = start(fresh);
            CHECK(r.state == State::InUse && r.unpacked && unpacks == before + 1 && r.number == 1 && Has(dirOne, 1, one));
            r = {};
        }
    // a whole file of the right size with the kernel set's own records in it: not these records
    {
        EngineRules::WeightsBNumbers fresh;
        fs::remove(dirOne / Bin(0, 1), ec);
        Put(dirOne / Bin(0, 1), stock[0]);
        r = start(fresh);
        CHECK(r.unpacked && Has(dirOne, 1, one));
        r = {};
        fs::remove_all(cache, ec);
    }
    // ---- one of the set's own files cannot be read: that is what it says
    for (int part = 0; part < 4; ++part)
    {
        const fs::path file = root / set / "modelB" / Bin(part, 3);
        fs::remove(file, ec);
        EngineRules::WeightsBNumbers numbers;
        CHECK(start(numbers).state == State::OwnUnreadable && !fs::exists(dirOne));
        Put(file, stock[part]);
    }
    for (const char* name : { "fp8b_set3.txt", "ffn4b_set3.txt", "modelB_fp4.plan" })
    {
        const fs::path file = root / set / "modelB" / name;
        const Bytes was = Get(file);
        fs::remove(file, ec);
        EngineRules::WeightsBNumbers numbers;
        CHECK(start(numbers).state == State::OwnUnreadable && !fs::exists(dirOne));
        Put(file, was);
    }
    // ---- another program has one of them open without sharing it: said so, and nothing is thrown away
    {
        EngineRules::WeightsBNumbers numbers;
        r = start(numbers);
        r = {};
        const int before = unpacks;
        for (int part = 0; part < 4; ++part)
        {
            HANDLE other = CreateFileW((dirOne / Bin(part, 1)).c_str(), GENERIC_READ, 0, nullptr, OPEN_EXISTING, 0, nullptr);
            r = start(numbers);
            CHECK(r.state == State::CannotOpen && !r.hold && unpacks == before);
            CloseHandle(other);
            CHECK(Has(dirOne, 1, one));
        }
        r = {};
        fs::remove_all(cache, ec);
    }
    // ---- one of the four cannot be written (a folder with something in it has its name): the others go again, or the
    // next start would take them for damage
    for (int part = 0; part < 4; ++part)
    {
        Put(dirOne / Bin(part, 1) / "mine.txt", a);
        EngineRules::WeightsBNumbers numbers;
        r = start(numbers);
        CHECK(r.state == State::CannotUnpack && !r.hold && r.folder.empty());
        for (int i = 0; i < 4; ++i)
            CHECK(fs::exists(dirOne / Bin(i, 1)) == (i == part));
        CHECK(Get(dirOne / Bin(part, 1) / "mine.txt") == a);
        fs::remove_all(cache, ec);
    }
    // ---- one that was written and then cannot be read (here by the folder's rights): each try after the first finds a
    // file in the way, and it still is the one this start wrote and has to take away again
    {
        fs::create_directories(dirOne, ec);
        system(("icacls \"" + dirOne.string() + "\" /deny *S-1-1-0:(OI)(IO)(RD) >nul 2>&1").c_str());
        Put(dirOne / "probe.txt", a);
        if (Get(dirOne / "probe.txt").empty())
        {
            fs::remove(dirOne / "probe.txt", ec);
            EngineRules::WeightsBNumbers numbers;
            const int before = unpacks;
            r = start(numbers);
            CHECK(r.state == State::CannotUnpack && !r.hold && unpacks == before + 1);
            CHECK(!fs::exists(dirOne / Bin(0, 1)));
        }
        else
            printf("  SKIPPED: the rights of a folder do not count on this drive\n");
        fs::remove_all(cache, ec);
        CHECK(!fs::exists(cache));
    }
    // ---- one of them becomes busy while the records are placed (another program made it and does not share it)
    {
        const fs::path third = dirOne / Bin(2, 1);
        HANDLE other = INVALID_HANDLE_VALUE;
        const WeightsDiff::Unpack locks = [&](const unsigned char* p, size_t n, unsigned char* out, size_t size)
        {
            Put(third, one[2]);
            other = CreateFileW(third.c_str(), GENERIC_READ, 0, nullptr, OPEN_EXISTING, 0, nullptr);
            return WeightsDiff::UnpackLzms(p, n, out, size);
        };
        // for longer than this start waits: said so, and what it had placed goes again
        {
            EngineRules::WeightsBNumbers numbers;
            EngineRules::VerifiedSets verified;
            r = EngineWeightsB::Prepare(makeJob("One"), numbers, verified, cancel, locks);
            CHECK(other != INVALID_HANDLE_VALUE);
            CHECK(r.state == State::CannotOpen && !r.hold && r.detail.find(Bin(2, 1)) != std::string::npos);
            CHECK(!fs::exists(dirOne / Bin(0, 1)) && !fs::exists(dirOne / Bin(1, 1)) && !fs::exists(dirOne / Bin(3, 1)));
            CloseHandle(other);
            other = INVALID_HANDLE_VALUE;
            CHECK(Get(third) == one[2]);
            fs::remove_all(cache, ec);
        }
        // only for a moment: meanwhile the ones that are in place cannot be written or deleted by anybody. Another game
        // that looks now would take them for the half of a start that was cut short.
        {
            EngineRules::WeightsBNumbers numbers;
            EngineRules::VerifiedSets verified;
            std::atomic<bool> ended { false };
            std::thread placing(
                [&]
                {
                    r = EngineWeightsB::Prepare(makeJob("One"), numbers, verified, cancel, locks);
                    ended = true;
                });
            CHECK(WaitFor([&] { return fs::exists(dirOne / Bin(1, 1)); }));
            Sleep(50); // (the rename of the second one is over, and this start waits for the third)
            for (int i = 0; i < 2; ++i)
            {
                const HANDLE taken = CreateFileW((dirOne / Bin(i, 1)).c_str(), GENERIC_WRITE | DELETE,
                                                 FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
                                                 OPEN_EXISTING, 0, nullptr);
                CHECK(taken == INVALID_HANDLE_VALUE && GetLastError() == ERROR_SHARING_VIOLATION);
                if (taken != INVALID_HANDLE_VALUE)
                    CloseHandle(taken);
            }
            CHECK(!ended); // (or the look above came too late to say anything)
            CloseHandle(other);
            placing.join();
            CHECK(r.state == State::InUse && r.number == 1 && Has(dirOne, 1, one));
            r = {};
            fs::remove_all(cache, ec);
        }
    }
    // the same with the cache behind a link, where nothing old is ever deleted: what this start wrote goes again
    {
        const fs::path realCache = os / "real_cache", linked = os / "linked_cache";
        fs::create_directories(realCache, ec);
        system(("mklink /J \"" + linked.string() + "\" \"" + realCache.string() + "\" >nul 2>&1").c_str());
        if (EngineWeightsB::IsLink(linked))
        {
            auto job = makeJob("One");
            job.cacheRoot = linked;
            Put(realCache / dirOne.filename() / Bin(3, 1) / "mine.txt", a);
            EngineRules::WeightsBNumbers numbers;
            EngineRules::VerifiedSets verified;
            CHECK(EngineWeightsB::Prepare(job, numbers, verified, cancel).state == State::CannotUnpack);
            for (int i = 0; i < 3; ++i)
                CHECK(!fs::exists(realCache / dirOne.filename() / Bin(i, 1)));
            fs::remove_all(realCache / dirOne.filename(), ec);
            const WeightsDiff::Unpack blocked = [&](const unsigned char* p, size_t n, unsigned char* out, size_t size)
            {
                Put(realCache / dirOne.filename() / Bin(3, 1) / "mine.txt", a);
                return WeightsDiff::UnpackLzms(p, n, out, size);
            };
            CHECK(EngineWeightsB::Prepare(job, numbers, verified, cancel, blocked).state == State::CannotUnpack);
            CHECK(!fs::exists(realCache / dirOne.filename() / Bin(0, 1)) &&
                  !fs::exists(realCache / dirOne.filename() / Bin(1, 1)));
            fs::remove_all(realCache / dirOne.filename(), ec);
            r = EngineWeightsB::Prepare(job, numbers, verified, cancel);
            CHECK(r.state == State::InUse && Has(realCache / dirOne.filename(), 1, one));
            r = {};

            // Some of them there and good, the others not yet: no damage, whoever wrote them
            const fs::path real = realCache / dirOne.filename();
            const auto look = [&]
            {
                EngineRules::WeightsBNumbers fresh;
                EngineRules::VerifiedSets nothing;
                r = EngineWeightsB::Prepare(job, fresh, nothing, cancel, counting);
                return r.state;
            };
            const auto halves = [&]
            {
                r = {};
                fs::remove_all(real, ec);
                Put(real / Bin(0, 1), one[0]);
                Put(real / Bin(1, 1), one[1]);
            };
            // ... an earlier start that was cut short
            halves();
            const auto time = fs::last_write_time(real / Bin(1, 1));
            CHECK(look() == State::InUse && r.number == 1 && Has(real, 1, one) &&
                  fs::last_write_time(real / Bin(1, 1)) == time);
            CHECK(look() == State::InUse && !r.unpacked);
            // ... another game that is still at it and holds the ones that are done
            halves();
            {
                bool busy = false;
                const auto first = EngineWeightsB::HoldRecords(real / Bin(0, 1), cancel, busy);
                const auto second = EngineWeightsB::HoldRecords(real / Bin(1, 1), cancel, busy);
                CHECK(first && second && look() == State::InUse && Has(real, 1, one));
            }
            // ... two starts at once
            for (int round = 0; round < 40; ++round)
            {
                r = {};
                fs::remove_all(real, ec);
                EngineWeightsB::Result results[2];
                const auto game = [&](int i)
                {
                    Sleep(i * round);
                    EngineRules::WeightsBNumbers fresh;
                    EngineRules::VerifiedSets nothing;
                    results[i] = EngineWeightsB::Prepare(job, fresh, nothing, cancel);
                };
                std::thread other(game, 1);
                game(0);
                other.join();
                if (results[0].state != State::InUse || results[1].state != State::InUse)
                    printf("  round %d: %s / %s\n", round, results[0].detail.c_str(), results[1].detail.c_str());
                CHECK(results[0].state == State::InUse && results[1].state == State::InUse && Has(real, 1, one));
            }
            // One of all four is damaged: nobody knows which, so the log names the folder. Nothing is deleted or unpacked.
            r = {};
            Bytes bad = one[2];
            bad[7] ^= 1;
            Put(real / Bin(2, 1), bad);
            int before = unpacks;
            CHECK(look() == State::DamagedStays && unpacks == before && Get(real / Bin(2, 1)) == bad);
            CHECK(r.detail.find(real.filename().string()) != std::string::npos &&
                  r.detail.find("_set") == std::string::npos);
            // that one alone deleted: the others are used as they are
            fs::remove(real / Bin(2, 1), ec);
            CHECK(look() == State::InUse && r.number == 1 && Has(real, 1, one));
            // the folder deleted, as the menu says
            r = {};
            Put(real / Bin(2, 1), bad);
            CHECK(look() == State::DamagedStays);
            fs::remove_all(real, ec);
            CHECK(look() == State::InUse && Has(real, 1, one));
            // A damaged one next to missing ones: it is found when it is that one's turn, and now it is known
            r = {};
            fs::remove_all(real, ec);
            Put(real / Bin(2, 1), bad);
            CHECK(look() == State::DamagedStays && r.detail.find(Bin(2, 1)) != std::string::npos);
            CHECK(Get(real / Bin(2, 1)) == bad && !fs::exists(real / Bin(0, 1)) && !fs::exists(real / Bin(1, 1)) &&
                  !fs::exists(real / Bin(3, 1)));
            CHECK(RemoveDirectoryW(linked.c_str()));
        }
        else
            printf("  SKIPPED: this PC cannot make a junction\n");
        fs::remove_all(realCache, ec);
    }
    // ---- another game is just writing them: the ones that are done are held by it. They are not taken for damage, not
    // deleted, and used as they are.
    {
        Put(dirOne / Bin(0, 1), one[0]);
        Put(dirOne / Bin(1, 1), one[1]);
        bool busy = false;
        std::vector<std::shared_ptr<void>> otherGame { EngineWeightsB::HoldRecords(dirOne / Bin(0, 1), cancel, busy),
                                                       EngineWeightsB::HoldRecords(dirOne / Bin(1, 1), cancel, busy) };
        const auto time = fs::last_write_time(dirOne / Bin(1, 1));
        EngineRules::WeightsBNumbers numbers;
        r = start(numbers);
        CHECK(r.state == State::InUse && r.number == 1 && Has(dirOne, 1, one));
        CHECK(fs::last_write_time(dirOne / Bin(1, 1)) == time);
        r = {};
        otherGame.clear();
        fs::remove_all(cache, ec);
    }
    // two games really at once, both ways through
    for (int round = 0; round < 6; ++round)
    {
        fs::remove_all(cache, ec);
        PROCESS_INFORMATION games[2] {};
        wchar_t exe[MAX_PATH] {};
        GetModuleFileNameW(nullptr, exe, MAX_PATH);
        for (auto& p : games)
        {
            std::wstring command = L"\"" + std::wstring(exe) + L"\" child \"" + os.wstring() + L"\" One";
            STARTUPINFOW si { sizeof(si) };
            CHECK(CreateProcessW(nullptr, command.data(), nullptr, nullptr, FALSE, 0, nullptr, nullptr, &si, &p));
            Sleep(round * 7);
        }
        for (auto& p : games)
        {
            DWORD code = 99;
            if (WaitForSingleObject(p.hProcess, 20000) != WAIT_OBJECT_0)
                TerminateProcess(p.hProcess, 98);
            GetExitCodeProcess(p.hProcess, &code);
            CHECK(code == 0);
            CloseHandle(p.hThread);
            CloseHandle(p.hProcess);
        }
        for (const auto& f : fs::directory_iterator(dirOne, ec))
            CHECK(f.path().extension() != ".tmp");
    }
    // ---- a folder that is not needed any more goes, with every one of its names and nothing else
    {
        EngineRules::WeightsBNumbers numbers, taken;
        r = start(numbers);
        taken.Assign(set, 3, "other");
        r = start(taken);
        r = {};
        Put(dirOne / "split4b_set1.bin.12.34.tmp", a);
        Put(dirOne / "modelB_fp4.plan.12.34.tmp", a);
        Put(dirOne / "split4b_set8.bin.12.34.tmp", a); // (no number of ours)
        for (const auto& f : fs::directory_iterator(dirOne))
            fs::last_write_time(f.path(), fs::file_time_type::clock::now() - std::chrono::hours(1), ec);
        {
            bool busy = false;
            const auto game = EngineWeightsB::HoldRecords(dirOne / Bin(0, 1), cancel, busy);
            EngineWeightsB::RemoveCacheFolder(dirOne);
            CHECK(Has(dirOne, 1, one) && fs::exists(dirOne / "modelB_fp4.plan")); // a game runs it
        }
        EngineWeightsB::RemoveCacheFolder(dirOne);
        CHECK(std::distance(fs::directory_iterator(dirOne), fs::directory_iterator()) == 1);
        fs::remove(dirOne / "split4b_set8.bin.12.34.tmp", ec);
        EngineWeightsB::RemoveCacheFolder(dirOne);
        CHECK(!fs::exists(dirOne));
    }

    // ---- the engine's state, as the render thread calls it
    Engine::TestLoader() = StubLoader;
    Engine::SetAdapter("NVIDIA GeForce RTX 5070 Ti", 0x10DE);
    const auto frame = [&](const std::string& name)
    { Engine::OnLatch(set, root, "", false, { name, name.empty() ? fs::path() : weights / name }, true); };
    const auto choose = [&](const std::string& name)
    {
        frame(name);
        CHECK(WaitFor(
            [&]
            {
                frame(name);
                std::lock_guard<std::mutex> lock(Engine::S().mutex);
                return !Engine::S().checking && !Engine::S().preparingB;
            }));
    };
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
        CHECK(fs::path(g_folderB) == root / set / "modelB" && g_numberB == 3 && Engine::KeyPart() == "|e=1b");
        CHECK(Engine::Route().PassRunsOnEngine(1) && Engine::Route().PassRunsOnEngine(2));
    };
    choose("");
    isStock();
    CHECK(Engine::Input().modelBReady && Engine::ModelBNow("").usable && Engine::ModelBNow("").kind == Kind::Nvfp4);
    // Model A's records are small on this kind, Model B's are not: only those wait for the old ones to leave the GPU
    CHECK(Engine::Route().GetPlugin().holdsWeightsB && !Engine::Route().GetPlugin().holdsWeights);
    choose("One");
    createB();
    CHECK(Engine::WeightsBNow("One") == State::InUse && fs::path(g_folderB) == dirOne && Has(g_folderB, g_numberB, one));
    CHECK(EngineRules::UseOfModelB({ 2 }, Engine::ModelBNow("One")).line ==
          "Runs on NVFP4 (RTX 50) with this set's NVFP4 file.");
    const int numberOne = g_numberB;
    choose("Two");
    createB();
    CHECK(Has(g_folderB, g_numberB, two) && g_numberB != numberOne && g_numberB != 3);
    CHECK(Get(fs::path(g_folderB) / ("ffn4b_set" + std::to_string(g_numberB) + ".txt")) == Text(ownFfn));
    choose("");
    isStock();

    // Everything that can be wrong: the kernel set's own records, one warning
    const auto refused = [&](const char* name, State state)
    {
        g_warns = 0;
        choose(name);
        if (Engine::WeightsBNow(name) != state)
            printf("  '%s': state %d\n", name, (int) Engine::WeightsBNow(name));
        CHECK(Engine::WeightsBNow(name) == state && g_warns == 1);
        isStock();
    };
    // a weights set made for INT8 is none for this kind, whatever its number
    Put(weights / "Int8" / EngineRules::WeightsFileName(Kind::Int8, stockCrc, ".diff"), goodDiff);
    Put(weights / "Int8" / EngineRules::WeightsFileName(Kind::Int8, stockCrc, ".txt"), textOne);
    refused("Int8", State::NoFile);
    Put(weights / "Other" / EngineRules::WeightsFileName(Kind::Nvfp4, stockCrc ^ 1, ".diff"), goodDiff);
    refused("Other", State::OtherStock);
    // the .txt: only one that fits all of the set's own files
    putSet("ListOnly", goodDiff, Text(fp8One));
    refused("ListOnly", State::Damaged);
    std::string otherSize = Head();
    otherSize.replace(otherSize.find("split 20011"), 11, "split 20012");
    putSet("OtherSize", goodDiff, Text(otherSize + "[fp8.txt]\n" + fp8One + "[ffn.txt]\n" + ffnOne));
    refused("OtherSize", State::Damaged);
    putSet("BadFfn", goodDiff, SetText(fp8One, Ffn("0x7fc00000")));
    refused("BadFfn", State::Damaged);
    putSet("NoBlend", goodDiff, SetText("launch 1 name a offset 0 bytes 60000\nlaunch 2 name b offset 60032 bytes 59969\n", ffnOne));
    refused("NoBlend", State::Damaged);
    putSet("Cut", Bytes(goodDiff.begin(), goodDiff.end() - 1), textOne);
    refused("Cut", State::Damaged);

    // The plugin does not start with them: the kernel set's own in the same create
    g_failUnder = cache.wstring();
    choose("Two");
    createB();
    CHECK(fs::path(g_folderB) == root / set / "modelB" && g_numberB == 3);
    CHECK(Engine::WeightsBNow("Two") == State::CannotStart && Engine::Route().PassRunsOnEngine(2));
    g_failUnder.clear();

    Engine::Shutdown();
    fs::remove_all(os, ec);
    printf(failures ? "nr_engine_weights_b4_smoke: %d FAILED\n" : "nr_engine_weights_b4_smoke: OK\n", failures);
    return failures ? 1 : 0;
}
