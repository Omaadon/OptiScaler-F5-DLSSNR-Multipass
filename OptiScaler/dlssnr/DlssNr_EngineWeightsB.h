#pragma once
// [DlssNr] WeightsSetB on an INT8 engine set: makes the folder the plugin reads Model B from out of a weights set's INT8
// file. That file is a difference file (DlssNr_WeightsDiff.h) against the kernel set's own Model B records; the result
// (over 200 MB) is unpacked once into nr_kernels\cache\modelB_<CRC32 of the result>\, as int8_set<number>.bin and .txt
// with a copy of the kernel set's modelB_i8.plan. All of it runs on the engine check's worker thread (DlssNr_Engine.h)
// and stops when that check is cancelled. No config and no graphics API: tests/nr_engine_state_smoke.cpp runs it on real
// folders. The rules (names, numbers, words) are in DlssNr_EngineRules.h.
//
// The cache is only trusted by content: the unpacked records are read once per session and must have the size and CRC32
// the difference file names; after that their size and write time stand for them (EngineRules::VerifiedSets), as for
// the kernel set's own files. The weights number is part of the file name and is given out per session: the number the
// cache already has is taken when it is free, otherwise the file is renamed inside its folder.

#include "DlssNr_EngineRules.h"
#include "DlssNr_WeightsUnpack.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <filesystem>
#include <fstream>
#include <memory>
#include <string>
#include <string_view>
#include <thread>
#include <vector>

