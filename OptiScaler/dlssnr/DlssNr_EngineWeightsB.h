#pragma once
// [DlssNr] WeightsSetB on an INT8 or NVFP4 engine set: makes the folder the plugin reads Model B from out of a weights
// set's file for that kind. That file is a difference file (DlssNr_WeightsDiff.h) against the kernel set's own Model B
// records; the result (about 200 MB) is unpacked once into nr_kernels\cache\modelB_<CRC32 of the records>_<of their
// .txt>_<of the plan>\, under the names the plugin reads (EngineRules::ModelBFiles: int8_set<number>.bin and .txt, or
// the four .bin files and two lists of NVFP4) with a copy of the kernel set's plan. All of it runs on a worker thread
// of DlssNr_Engine.h and stops when that is cancelled. No config and no graphics API:
// tests/nr_engine_weights_b_smoke.cpp (INT8) and nr_engine_weights_b4_smoke.cpp (NVFP4) run it on real folders. The
// rules (names, numbers, words) are in DlssNr_EngineRules.h.
//
// "The records" below are all the .bin files of one weights number together, and their CRC32 is that of the files
// joined in order. So nobody knows which of several is the damaged one: they are good, or are made again, together.
//
// The cache is only trusted by content: the unpacked records are read once per session and must have the size and CRC32
// the difference file names; after that their size and write time stand for them (EngineRules::VerifiedSets), as for
// the kernel set's own files. The weights number is part of the file name and is given out per session: the number the
// cache already has is taken when it is free, otherwise the files get a second name (a hard link) in their folder.
//
// Two games can share one OptiScaler folder. So a file is written under a name of its own process and then renamed, one
// that is already there and good is used as it is, and the records in use are held open without the right to delete
// them (HoldRecords): Windows then refuses to let another process, or this one, take that name away. Another name of
// the same file (the hard link of another number) can still go; the held one keeps the content.
//
// Files are deleted by fixed names only, in folders this file made (IsCacheFolder), and never through a link. A set's
// own folder that is a link is not used at all. A cache folder that is itself a link is used, but nothing in it is
// deleted: not the unpacked records of older sets, and not damaged ones, which then stay in the way (DamagedStays).

#include "DlssNr_EngineRules.h"
#include "DlssNr_WeightsUnpack.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <filesystem>
#include <fstream>
#include <memory>
#include <span>
#include <string>
#include <string_view>
#include <thread>
#include <vector>

namespace DlssNr::EngineWeightsB
{
using Bytes = std::vector<unsigned char>;
using View = std::span<const unsigned char>;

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
    int stockNumber = 0;                              // model_b
    EngineRules::Kind kind = EngineRules::Kind::Int8; // of the kernel set
    EngineRules::OwnRecords stock;                    // the own records, as listed in set.txt
    std::atomic<bool>* found = nullptr; // set once there is a file for these records (the menu says it is being read)
};

struct Result
{
    EngineRules::WeightsBState state = EngineRules::WeightsBState::Stock;
    std::filesystem::path folder; // InUse: what the plugin is configured with
    int number = 0;
    uint32_t crc = 0;      // of the records in use
    uint32_t listCrc = 0;  // and of the weights set's .txt, which holds the blend weight
    bool unpacked = false; // unpacked now, not taken from the cache
    bool cancelled = false;
    std::string detail;         // for the log
    std::shared_ptr<void> hold; // InUse: keeps the records from being deleted
};

// Open for reading, shared for reading only. Null when it cannot be opened; `busy` = another program has it open and
// does not share it, for longer than the moment a virus scanner or another game's rename takes.
inline std::shared_ptr<void> HoldRecords(const std::filesystem::path& file, const std::atomic<bool>& cancel, bool& busy)
{
    busy = false;
    for (int tries = 0; tries < 50 && !cancel; ++tries)
    {
        HANDLE h = CreateFileW(file.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING, 0, nullptr);
        if (h != INVALID_HANDLE_VALUE)
        {
            busy = false;
            return std::shared_ptr<void>(h, [](void* handle) { CloseHandle(handle); });
        }
        const DWORD error = GetLastError();
        busy = error == ERROR_SHARING_VIOLATION || error == ERROR_LOCK_VIOLATION;
        if (!busy)
            break;
        std::this_thread::sleep_for(std::chrono::milliseconds(10));
    }
    return nullptr;
}

