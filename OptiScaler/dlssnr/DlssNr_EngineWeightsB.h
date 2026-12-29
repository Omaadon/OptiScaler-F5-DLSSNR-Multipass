#pragma once
// [DlssNr] WeightsSetB on an INT8 engine set: makes the folder the plugin reads Model B from out of a weights set's
// INT8 file. That file is a difference file (DlssNr_WeightsDiff.h) against the kernel set's own Model B records; the
// result (over 200 MB) is unpacked once into nr_kernels\cache\modelB_<CRC32 of the records>_<of their list>_<of the
// plan>\, as int8_set<number>.bin and .txt with a copy of the kernel set's modelB_i8.plan. All of it runs on a worker
// thread of DlssNr_Engine.h and stops when that is cancelled. No config and no graphics API:
// tests/nr_engine_weights_b_smoke.cpp runs it on real folders. The rules (names, numbers, words) are in
// DlssNr_EngineRules.h.
//
// The cache is only trusted by content: the unpacked records are read once per session and must have the size and CRC32
// the difference file names; after that their size and write time stand for them (EngineRules::VerifiedSets), as for
// the kernel set's own files. The weights number is part of the file name and is given out per session: the number the
// cache already has is taken when it is free, otherwise the file gets a second name (a hard link) in its folder.
//
// Two games can share one OptiScaler folder. So a file is written under a name of its own process and then renamed, one
// that is already there and good is used as it is, and the records in use are held open without the right to delete
// them (HoldRecords): Windows then refuses to let another process, or this one, take them away.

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
    int stockNumber = 0;                // model_b
    EngineRules::File stock;            // the own records, as listed in set.txt
    std::atomic<bool>* found = nullptr; // set once there is a file for these records (the menu says it is being read)
};

struct Result
{
    EngineRules::WeightsBState state = EngineRules::WeightsBState::Stock;
    std::filesystem::path folder; // InUse: what the plugin is configured with
    int number = 0;
    uint32_t crc = 0;      // of the records in use
    uint32_t listCrc = 0;  // and of their list, which holds the blend weight
    bool unpacked = false; // unpacked now, not taken from the cache
    bool cancelled = false;
    std::string detail;         // for the log
    std::shared_ptr<void> hold; // InUse: keeps the records from being deleted
};

// Open for reading, shared for reading only. Null when it cannot be opened; a create that finds the file gone then runs
// the kernel set's own records (Router::Create).
inline std::shared_ptr<void> HoldRecords(const std::filesystem::path& file)
{
    HANDLE h = CreateFileW(file.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING, 0, nullptr);
    if (h == INVALID_HANDLE_VALUE)
        return nullptr;
    return std::shared_ptr<void>(h, [](void* handle) { CloseHandle(handle); });
}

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

// Written beside its place, under a name no other process or thread uses, and then renamed: a file with the final name
// is always a whole one. `replace` = false: a file that is there by then stays (another process was first).
inline bool WriteWhole(const std::filesystem::path& file, const Bytes& data, const std::atomic<bool>& cancel,
                       bool replace = true)
{
    const std::filesystem::path temp = std::filesystem::path(file) +=
        L"." + std::to_wstring(GetCurrentProcessId()) + L"." + std::to_wstring(GetCurrentThreadId()) + L".tmp";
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
    if (ok && MoveFileExW(temp.c_str(), file.c_str(), replace ? MOVEFILE_REPLACE_EXISTING : 0))
        return true;
    std::filesystem::remove(temp, ec);
    return false;
}

inline bool WriteWhenOther(const std::filesystem::path& file, const Bytes& data, const std::atomic<bool>& cancel)
{
    // Refused for a moment while another process reads or writes the same file (with the same content): tried again
    for (int tries = 0; tries < 50 && !cancel; ++tries)
    {
        Bytes there;
        if ((ReadSmall(file, cancel, there) && there == data) || WriteWhole(file, data, cancel))
            return true;
        std::error_code ec;
        if (!std::filesystem::exists(file, ec)) // nobody has it: the folder cannot be written
            return false;
        std::this_thread::sleep_for(std::chrono::milliseconds(10));
    }
    return false;
}

inline std::string RecordsName(int number, const char* extension)
{
    return "int8_set" + std::to_string(number) + extension;
}

// What says which weights set, own records and plan a cache folder was made for. Its write time is the folder's last
// use.
inline constexpr const char* kMadeFor = "made_for.txt";

// Unfinished files of a game that was closed while it wrote (over 200 MB). One that is being written cannot be deleted,
// and one that is about to get its final name is younger than a minute.
inline void RemoveLeftovers(const std::filesystem::path& dir)
{
    std::vector<std::filesystem::path> old;
    std::error_code ec;
    const auto now = std::filesystem::file_time_type::clock::now();
    std::filesystem::directory_iterator it(dir, ec);
    for (; !ec && it != std::filesystem::directory_iterator(); it.increment(ec))
    {
        std::error_code ignored;
        if (it->path().extension() == L".tmp" &&
            now - std::filesystem::last_write_time(it->path(), ignored) > std::chrono::minutes(1) && !ignored)
            old.push_back(it->path());
    }
    for (const auto& file : old)
        std::filesystem::remove(file, ec);
}