namespace DlssNr::EngineWeightsB
{
using Bytes = std::vector<unsigned char>;

// The records lists are 8 KB, the plan less than 1 MB
inline constexpr unsigned long long kMaxSmallFile = 4ull << 20;

// The setting and the folder it means (empty when the name is not a plain folder name)
struct Choice
{
    std::string name;
    std::filesystem::path folder;
    bool operator==(const Choice&) const = default;
};

struct Job
{
    Choice choice;
    std::filesystem::path ownDir;    // the kernel set's modelB folder; its files are checked already
    std::filesystem::path cacheRoot; // nr_kernels\cache
    std::string kernelSet;
    int stockNumber = 0;     // model_b
    EngineRules::File stock; // the own records, as listed in set.txt
};

struct Result
{
    EngineRules::WeightsBState state = EngineRules::WeightsBState::Stock;
    std::filesystem::path folder; // InUse: what the plugin is configured with
    int number = 0;
    uint32_t crc = 0;      // of the records in use
    bool unpacked = false; // unpacked now, not taken from the cache
    bool cancelled = false;
    std::string detail; // for the log
};

inline bool ReadWhole(const std::filesystem::path& file, unsigned long long size, const std::atomic<bool>& cancel,
                      Bytes& out)
{
    out.clear();
    std::error_code ec;
    if (std::filesystem::file_size(file, ec) != size || ec)
        return false;
    std::ifstream in(file, std::ios::binary);
    if (!in)
        return false;
    out.resize((size_t) size);
    for (size_t at = 0; at < out.size();)
    {
        const size_t part = (std::min) (out.size() - at, (size_t) 4 << 20);
        if (cancel || !in.read(reinterpret_cast<char*>(out.data() + at), (std::streamsize) part))
            return false;
        at += part;
    }
    return true;
}

inline bool ReadSmall(const std::filesystem::path& file, const std::atomic<bool>& cancel, Bytes& out)
{
    std::error_code ec;
    const auto size = std::filesystem::file_size(file, ec);
    return !ec && size > 0 && size <= kMaxSmallFile && ReadWhole(file, size, cancel, out);
}

// Written beside its place and then renamed: a file with the final name is always a whole one
inline bool WriteWhole(const std::filesystem::path& file, const Bytes& data, const std::atomic<bool>& cancel)
{
    const std::filesystem::path temp = std::filesystem::path(file) += L".tmp";
    std::error_code ec;
    bool ok = true;
    {
        std::ofstream out(temp, std::ios::binary | std::ios::trunc);
        for (size_t at = 0; at < data.size() && out && !cancel;)
        {
            const size_t part = (std::min) (data.size() - at, (size_t) 4 << 20);
            out.write(reinterpret_cast<const char*>(data.data() + at), (std::streamsize) part);
            at += part;
        }
        out.close();
        ok = !out.fail() && !cancel;
    }
    if (ok)
        std::filesystem::rename(temp, file, ec);
    if (ok && !ec)
        return true;
    std::filesystem::remove(temp, ec);
    return false;
}

inline bool WriteWhenOther(const std::filesystem::path& file, const Bytes& data, const std::atomic<bool>& cancel)
{
    Bytes there;
    if (ReadSmall(file, cancel, there) && there == data)
        return true;
    return WriteWhole(file, data, cancel);
}

inline std::string RecordsName(int number, const char* extension)
{
    return "int8_set" + std::to_string(number) + extension;
}

// What says which weights set and which own records a cache folder was made for
inline constexpr const char* kMadeFor = "made_for.txt";

// Removes a cache folder's own files by name, then the folder when nothing else is in it
inline void RemoveCacheFolder(const std::filesystem::path& dir)
{
    std::error_code ec;
    for (int n = 1; n <= EngineRules::WeightsBNumbers::kMax; ++n)
        for (const char* extension : { ".bin", ".txt", ".bin.tmp", ".txt.tmp" })
            std::filesystem::remove(dir / RecordsName(n, extension), ec);
    for (const char* name : { "modelB_i8.plan", "modelB_i8.plan.tmp", "made_for.txt", "made_for.txt.tmp" })
        std::filesystem::remove(dir / name, ec);
    std::filesystem::remove(dir, ec);
}

// A weights set that was replaced by a newer one leaves its old unpacked records behind (over 200 MB): the folders made
// for the same weights set and the same own records, other than `keep`, go
inline void RemoveOlder(const std::filesystem::path& cacheRoot, const std::filesystem::path& keep, const Bytes& madeFor,
                        const std::atomic<bool>& cancel)
{
    std::vector<std::filesystem::path> old;
    std::error_code ec;
    std::filesystem::directory_iterator it(cacheRoot, ec);
    for (; !ec && it != std::filesystem::directory_iterator(); it.increment(ec))
    {
        const std::filesystem::path dir = it->path();
        Bytes there;
        if (dir.filename() != keep.filename() && dir.filename().wstring().rfind(L"modelB_", 0) == 0 &&
            ReadSmall(dir / kMadeFor, cancel, there) && there == madeFor)
            old.push_back(dir);
    }
    for (const auto& dir : old)
        RemoveCacheFolder(dir);
}

// The unpacking itself is one call into Windows that takes seconds and cannot be stopped, and a cancelled check is
// joined on the render thread. So it runs on a thread of its own that holds everything it uses: a cancelled check lets
// go of it, and its result is dropped. One at a time (each holds three buffers of the records' size): the next one
// waits, on the worker, until the last owner of the earlier one is done.
struct Unpacking
{
    Bytes file, stock, out;
    uint32_t stockCrc = 0;
    WeightsDiff::Status status = WeightsDiff::Status::OutOfMemory;
    unsigned long osError = 0;
    std::atomic<bool> done { false };