// A tag that stands for another place (a symbolic link, a junction, a mount point). Cloud-synced, compressed and
// deduplicated files and folders carry other tags: those are the real ones.
inline bool IsLinkTag(DWORD tag) { return IsReparseTagNameSurrogate(tag); }

// The entry itself is a link (asked of the entry, not of its target). The tag is read from the entry too, not from its
// folder's list, which learns of a new link only when the program that makes it lets go of it. When it cannot be read,
// nobody knows what the entry is, and it is left alone like a link.
inline bool IsLink(const std::filesystem::path& path)
{
    const DWORD attributes = GetFileAttributesW(path.c_str());
    if (attributes == INVALID_FILE_ATTRIBUTES || (attributes & FILE_ATTRIBUTE_REPARSE_POINT) == 0)
        return false;
    const HANDLE h =
        CreateFileW(path.c_str(), FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
                    OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS, nullptr);
    if (h == INVALID_HANDLE_VALUE)
        return true;
    FILE_ATTRIBUTE_TAG_INFO info {};
    const bool read = GetFileInformationByHandleEx(h, FileAttributeTagInfo, &info, sizeof(info)) != 0;
    CloseHandle(h);
    return !read || IsLinkTag(info.ReparseTag);
}

// A folder this file made: modelB_<8 hex>_<8 hex>, with or without _<8 hex>, a real folder in a real cache folder. The
// clean-up touches nothing else: a player may keep a copy or a link of his own beside them.
inline bool IsCacheFolder(const std::filesystem::path& dir)
{
    const std::wstring name = dir.filename().wstring();
    const std::wstring_view prefix = L"modelB";
    if (name.compare(0, prefix.size(), prefix) != 0 || (name.size() != 6 + 2 * 9 && name.size() != 6 + 3 * 9))
        return false;
    for (size_t i = prefix.size(); i < name.size(); ++i)
        if ((i - prefix.size()) % 9 == 0 ? name[i] != L'_' : name[i] > 0x7F || !isxdigit((int) name[i]))
            return false;
    const DWORD attributes = GetFileAttributesW(dir.c_str());
    return attributes != INVALID_FILE_ATTRIBUTES && (attributes & FILE_ATTRIBUTE_DIRECTORY) != 0 && !IsLink(dir) &&
           !IsLink(dir.parent_path());
}

// False when it is still there. A link is left alone, which is no failure.
inline bool RemoveFile(const std::filesystem::path& file)
{
    if (IsLink(file))
        return true;
    std::error_code ec;
    std::filesystem::remove(file, ec);
    return !ec;
}

// Adds the file to the end of `out`. False when it has another size or cannot be read.
inline bool AppendWhole(const std::filesystem::path& file, unsigned long long size, const std::atomic<bool>& cancel,
                        Bytes& out)
{
    std::error_code ec;
    if (std::filesystem::file_size(file, ec) != size || ec)
        return false;
    std::ifstream in(file, std::ios::binary);
    if (!in)
        return false;
    size_t at = out.size();
    out.resize(at + (size_t) size);
    while (at < out.size())
    {
        const size_t part = (std::min) (out.size() - at, (size_t) 4 << 20);
        if (cancel || !in.read(reinterpret_cast<char*>(out.data() + at), (std::streamsize) part))
            return false;
        at += part;
    }
    return true;
}

inline bool ReadWhole(const std::filesystem::path& file, unsigned long long size, const std::atomic<bool>& cancel,
                      Bytes& out)
{
    out.clear();
    return AppendWhole(file, size, cancel, out);
}

inline bool ReadSmall(const std::filesystem::path& file, const std::atomic<bool>& cancel, Bytes& out)
{
    std::error_code ec;
    const auto size = std::filesystem::file_size(file, ec);
    return !ec && size > 0 && size <= kMaxSmallFile && ReadWhole(file, size, cancel, out);
}