// Removes a cache folder's own files by name, then the folder when nothing else is in it. The records go first: while a
// process holds them, everything stays.
inline void RemoveCacheFolder(const std::filesystem::path& dir)
{
    std::error_code ec;
    for (int n = 1; n <= EngineRules::WeightsBNumbers::kMax; ++n)
    {
        std::filesystem::remove(dir / RecordsName(n, ".bin"), ec);
        if (ec)
            return;
    }
    for (int n = 1; n <= EngineRules::WeightsBNumbers::kMax; ++n)
        std::filesystem::remove(dir / RecordsName(n, ".txt"), ec);
    std::filesystem::remove(dir / "modelB_i8.plan", ec);
    std::filesystem::remove(dir / kMadeFor, ec);
    RemoveLeftovers(dir);
    std::filesystem::remove(dir, ec);
}

// After a write that failed: the folder goes unless it holds records, which are another process's then
inline void RemoveIfNoRecords(const std::filesystem::path& dir)
{
    std::error_code ec;
    for (int n = 1; n <= EngineRules::WeightsBNumbers::kMax; ++n)
        if (std::filesystem::exists(dir / RecordsName(n, ".bin"), ec) || ec)
            return;
    RemoveCacheFolder(dir);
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

// Weights sets that are not chosen any more leave over 200 MB each behind: besides `keep`, only the folders used last
// stay, and none that was not used for a month. One that a game runs cannot be deleted; that is no error.
inline constexpr size_t kKeepFolders = 4; // with `keep`
inline constexpr auto kKeepUnused = std::chrono::hours(24 * 30);
inline void RemoveUnused(const std::filesystem::path& cacheRoot, const std::filesystem::path& keep)
{
    std::vector<std::pair<std::filesystem::file_time_type, std::filesystem::path>> others;
    std::error_code ec;
    std::filesystem::directory_iterator it(cacheRoot, ec);
    for (; !ec && it != std::filesystem::directory_iterator(); it.increment(ec))
    {
        const std::filesystem::path dir = it->path();
        std::error_code ignored;
        if (dir.filename() == keep.filename() || dir.filename().wstring().rfind(L"modelB_", 0) != 0 ||
            !it->is_directory(ignored))
            continue;
        auto used = std::filesystem::last_write_time(dir / kMadeFor, ignored);
        if (ignored) // no note (yet)
            used = std::filesystem::last_write_time(dir, ignored);
        if (!ignored)
            others.push_back({ used, dir });
    }
    std::sort(others.begin(), others.end(), [](const auto& l, const auto& r) { return l.first > r.first; });
    const auto now = std::filesystem::file_time_type::clock::now();
    for (size_t i = 0; i < others.size(); ++i)
        if (i + 1 >= kKeepFolders || now - others[i].first > kKeepUnused)
            RemoveCacheFolder(others[i].second);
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
    ~Unpacking()
    {
        // Freed before the next one may start
        Bytes().swap(file);
        Bytes().swap(stock);
        Bytes().swap(out);
        Busy() = false;
    }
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

    if (job.found != nullptr)
        *job.found = true;

    // The records list: copied as it is, after a look that the plugin will take it
    Bytes list, ownList, plan;
    if (!ReadSmall(job.ownDir / RecordsName(job.stockNumber, ".txt"), cancel, ownList) ||
        !ReadSmall(job.ownDir / "modelB_i8.plan", cancel, plan))
        return end(State::OwnUnreadable, "its list or plan");
    const auto text = [](const Bytes& b)
    { return std::string_view(reinterpret_cast<const char*>(b.data()), b.size()); };
    if (!ReadSmall(job.choice.folder / listName, cancel, list) ||
        !EngineRules::RecordsListFits(text(list), text(ownList)))
        return end(State::Damaged, listName + " does not fit the kernel set's records");

    result.listCrc = WeightsDiff::Crc32(list.data(), list.size());

    // The list is part of the folder's name: other records or another list are another file to the plugin, which knows
    // its records by their path. So is the plan: two kernel sets can share the same own records and not the plan.
    const std::string planCrc = EngineRules::Hex8(WeightsDiff::Crc32(plan.data(), plan.size()));
    const std::string folderName =
        "modelB_" + EngineRules::Hex8(result.crc) + "_" + EngineRules::Hex8(result.listCrc) + "_" + planCrc;
    const fs::path dir = job.cacheRoot / folderName;
    const auto entryFor = [&](int number)
    { return EngineRules::File { RecordsName(number, ".bin"), job.stock.size, result.crc, {} }; };
    const auto stampFor = [&](int number) { return EngineRules::FolderStamp(dir, { entryFor(number) }, folderName); };
    const auto good = [&](int number)
    {
        const std::string stamp = stampFor(number); // empty = not there, or another size
        if (stamp.empty())
            return false;
        if (!verified.Has(stamp) &&
            !EngineRules::CheckFile(dir / RecordsName(number, ".bin"), entryFor(number), cancel))
            return false;
        verified.Add(stamp);
        return true;
    };

    // Unpacked before? Any number's file will do: the content decides. Held from before the look at it, so no other
    // game tidies it away in between.
    int cached = 0;
    std::shared_ptr<void> cachedHold;
    for (int n = 1; n <= EngineRules::WeightsBNumbers::kMax && cached == 0; ++n)
    {
        // Asked first: a file that another game finishes just after the look at it is not a damaged one
        const bool there = fs::exists(dir / RecordsName(n, ".bin"), ec);
        cachedHold = there ? HoldRecords(dir / RecordsName(n, ".bin")) : nullptr;
        if (there && good(n))
            cached = n;
        else
            cachedHold.reset();
        if (cancel)
            return end(State::Reading, {});
        if (there && cached == 0)
            fs::remove(dir / RecordsName(n, ".bin"), ec); // damaged: of no use to anybody
    }
    if (!numbers.HasRoom(job.kernelSet, job.stockNumber, folderName))
        return end(State::NoNumber, "all weights numbers are taken");

    std::shared_ptr<Unpacking> work;
    if (cached == 0)
    {
        work = BeginUnpacking(cancel);
        if (!work)
            return end(State::Reading, {});
        work->stockCrc = job.stock.crc;
        if (!ReadWhole(job.ownDir / RecordsName(job.stockNumber, ".bin"), job.stock.size, cancel, work->stock))
            return end(State::OwnUnreadable, "its records");
        if (!ReadWhole(diffFile, diffSize, cancel, work->file))
            return end(State::Damaged, diffName + " could not be read");
        if (!RunUnpacking(work, unpack, cancel))
            return end(State::Reading, {});
        if (work->status != WeightsDiff::Status::Ok)
        {
            // No memory or no unpacker is this PC's fault, not the file's
            const bool system =
                work->status == WeightsDiff::Status::OutOfMemory || work->status == WeightsDiff::Status::CannotUnpack;
            return end(system ? State::CannotUnpack : State::Damaged,
                       diffName + ": " + WeightsDiff::Reason(work->status) +
                           (work->osError != 0 ? " (error " + std::to_string(work->osError) + ")" : std::string()));
        }
    }

    // The records are good: now they get their number, and a file under it
    result.number = numbers.Assign(job.kernelSet, job.stockNumber, folderName, cached);
    const fs::path records = dir / RecordsName(result.number, ".bin");
    const std::string madeForText = job.choice.name + "\n" + EngineRules::Hex8(job.stock.crc) + "\n" + planCrc + "\n";
    const Bytes madeFor(madeForText.begin(), madeForText.end());
    fs::create_directories(dir, ec);
    RemoveLeftovers(dir);
    // First of all, so a game closed half way through does not leave records nothing would ever remove
    if (!fs::exists(dir / kMadeFor, ec))
        WriteWhole(dir / kMadeFor, madeFor, cancel);
    if (cached != result.number)
    {
        // Another process may have written the same file since: then it is used, never replaced or deleted
        bool there = good(result.number);
        if (!there && cached != 0)
        {
            fs::create_hard_link(dir / RecordsName(cached, ".bin"), records, ec);
            there = !ec;
            if (!there) // no hard links on this drive: a copy
            {
                Bytes copy;
                there = ReadWhole(dir / RecordsName(cached, ".bin"), job.stock.size, cancel, copy) &&
                        WriteWhole(records, copy, cancel, false);
            }
        }
        else if (!there)
        {
            there = WriteWhole(records, work->out, cancel, false);
            result.unpacked = there;
        }
        if (!there && !good(result.number))
        {
            RemoveIfNoRecords(dir);
            return end(State::CannotUnpack, EngineRules::PathText(dir) + " cannot be written");
        }
    }
    work.reset();
    // Another program (a virus scanner) can have it to itself for a moment
    for (int tries = 0; tries < 50 && !cancel && !(result.hold = HoldRecords(records)); ++tries)
        std::this_thread::sleep_for(std::chrono::milliseconds(10));
    if (!result.hold)
        return end(State::CannotOpen, EngineRules::PathText(records) + " cannot be opened");
    if (!WriteWhenOther(dir / RecordsName(result.number, ".txt"), list, cancel) ||
        !WriteWhenOther(dir / "modelB_i8.plan", plan, cancel))
        return end(State::CannotUnpack, EngineRules::PathText(dir) + " cannot be written");
    fs::last_write_time(dir / kMadeFor, fs::file_time_type::clock::now(), ec); // used now
    RemoveOlder(job.cacheRoot, dir, madeFor, cancel);
    RemoveUnused(job.cacheRoot, dir);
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