    static std::atomic<bool>& Busy()
    {
        static std::atomic<bool> busy { false };
        return busy;
    }
    ~Unpacking() { Busy() = false; }
};

// Null when cancelled. Throws bad_alloc like any allocation.
inline std::shared_ptr<Unpacking> BeginUnpacking(const std::atomic<bool>& cancel)
{
    while (Unpacking::Busy().exchange(true))
    {
        if (cancel)
            return nullptr;
        std::this_thread::sleep_for(std::chrono::milliseconds(5));
    }
    try
    {
        return std::make_shared<Unpacking>();
    }
    catch (...)
    {
        Unpacking::Busy() = false;
        throw;
    }
}

// False when cancelled
inline bool RunUnpacking(const std::shared_ptr<Unpacking>& work, const WeightsDiff::Unpack& unpack,
                         const std::atomic<bool>& cancel)
{
    std::thread(
        [work, unpack]
        {
            // Rebuild does not throw and allocates only the result, whose size the header check has compared
            work->status = WeightsDiff::Rebuild(work->file.data(), work->file.size(), work->stock.data(),
                                                work->stock.size(), work->stockCrc, unpack, work->out, &work->osError);
            work->done = true;
        })
        .detach();
    while (!work->done)
    {
        if (cancel)
            return false;
        std::this_thread::sleep_for(std::chrono::milliseconds(5));
    }
    return true;
}

inline Result PrepareUnguarded(const Job& job, EngineRules::WeightsBNumbers& numbers,
                               EngineRules::VerifiedSets& verified, std::atomic<bool>& cancel,
                               const WeightsDiff::Unpack& unpack)
{
    using State = EngineRules::WeightsBState;
    namespace fs = std::filesystem;
    Result result;
    const auto end = [&](State state, std::string detail)
    {
        result.cancelled = cancel;
        result.state = state;
        result.detail = std::move(detail);
        return result;
    };
    if (job.choice.name.empty())
        return result;

    // The files, by name
    std::vector<std::string> names;
    std::error_code ec;
    if (!job.choice.folder.empty())
    {
        fs::directory_iterator it(job.choice.folder, ec);
        for (; !ec && it != fs::directory_iterator(); it.increment(ec))
            names.push_back(EngineRules::PathText(it->path().filename()));
    }
    const std::string diffName = EngineRules::Int8WeightsFile(job.stock.crc, ".diff");
    const std::string listName = EngineRules::Int8WeightsFile(job.stock.crc, ".txt");
    switch (EngineRules::FindInt8Files(names, job.stock.crc))
    {
    case EngineRules::Int8Files::None:
        return end(State::NoInt8File, "no " + diffName);
    case EngineRules::Int8Files::OtherStock:
        return end(State::OtherStock, "no " + diffName);
    case EngineRules::Int8Files::Incomplete:
        return end(State::Damaged, diffName + " or " + listName + " is missing");
    case EngineRules::Int8Files::Found:
        break;
    }

    // The header, against what set.txt says of the own records, before anything of the file's sizes is believed
    const fs::path diffFile = job.choice.folder / diffName;
    const unsigned long long diffSize = fs::file_size(diffFile, ec);
    unsigned char header[WeightsDiff::kHeaderSize] {};
    if (ec || !std::ifstream(diffFile, std::ios::binary).read(reinterpret_cast<char*>(header), sizeof(header)))
        return end(State::Damaged, diffName + " could not be read");
    WeightsDiff::Status status = WeightsDiff::CheckHeader(header, diffSize, job.stock.size, job.stock.crc);
    if (status == WeightsDiff::Status::Ok && diffSize > WeightsDiff::MaxFileSize(job.stock.size))
        status = WeightsDiff::Status::BadPayloadSize;
    if (status != WeightsDiff::Status::Ok)
        return end(State::Damaged, diffName + ": " + WeightsDiff::Reason(status));
    result.crc = WeightsDiff::detail::Rd32(header + 20);

    // The records list: copied as it is, after a look that the plugin will take it
    Bytes list, ownList, plan;
    if (!ReadSmall(job.ownDir / RecordsName(job.stockNumber, ".txt"), cancel, ownList) ||
        !ReadSmall(job.ownDir / "modelB_i8.plan", cancel, plan))
        return end(State::CannotUnpack, "the kernel set's own Model B files could not be read");
    const auto text = [](const Bytes& b) { return std::string_view(reinterpret_cast<const char*>(b.data()), b.size()); };
    if (!ReadSmall(job.choice.folder / listName, cancel, list) ||
        !EngineRules::RecordsListFits(text(list), text(ownList)))
        return end(State::Damaged, listName + " does not fit the kernel set's records");

    // Unpacked before? Any number's file will do: the content decides
    const std::string folderName = "modelB_" + EngineRules::Hex8(result.crc);
    const fs::path dir = job.cacheRoot / folderName;
    const auto entryFor = [&](int number)
    { return EngineRules::File { RecordsName(number, ".bin"), job.stock.size, result.crc, {} }; };
    const auto stampFor = [&](int number) { return EngineRules::FolderStamp(dir, { entryFor(number) }, folderName); };
    int cached = 0;
    for (int n = 1; n <= EngineRules::WeightsBNumbers::kMax && cached == 0; ++n)
    {
        const std::string stamp = stampFor(n); // empty = not there, or another size
        if (stamp.empty())
            continue;
        if (verified.Has(stamp) || EngineRules::CheckFile(dir / RecordsName(n, ".bin"), entryFor(n), cancel))
            cached = n;
        if (cancel)
            return end(State::Reading, {});
    }

    result.number = numbers.Assign(job.kernelSet, job.stockNumber, folderName, cached);
    if (result.number == 0)
        return end(State::NoNumber, "all weights numbers are taken");
    const fs::path records = dir / RecordsName(result.number, ".bin");
    const std::string madeForText =
        job.choice.name + "\n" + EngineRules::Hex8(job.stock.crc) + "\n"; // the weights set, and what it is against
    const Bytes madeFor(madeForText.begin(), madeForText.end());

    if (cached != 0 && cached != result.number)
    {
        fs::rename(dir / RecordsName(cached, ".bin"), records, ec);
        if (ec)
            return end(State::CannotUnpack, "the cached records could not be renamed: " + ec.message());
        fs::remove(dir / RecordsName(cached, ".txt"), ec);
    }
    if (cached == 0)
    {
        const auto work = BeginUnpacking(cancel);
        if (!work)
            return end(State::Reading, {});
        work->stockCrc = job.stock.crc;
        if (!ReadWhole(job.ownDir / RecordsName(job.stockNumber, ".bin"), job.stock.size, cancel, work->stock))
            return end(State::CannotUnpack, "the kernel set's own Model B records could not be read");
        if (!ReadWhole(diffFile, diffSize, cancel, work->file))
            return end(State::Damaged, diffName + " could not be read");
        if (!RunUnpacking(work, unpack, cancel))
            return end(State::Reading, {});
        if (work->status != WeightsDiff::Status::Ok)
        {
            // No memory or no unpacker is this PC's fault, not the file's
            const bool system = work->status == WeightsDiff::Status::OutOfMemory ||
                                work->status == WeightsDiff::Status::CannotUnpack;
            return end(system ? State::CannotUnpack : State::Damaged,
                       diffName + ": " + WeightsDiff::Reason(work->status) +
                           (work->osError != 0 ? " (error " + std::to_string(work->osError) + ")" : std::string()));
        }
        RemoveCacheFolder(dir); // what an earlier, interrupted or damaged one left
        fs::create_directories(dir, ec);
        if (!WriteWhole(records, work->out, cancel))
        {
            RemoveCacheFolder(dir);
            return end(State::CannotUnpack, EngineRules::PathText(dir) + " cannot be written");
        }
        result.unpacked = true;
    }
    if (!WriteWhenOther(dir / RecordsName(result.number, ".txt"), list, cancel) ||
        !WriteWhenOther(dir / "modelB_i8.plan", plan, cancel))
        return end(State::CannotUnpack, EngineRules::PathText(dir) + " cannot be written");
    if (result.unpacked && WriteWhenOther(dir / kMadeFor, madeFor, cancel))
        RemoveOlder(job.cacheRoot, dir, madeFor, cancel);
    verified.Add(stampFor(result.number));
    result.folder = dir;
    return end(State::InUse, diffName);
}

// On the worker thread. A file error, a full disk or no memory is a state, never an exception.
inline Result Prepare(const Job& job, EngineRules::WeightsBNumbers& numbers, EngineRules::VerifiedSets& verified,
                      std::atomic<bool>& cancel, const WeightsDiff::Unpack& unpack = WeightsDiff::UnpackLzms)
{
    try
    {
        return PrepareUnguarded(job, numbers, verified, cancel, unpack);
    }
    catch (const std::exception& e)
    {
        Result result;
        result.state = EngineRules::WeightsBState::CannotUnpack;
        result.cancelled = cancel;
        result.detail = e.what();
        return result;
    }
}
} // namespace DlssNr::EngineWeightsB