// Written beside its place, under a name no other process or thread uses, and then renamed: a file with the final name
// is always a whole one. `replace` = false: a file that is there by then stays (another process was first).
inline bool WriteWhole(const std::filesystem::path& file, View data, const std::atomic<bool>& cancel,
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

// The names of one weights number's .bin files (or, with ".txt" and the list stems, of its lists), in their order
inline std::vector<std::string> NumberedNames(const std::vector<std::string>& stems, int number, const char* extension)
{
    std::vector<std::string> names;
    for (const std::string& stem : stems)
        names.push_back(stem + std::to_string(number) + extension);
    return names;
}
inline std::vector<std::string> RecordsNames(EngineRules::Kind kind, int number)
{
    const EngineRules::ModelBFiles* files = EngineRules::ModelBFilesOf(kind);
    return files != nullptr ? NumberedNames(files->bins, number, ".bin") : std::vector<std::string>();
}

// Every kind that has Model B: a cache folder can be any one's
inline std::vector<const EngineRules::ModelBFiles*> EveryKind()
{
    return { EngineRules::ModelBFilesOf(EngineRules::Kind::Int8),
             EngineRules::ModelBFilesOf(EngineRules::Kind::Nvfp4) };
}

// Holds all of a number's records, or none: null when one cannot be opened (`busy`, `which`: as for HoldRecords, and
// the file)
inline std::shared_ptr<void> HoldAll(const std::filesystem::path& dir, const std::vector<std::string>& names,
                                     const std::atomic<bool>& cancel, bool& busy, std::filesystem::path& which)
{
    auto all = std::make_shared<std::vector<std::shared_ptr<void>>>();
    for (const std::string& name : names)
    {
        which = dir / name;
        all->push_back(HoldRecords(which, cancel, busy));
        if (!all->back())
            return nullptr;
    }
    return all;
}

// What says which weights set, own records and plan a cache folder was made for. Its write time is the folder's last
// use.
inline constexpr const char* kMadeFor = "made_for.txt";

// The name WriteWhole gives an unfinished one of our files: <file>[.<number>...].tmp
inline bool IsLeftoverName(const std::wstring& name)
{
    std::vector<std::string> files { kMadeFor };
    for (const auto* kind : EveryKind())
    {
        files.push_back(kind->plan);
        for (int n = 1; n <= EngineRules::WeightsBNumbers::kMax; ++n)
        {
            for (const std::string& file : NumberedNames(kind->bins, n, ".bin"))
                files.push_back(file);
            for (const std::string& file : NumberedNames(kind->lists, n, ".txt"))
                files.push_back(file);
        }
    }
    const std::wstring end = L".tmp";
    for (const std::string& ours : files)
    {
        const std::wstring file(ours.begin(), ours.end());
        if (name.size() >= file.size() + end.size() && name.compare(0, file.size(), file) == 0 &&
            name.compare(name.size() - end.size(), end.size(), end) == 0 &&
            name.find_first_not_of(L".0123456789", file.size()) == name.size() - end.size() + 1)
            return true;
    }
    return false;
}

// Unfinished files of a game that was closed while it wrote (over 200 MB). One that is being written cannot be deleted,
// and one that is about to get its final name is younger than a minute.
inline void RemoveLeftovers(const std::filesystem::path& dir)
{
    if (!IsCacheFolder(dir))
        return;
    std::vector<std::filesystem::path> old;
    std::error_code ec;
    const auto now = std::filesystem::file_time_type::clock::now();
    std::filesystem::directory_iterator it(dir, ec);
    for (; !ec && it != std::filesystem::directory_iterator(); it.increment(ec))
    {
        std::error_code ignored;
        if (IsLeftoverName(it->path().filename().wstring()) &&
            now - std::filesystem::last_write_time(it->path(), ignored) > std::chrono::minutes(1) && !ignored)
            old.push_back(it->path());
    }
    for (const auto& file : old)
        RemoveFile(file);
}

// Removes a cache folder's own files by name, then the folder when nothing else is in it. The records go first: while a
// process holds them, everything stays.
inline void RemoveCacheFolder(const std::filesystem::path& dir)
{
    if (!IsCacheFolder(dir))
        return;
    for (const auto* kind : EveryKind())
        for (int n = 1; n <= EngineRules::WeightsBNumbers::kMax; ++n)
            for (const std::string& file : NumberedNames(kind->bins, n, ".bin"))
                if (!RemoveFile(dir / file))
                    return;
    for (const auto* kind : EveryKind())
    {
        for (int n = 1; n <= EngineRules::WeightsBNumbers::kMax; ++n)
            for (const std::string& file : NumberedNames(kind->lists, n, ".txt"))
                RemoveFile(dir / file);
        RemoveFile(dir / kind->plan);
    }
    RemoveFile(dir / kMadeFor);
    RemoveLeftovers(dir);
    std::error_code ec;
    std::filesystem::remove(dir, ec); // (only when it is empty)
}

// After a write that failed: the folder goes unless it holds records, which are another process's then
inline void RemoveIfNoRecords(const std::filesystem::path& dir)
{
    std::error_code ec;
    for (const auto* kind : EveryKind())
        for (int n = 1; n <= EngineRules::WeightsBNumbers::kMax; ++n)
            for (const std::string& file : NumberedNames(kind->bins, n, ".bin"))
                if (std::filesystem::exists(dir / file, ec) || ec)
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
        if (dir.filename() != keep.filename() && IsCacheFolder(dir) && ReadSmall(dir / kMadeFor, cancel, there) &&
            there == madeFor)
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
        if (dir.filename() == keep.filename() || !IsCacheFolder(dir))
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

// One of the records in its place, and held from the moment it is there: with several, the ones that are done would
// otherwise look like a damaged half to another game until the last one is. A file that is already there is used when
// it is this one (another game was first), and replaced when it is not, unless a link says hands off. Null when that
// did not work; `stays`: because of that link. `written`: it is this call's own.
inline std::shared_ptr<void> PlaceRecords(const std::filesystem::path& file, View data, const std::atomic<bool>& cancel,
                                          bool& busy, bool& written, bool& stays)
{
    written = stays = false;
    for (int tries = 0; tries < 3 && !cancel; ++tries)
    {
        const bool now = WriteWhole(file, data, cancel, false);
        written = now || written; // (written by an earlier try and not opened then: still ours to take away again)
        auto hold = HoldRecords(file, cancel, busy);
        if (busy)
            return nullptr;
        if (hold == nullptr) // the folder cannot be written, or another game took it away for a half one
        {
            stays = IsLink(file); // (a link to nothing is in the way)
            continue;
        }
        Bytes there;
        if (now ||
            (ReadWhole(file, data.size(), cancel, there) && std::equal(there.begin(), there.end(), data.begin())))
            return hold;
        hold.reset();
        written = false; // somebody else's by now
        stays = !IsCacheFolder(file.parent_path()) || IsLink(file);
        if (stays || !RemoveFile(file))
            return nullptr;
    }
    return nullptr;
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
    const EngineRules::ModelBFiles* kind = EngineRules::ModelBFilesOf(job.kind);
    if (job.choice.name.empty() || kind == nullptr)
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
    const std::string diffName = EngineRules::WeightsFileName(job.kind, job.stock.crc, ".diff");
    const std::string listName = EngineRules::WeightsFileName(job.kind, job.stock.crc, ".txt");
    switch (EngineRules::FindWeightsFiles(job.kind, names, job.stock.crc))
    {
    case EngineRules::WeightsFiles::None:
        return end(State::NoFile, "no " + diffName);
    case EngineRules::WeightsFiles::OtherStock:
        return end(State::OtherStock, "no " + diffName);
    case EngineRules::WeightsFiles::Incomplete:
        return end(State::Damaged, diffName + " or " + listName + " is missing");
    case EngineRules::WeightsFiles::Found:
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

    // The lists: taken as they are, after a look that the plugin will take them
    Bytes list, plan;
    std::vector<std::string> ownLists;
    const auto text = [](const Bytes& b)
    { return std::string_view(reinterpret_cast<const char*>(b.data()), b.size()); };
    for (const std::string& name : NumberedNames(kind->lists, job.stockNumber, ".txt"))
    {
        Bytes own;
        if (!ReadSmall(job.ownDir / name, cancel, own))
            return end(State::OwnUnreadable, "its list or plan");
        ownLists.emplace_back(text(own));
    }
    if (!ReadSmall(job.ownDir / kind->plan, cancel, plan))
        return end(State::OwnUnreadable, "its list or plan");
    std::vector<std::string> lists;
    if (ReadSmall(job.choice.folder / listName, cancel, list))
        lists = EngineRules::ListsFrom(job.kind, text(list), job.stock, ownLists);
    if (lists.empty())
        return end(State::Damaged, listName + " does not fit the kernel set's records");

    result.listCrc = WeightsDiff::Crc32(list.data(), list.size());

    // The list is part of the folder's name: other records or another list are another file to the plugin, which knows
    // its records by their path. So is the plan: two kernel sets can share the same own records and not the plan.
    const std::string planCrc = EngineRules::Hex8(WeightsDiff::Crc32(plan.data(), plan.size()));
    const std::string folderName =
        "modelB_" + EngineRules::Hex8(result.crc) + "_" + EngineRules::Hex8(result.listCrc) + "_" + planCrc;
    const fs::path dir = job.cacheRoot / folderName;
    if (IsLink(dir)) // somebody else's folder: nothing is written or replaced in it
        return end(State::Linked, EngineRules::PathText(dir) + " is a link");
    if (IsLink(job.cacheRoot) && !fs::exists(job.cacheRoot, ec)) // nowhere to unpack to
        return end(State::Linked, EngineRules::PathText(job.cacheRoot) + " is a link to a place that is not there");
    const auto entriesFor = [&](int number)
    {
        std::vector<EngineRules::File> entries;
        const auto recordsNames = RecordsNames(job.kind, number);
        for (size_t i = 0; i < recordsNames.size(); ++i)
            entries.push_back({ recordsNames[i], job.stock.parts[i].size, 0, {} });
        return entries;
    };
    const auto stampFor = [&](int number) { return EngineRules::FolderStamp(dir, entriesFor(number), folderName); };
    const auto good = [&](int number)
    {
        const std::string stamp = stampFor(number); // empty = not there, or another size
        if (stamp.empty())
            return false;
        if (!verified.Has(stamp) && !EngineRules::CheckJoined(dir, entriesFor(number), result.crc, cancel))
            return false;
        verified.Add(stamp);
        return true;
    };

    // Unpacked before? Any number's file will do: the content decides. Held from before the look at it, so no other
    // game tidies it away in between.
    int cached = 0;
    std::string stays; // damaged ones that may not be deleted
    std::shared_ptr<void> cachedHold;
    for (int n = 1; n <= EngineRules::WeightsBNumbers::kMax && cached == 0; ++n)
    {
        // Asked first: a file that another game finishes just after the look at it is not a damaged one
        const auto recordsNames = RecordsNames(job.kind, n);
        std::vector<fs::path> there;
        for (const std::string& name : recordsNames)
            if (fs::exists(dir / name, ec) || IsLink(dir / name)) // (a link to nothing is in the way as well)
                there.push_back(dir / name);
        if (there.empty())
            continue;
        bool busy = false;
        fs::path which;
        cachedHold = HoldAll(dir, recordsNames, cancel, busy, which);
        if (busy && !cancel) // it cannot be read, so nobody knows that it is damaged
            return end(State::CannotOpen, EngineRules::PathText(which) + " is in use by another program");
        if (good(n))
            cached = n;
        else
            cachedHold.reset();
        if (cancel)
            return end(State::Reading, {});
        if (cached != 0)
            break;
        // Damaged, or some of them missing: of no use to anybody. (Another game that is just writing them holds each
        // one that is done, and those stay.) What may not be deleted is only known to be damaged when all of them are
        // there: next to missing ones they may be good, from a start that was cut short or a game that is just writing
        // them. PlaceRecords looks at each of those by itself.
        bool kept = false;
        for (const fs::path& file : there)
            if (IsCacheFolder(dir) && !IsLink(file))
                RemoveFile(file);
            else
                kept = true;
        if (kept && there.size() == recordsNames.size())
            stays = EngineRules::PathText(there.size() == 1 ? there[0] : dir) + ", number " + std::to_string(n);
    }
    if (cached == 0 && !stays.empty())
        return end(State::DamagedStays, stays + ": damaged, and left there because of a link");
    if (!numbers.HasRoom(job.kernelSet, job.stockNumber, folderName))
        return end(State::NoNumber, "all weights numbers are taken");

    std::shared_ptr<Unpacking> work;
    if (cached == 0)
    {
        work = BeginUnpacking(cancel);
        if (!work)
            return end(State::Reading, {});
        work->stockCrc = job.stock.crc;
        const auto ownNames = RecordsNames(job.kind, job.stockNumber);
        work->stock.reserve((size_t) job.stock.size);
        for (size_t i = 0; i < ownNames.size(); ++i)
            if (!AppendWhole(job.ownDir / ownNames[i], job.stock.parts[i].size, cancel, work->stock))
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

    // Looked at again: the unpacking took seconds, in which somebody may have put a link there
    fs::create_directories(dir, ec);
    if (IsLink(dir))
        return end(State::Linked, EngineRules::PathText(dir) + " is a link");
    // The records are good: now they get their number, and a file under it
    result.number = numbers.Assign(job.kernelSet, job.stockNumber, folderName, cached);
    const auto recordsNames = RecordsNames(job.kind, result.number);
    const std::string madeForText = job.choice.name + "\n" + EngineRules::Hex8(job.stock.crc) + "\n" + planCrc + "\n";
    const Bytes madeFor(madeForText.begin(), madeForText.end());
    RemoveLeftovers(dir);
    // First of all, so a game closed half way through does not leave records nothing would ever remove
    if (!fs::exists(dir / kMadeFor, ec))
        WriteWhole(dir / kMadeFor, madeFor, cancel);
    if (cached != result.number)
    {
        // Another process may have written the same files since: then they are used, never replaced or deleted
        bool there = good(result.number), busy = false, inTheWay = false;
        fs::path which;
        const auto cachedNames = cached != 0 ? RecordsNames(job.kind, cached) : std::vector<std::string>();
        std::vector<std::shared_ptr<void>> placed; // held until all are there, and then with result.hold
        std::vector<fs::path> ours;                // written just now
        size_t at = 0;                             // of the file in the joined records
        for (size_t i = 0; !there && i < recordsNames.size() && placed.size() == i; ++i)
        {
            which = dir / recordsNames[i];
            bool written = false;
            const size_t size = (size_t) job.stock.parts[i].size;
            if (cached != 0)
            {
                fs::create_hard_link(dir / cachedNames[i], which, ec);
                std::shared_ptr<void> hold = !ec ? HoldRecords(which, cancel, busy) : nullptr;
                Bytes copy; // no hard links on this drive, or a file in the way: a copy
                if (hold == nullptr && !busy && ReadWhole(dir / cachedNames[i], size, cancel, copy))
                    hold = PlaceRecords(which, copy, cancel, busy, written, inTheWay);
                if (hold)
                    placed.push_back(std::move(hold));
            }
            else if (auto hold =
                         PlaceRecords(which, View(work->out).subspan(at, size), cancel, busy, written, inTheWay))
                placed.push_back(std::move(hold));
            if (written)
                ours.push_back(which);
            at += size;
        }
        if (!there)
        {
            there = placed.size() == recordsNames.size();
            result.unpacked = there && cached == 0;
        }
        if (!there && !good(result.number))
        {
            placed.clear();
            for (const fs::path& file : ours) // half of nothing, which would look like damage the next time
                RemoveFile(file);
            if (busy)
                return end(State::CannotOpen, EngineRules::PathText(which) + " is in use by another program");
            if (inTheWay)
                return end(State::DamagedStays,
                           EngineRules::PathText(which) + ": damaged, and left there because of a link");
            RemoveIfNoRecords(dir);
            return end(State::CannotUnpack, EngineRules::PathText(dir) + " cannot be written");
        }
        result.hold = HoldAll(dir, recordsNames, cancel, busy, which); // (before `placed` lets go)
    }
    work.reset();
    if (!result.hold)
    {
        bool busy = false;
        fs::path which;
        result.hold = HoldAll(dir, recordsNames, cancel, busy, which);
        if (!result.hold)
            return end(State::CannotOpen, EngineRules::PathText(which) + " cannot be opened");
    }
    bool written = WriteWhenOther(dir / kind->plan, plan, cancel);
    const auto listNames = NumberedNames(kind->lists, result.number, ".txt");
    for (size_t i = 0; i < listNames.size(); ++i)
        written = WriteWhenOther(dir / listNames[i], Bytes(lists[i].begin(), lists[i].end()), cancel) && written;
    if (!written)
        return end(State::CannotUnpack, EngineRules::PathText(dir) + " cannot be written");
    // Used now (on a link the time would be its target's)
    if (!IsLink(dir / kMadeFor))
        fs::last_write_time(dir / kMadeFor, fs::file_time_type::clock::now(), ec);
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
