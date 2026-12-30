#pragma once
// Engine sets: the runtime side. When the latched kernel set is an engine set (its set.txt says
// engine=nvfp4, int8 or fp8) this reads its manifest, checks the files the chosen weights name needs against it once
// per session on a worker thread (Base runs until that is done), loads the set's own plugin DLL by its full path and
// tells the router (DlssNr_EngineRouter.h) it may run. A set either holds its files (a folder named like its kind) or
// says files_from=<folder>: the files are then in that folder of the OptiScaler folder, put there by the player, and
// only the plugin and set.txt are the set's. Every set folder has its own copy of the plugin, and a loaded plugin stays
// loaded: the router keeps which plugin made which feature. A Preset B weights set ([DlssNr] WeightsSetB) with a file
// for an INT8 or NVFP4 set is unpacked and checked too (DlssNr_EngineWeightsB.h), on a worker of its own once the
// engine set is ready: both models run as they are (Model B on the set's own records at first) until it is. The rules
// are in DlssNr_EngineRules.h; nothing here touches the render path.
#include "DlssNr_EngineRouter.h"
#include "DlssNr_EngineWeightsB.h"

#ifndef NR_ENGINE_HOST_TEST
#include <Config.h> // the log macros and the Windows types; tests/nr_engine_state_smoke.cpp brings its own
#endif

#include <array>
#include <atomic>
#include <chrono>
#include <filesystem>
#include <fstream>
#include <mutex>
#include <string>
#include <thread>

namespace DlssNr::Engine
{
inline EngineRouter::Router& Route()
{
    static auto* router = new EngineRouter::Router;
    return *router;
}

struct State
{
    std::mutex mutex;
    bool seen = false;          // OnLatch has looked at least once
    std::string seenName;       // the latched set it looked at last (an ordinary set too)
    std::string name;           // the latched engine set, empty = none
    std::string weightsName;    // [DlssNr] WeightsSetA as it was looked at (what a try again checks)
    int weightsNumber = -1;     // the weights number the files were checked for
    std::filesystem::path root; // OptiScaler\nr_kernels
    EngineRules::Manifest manifest;
    bool manifestOk = true;
    bool manifestNewer = false; // the manifest asks for an engine or format this OptiScaler does not know
    EngineRules::Kind kind = EngineRules::Kind::Nvfp4; // of the latched engine set
    std::string gpuName, gpuRefusal;
    unsigned vendorId = 0; // of the adapter (0 = not known)
    std::atomic<bool> checking { false };
    std::atomic<unsigned long long> checked { 0 }; // bytes read so far
    std::atomic<bool> cancel { false };
    unsigned long long total = 0; // bytes to read
    std::string damaged;          // the first file that does not match
    // Model B (INT8 and NVFP4 sets that carry its files): the first of its files that is missing or damaged, and
    // whether it can run (files fine, the plugin has the export). A fault here leaves Model A running and Preset B on
    // the DLL.
    std::string damagedB;
    std::string damagedBFrom; // the files_from folder when it is one of that folder's (packb.)
    // the plugin does not run Model B on this kind (not damage: copying the folder again is the way out)
    bool modelBOld = false;
    bool modelBOk = false;
    // [DlssNr] WeightsSetB as it was looked at (or is being), and what became of it: Model B runs that set's records
    // or, in every other state, the set's own
    EngineWeightsB::Choice weightsB;
    EngineRules::WeightsBState weightsBState = EngineRules::WeightsBState::Stock;
    std::string weightsBKey;              // the records in use, for the rebuild key ("" = the set's own)
    std::shared_ptr<void> weightsBHold;   // ... kept from being deleted
    std::string weightsBSaid;             // the last fault that was logged (a second look at the same one is silent)
    std::atomic<bool> readingB { false }; // there is a file for this set, and it is being read
    // Only that choice moved: it is prepared here while the engine runs on, and taken over by the next OnLatch
    std::thread workerB;
    std::atomic<bool> cancelB { false };
    std::atomic<bool> doneB { false }; // resultB is written (by the worker, before this) and may be taken
    EngineWeightsB::Result resultB;
    bool preparingB = false;
    bool droppedB = false;    // what was prepared for weightsB was thrown away: it has to be looked at again
    bool wantedB = false;     // a pass runs Model B on the engine: otherwise the choice is not looked at
    EngineWeightsB::Job jobB; // what every preparation for the latched set is given, without the choice
    bool dllHasSmall = false; // the model DLL is known to have the small network (SetModelDll)
    std::string filesRefusal; // the files_from folder is missing or another version (EngineRules::FilesFromLine)
    bool dllFailed = false;
    std::string dllReason; // why the plugin cannot run its kind, in words (empty = it would not load)
    bool verified = false; // files matched and the plugin is loaded
    std::thread worker;
    std::mutex life; // one OnLatch / Retry at a time: they stop and start the worker, which must not interleave
    void* driverQuery = nullptr; // the driver's own nvapi_QueryInterface (null = the system's)
};

inline State& S()
{
    static auto* state = new State;
    return *state;
}

// The sets whose files matched their manifest this session: switching back to one reads nothing again unless a file or
// the manifest changed (EngineRules::FolderStamp)
inline EngineRules::VerifiedSets& Verified()
{
    static auto* sets = new EngineRules::VerifiedSets;
    return *sets;
}

// The weights numbers Model B's records got this session. Only the check's worker thread uses them, one at a time.
inline EngineRules::WeightsBNumbers& WeightsBNumbers()
{
    static auto* numbers = new EngineRules::WeightsBNumbers;
    return *numbers;
}

// The log prefix names the kind of the set that is latched (a plugin's own lines come from its thread of the render
// path)
inline std::atomic<int>& LatchedKind()
{
    static std::atomic<int> kind { (int) EngineRules::Kind::Nvfp4 };
    return kind;
}

inline void LogLine(const char* line)
{
    LOG_INFO("{} engine: {}", EngineRules::KindLabel((EngineRules::Kind) LatchedKind().load()), line ? line : "");
}

// Test hook: stands in for LoadLibrary and GetProcAddress, so the host test can reach "verified" with a stub plugin.
// Fills the plugin and the reason and says whether the plugin loaded. Null = the real load.
using LoaderFn = bool (*)(const std::filesystem::path& dll, EngineRouter::Plugin& plugin, std::string& reason);
inline LoaderFn& TestLoader()
{
    static LoaderFn fn = nullptr;
    return fn;
}

// Test hook: stands in for the Windows unpacker
inline WeightsDiff::Unpack& TestUnpack()
{
    static WeightsDiff::Unpack fn;
    return fn;
}
inline WeightsDiff::Unpack Unpacker()
{
    return TestUnpack() ? TestUnpack() : WeightsDiff::Unpack(WeightsDiff::UnpackLzms);
}

// Not under s.mutex. The unpacking itself is let go of, so this does not wait for it (EngineWeightsB::RunUnpacking).
inline void StopWorkerB(State& s)
{
    s.cancelB = true;
    if (s.workerB.joinable())
        s.workerB.join();
    s.cancelB = false;
    s.doneB = false;
    s.readingB = false;
    s.resultB = {};
    std::lock_guard<std::mutex> lock(s.mutex);
    s.preparingB = false;
}

// Under s.mutex, the engine set verified and its Model B fine: what became of the Preset B weights set, for the router,
// the key and the log
inline void TakeWeightsB(State& s, const EngineWeightsB::Job& job, EngineWeightsB::Result result)
{
    const char* label = EngineRules::KindLabel(s.manifest.kind);
    const bool use = result.state == EngineRules::WeightsBState::InUse;
    const std::wstring own = job.ownDir.wstring();
    const std::string keyBefore = s.weightsBKey;
    if (use)
        Route().SetModelB(true, result.folder.wstring(), result.number, own, job.stockNumber);
    else
        Route().SetModelB(true, own, job.stockNumber);
    s.weightsBState = result.state;
    s.weightsBKey = use ? "|w" + std::to_string(result.number) + ":" + EngineRules::Hex8(result.crc) + "." +
                              EngineRules::Hex8(result.listCrc)
                        : std::string();
    s.weightsBHold = std::move(result.hold);
    const std::string line = EngineRules::WeightsBLine(result.state, job.kernelSet, job.kind);
    const std::string said = use || line.empty() ? std::string() : job.choice.name + "|" + line + "|" + result.detail;
    if (use && s.weightsBKey != keyBefore) // (picked again and still the same file: nothing to say)
        LOG_INFO("{} engine: Preset B weights '{}': {} ({}, weights number {}, {})", label, job.choice.name, line,
                 result.detail, result.number, result.unpacked ? "unpacked now" : "from the cache");
    else if (!said.empty() && said != s.weightsBSaid)
        LOG_WARN("{} engine: Preset B weights '{}': {} ({})", label, job.choice.name, line, result.detail);
    s.weightsBSaid = said;
}

inline void StopWorker(State& s)
{
    s.cancel = true;
    if (s.worker.joinable())
        s.worker.join();
    s.cancel = false;
}

// What one check is given: the files to read and where, the plugin, and the pack folder the plugin is configured with
struct Job
{
    std::filesystem::path filesRoot; // the files of the list are relative to this
    std::filesystem::path dllPath;   // the plugin, loaded by this full path only
    EngineRules::Manifest manifest;
    std::vector<EngineRules::File> files; // the ones the chosen weights name needs
    std::wstring packDir;
    std::string stamp;
    // Model B: its files are in the set's own folder (not filesRoot), checked apart from Model A's
    std::filesystem::path setDir;
    std::vector<EngineRules::File> filesB;
    std::vector<EngineRules::File> packB; // relative to filesRoot
    std::string stampB;                   // of both
};

// The whole check on a worker thread: files, then the plugin. Ends with the router told the engine is ready, or with
// the reason in the state.
inline void Verify(State* s, Job job)
{
    const EngineRules::Manifest& manifest = job.manifest;
    const EngineRules::Kind kind = manifest.kind;
    const char* label = EngineRules::KindLabel(kind);
    s->checked = 0;
    s->checking = true;
    std::string damaged;
    // A set whose files were all checked this session (same folder, manifest, sizes and write times) is not read again
    const bool alreadyChecked = Verified().Has(job.stamp);
    for (const auto& entry : job.files)
    {
        if (alreadyChecked)
            break;
        if (s->cancel)
        {
            s->checking = false;
            return;
        }
        if (!EngineRules::CheckFile(job.filesRoot / std::filesystem::path(entry.path).make_preferred(), entry,
                                    s->cancel, &s->checked))
        {
            if (s->cancel)
            {
                s->checking = false;
                return;
            }
            damaged = entry.path.substr(
                entry.path.find_last_of('/') == std::string::npos ? 0 : entry.path.find_last_of('/') + 1);
            break;
        }
    }
    if (damaged.empty() && !alreadyChecked)
        Verified().Add(job.stamp);

    // Model B's files, only when Model A's are fine; a fault here is Preset B's alone (Model A and the plugin go on)
    std::string damagedB;
    bool damagedInPack = false; // it is one of the pack's, not of the set's own
    if (damaged.empty() && !job.filesB.empty())
    {
        const bool alreadyCheckedB = Verified().Has(job.stampB);
        for (size_t i = 0; i < job.filesB.size() + job.packB.size(); ++i)
        {
            if (alreadyCheckedB)
                break;
            if (s->cancel)
            {
                s->checking = false;
                return;
            }
            const bool inPack = i >= job.filesB.size();
            const EngineRules::File& entry = inPack ? job.packB[i - job.filesB.size()] : job.filesB[i];
            if (!EngineRules::CheckFile((inPack ? job.filesRoot : job.setDir) /
                                            std::filesystem::path(entry.path).make_preferred(),
                                        entry, s->cancel, &s->checked))
            {
                if (s->cancel)
                {
                    s->checking = false;
                    return;
                }
                damagedB = entry.path.substr(
                    entry.path.find_last_of('/') == std::string::npos ? 0 : entry.path.find_last_of('/') + 1);
                damagedInPack = inPack;
                break;
            }
        }
        if (damagedB.empty() && !alreadyCheckedB)
            Verified().Add(job.stampB);
    }

    bool dllFailed = false;
    std::string dllReason;
    HMODULE dll = nullptr;
    EngineRouter::Plugin plugin;
    plugin.reuse = EngineRules::KindHasReuse(kind);
    plugin.holdsWeights = EngineRules::KindHoldsWeights(kind);
    plugin.holdsWeightsB = EngineRules::KindHoldsWeightsB(kind);
    if (damaged.empty() && TestLoader() != nullptr)
    {
        dll = TestLoader()(job.dllPath, plugin, dllReason) ? (HMODULE) 1 : nullptr;
    }
    else if (damaged.empty())
    {
        // By full path, from the set's own folder: a plugin is code that runs in the game, so it is never found by
        // searching
        dll = LoadLibraryExW(job.dllPath.c_str(), nullptr, LOAD_WITH_ALTERED_SEARCH_PATH);
        if (dll != nullptr)
        {
            auto P = [&](const char* name) { return (void*) GetProcAddress(dll, name); };
            plugin.create = (EngineRouter::CreateFn) P("dlssnr_call_create");
            plugin.evaluate = (EngineRouter::EvaluateFn) P("dlssnr_call_evaluate_v2");
            plugin.release = (EngineRouter::ReleaseFn) P("dlssnr_call_release");
            plugin.error = (const char* (*) ()) P("dlssnr_call_error");
            plugin.configure = (int (*)(const wchar_t*, int)) P("nr_engine_configure");
            plugin.configureB = (int (*)(const wchar_t*, int)) P("nr_engine_configure_b");
            plugin.modelBKinds = (int (*)()) P("nr_engine_model_b_kinds");
            plugin.setReuse = (void (*)(int)) P("nr_engine_set_reuse");
            plugin.releaseDevice = (void (*)(ID3D12Device*)) P("nr_engine_release_device");
            plugin.retireIdle = (unsigned long long (*)(ID3D12Device*, unsigned, unsigned)) P("nr_engine_retire_idle");
            plugin.freeRetired = (void (*)(ID3D12Device*, unsigned long long)) P("nr_engine_free_retired");
            plugin.id = (uintptr_t) dll;
            // The plugin must be told which kind it runs, before anything else. One that is too old to know kinds
            // (NVFP4 only), or that does not run this kind, is refused with its own words, so the wrong code never runs
            dllReason =
                EngineRules::CheckPluginKind(kind, (int (*)(int)) P("nr_engine_set_kind"), plugin.error, manifest.dll);
            // A list made for one host release only runs with a plugin built from the same one
            if (dllReason.empty())
                dllReason = EngineRules::CheckHostVersion(
                    manifest.hostVersion, (const char* (*) ()) P("nr_engine_host_version"), manifest.dll);
            if (!dllReason.empty())
                plugin.create = nullptr;
            if (auto setQuery = (void (*)(void*)) P("nr_engine_set_driver_query"))
            {
                void* query = nullptr;
                {
                    std::lock_guard<std::mutex> lock(s->mutex);
                    query = s->driverQuery;
                }
                setQuery(query);
            }
            if (auto setLog = (void (*)(void (*)(const char*))) P("nr_engine_set_log"))
                setLog(&LogLine);
        }
    }
    if (damaged.empty())
    {
        dllFailed = !plugin.Usable() || plugin.releaseDevice == nullptr;
        if (dllFailed && dll == nullptr)
            LOG_ERROR("{} engine: {} would not load (error {})", label, EngineRules::PathText(job.dllPath),
                      GetLastError());
        else if (dllFailed)
            LOG_ERROR("{} engine: {} cannot be used: {}", label, EngineRules::PathText(job.dllPath),
                      dllReason.empty() ? std::string("its exports are incomplete") : dllReason);
    }

    // A plugin that cannot run Model B on this kind is a set without it, with its own words: nothing is damaged and
    // looking again does not help
    const bool modelBOld = !job.filesB.empty() && damaged.empty() && !dllFailed && damagedB.empty() &&
                           !EngineRules::PluginRunsModelB(kind, plugin.configureB != nullptr, plugin.modelBKinds);
    const bool modelBOk = !job.filesB.empty() && damaged.empty() && !dllFailed && damagedB.empty() && !modelBOld;

    std::lock_guard<std::mutex> lock(s->mutex);
    s->damaged = damaged;
    s->damagedB = damagedB;
    s->damagedBFrom = damagedInPack ? manifest.filesFrom : std::string();
    s->modelBOld = modelBOld;
    s->dllFailed = dllFailed;
    s->dllReason = dllReason;
    s->verified = damaged.empty() && !dllFailed;
    s->modelBOk = s->verified && modelBOk;
    if (s->verified)
    {
        Route().SetPlugin(plugin);
        Route().SetState(true, true, job.packDir);
        LOG_INFO("{} engine: files checked ({} files), plugin loaded", label, job.files.size());
        if (s->modelBOk)
            LOG_INFO("{} engine: Model B files checked ({} files), Preset B runs on this set", label,
                     job.filesB.size() + job.packB.size());
        else if (!damagedB.empty())
            LOG_ERROR("{} engine: {} is missing or damaged; Preset B runs the DLL's own kernels", label, damagedB);
        else if (modelBOld)
            LOG_ERROR("{} engine: {} is too old for Model B; Preset B runs the DLL's own kernels", label, manifest.dll);
        if (s->modelBOk)
            TakeWeightsB(*s, s->jobB, {}); // the set's own; the player's weights set is LookAtWeightsB's
    }
    else
    {
        if (!damaged.empty())
            LOG_ERROR("{} engine: {} does not match the manifest; Base runs", label, damaged);
        Route().SetState(true, false, job.packDir);
    }
    // Last: the check is over when the router has been told what it found
    s->checking = false;
}

// The adapter's name, for the generation check (before the first latch)
inline void SetAdapter(const std::string& name, unsigned vendorId = 0)
{
    State& s = S();
    std::lock_guard<std::mutex> lock(s.mutex);
    s.gpuName = name;
    s.vendorId = vendorId;
}

// The driver's own nvapi_QueryInterface for the plugin (before the first latch)
inline void SetDriverQuery(void* query)
{
    State& s = S();
    std::lock_guard<std::mutex> lock(s.mutex);
    s.driverQuery = query;
}

// The player picked the Preset B weights set again, or flipped the Neural Rendering switch: the next OnLatch with a
// pass that runs Model B looks at that file again. It may have been put right, or be a newer one than the one that
// runs; the same file gives the same key, so nothing is built again. The engine set itself is not checked again for it.
inline std::atomic<bool>& RetryBRequested()
{
    static std::atomic<bool> wanted { false };
    return wanted;
}
inline void RequestRetryB() { RetryBRequested().store(true); }

// The engine set is as it was: what the Preset B weights set needs. Never marks the engine as being checked, so every
// pass runs on. Under s.life.
inline void LookAtWeightsB(State& s, const EngineWeightsB::Choice& choice, bool wanted)
{
    // One the player has moved on from goes at once, whether or not a pass runs Model B: a result that is ready holds
    // its file open
    if (s.preparingB && s.weightsB != choice)
    {
        StopWorkerB(s);
        std::lock_guard<std::mutex> lock(s.mutex);
        s.droppedB = true;
    }
    // The worker is at its end: this does not wait. While no pass runs Model B the result stays where it is: taking it
    // would build the Model A passes again for nothing.
    if (s.doneB && wanted)
    {
        if (s.workerB.joinable())
            s.workerB.join();
        s.doneB = false;
        s.readingB = false;
        std::lock_guard<std::mutex> lock(s.mutex);
        s.preparingB = false;
        EngineWeightsB::Job job = s.jobB;
        job.choice = s.weightsB;
        TakeWeightsB(s, job, std::move(s.resultB));
        s.resultB = {};
    }
    {
        std::lock_guard<std::mutex> lock(s.mutex);
        s.wantedB = wanted;
        // A request to look again waits until a look is possible, and for the end of the one that is running: that one
        // may have read the file before the player put another there
        if (!wanted || !s.verified || !s.modelBOk || s.preparingB)
            return;
        const bool again = RetryBRequested().exchange(false);
        const bool canChange = s.weightsBState == EngineRules::WeightsBState::InUse ||
                               EngineRules::WeightsBRetry(s.weightsBState) || Route().ModelBFellBack();
        if (!s.droppedB && s.weightsB == choice && (!again || !canChange))
            return;
    }
    StopWorkerB(s); // (nothing is being prepared: its thread is let go of)
    std::lock_guard<std::mutex> lock(s.mutex);
    s.droppedB = false;
    if (choice.name.empty()) // back to the set's own: nothing to read
    {
        s.weightsB = choice;
        TakeWeightsB(s, s.jobB, {});
        return;
    }
    s.weightsB = choice;
    s.preparingB = true;
    EngineWeightsB::Job job = s.jobB;
    job.choice = choice;
    s.workerB = std::thread(
        [&s, job]
        {
            s.resultB = EngineWeightsB::Prepare(job, WeightsBNumbers(), Verified(), s.cancelB, Unpacker());
            s.doneB = true;
        });
}

// The latched set moved, or the Preset A weights name now means another weights number (the files of the new weights
// are checked before the next create), or the player asked to try again (`again`): the whole check. A Preset B weights
// set that moved alone is LookAtWeightsB's; `wantsB` says whether a pass runs Model B on the engine at all. `latched`
// is the effective folder name, empty for Base; `root` is OptiScaler\nr_kernels. Called on the render thread wherever
// the latch is looked at.
inline void OnLatch(const std::string& latched, const std::filesystem::path& root,
                    const std::string& weightsName = std::string(), bool again = false,
                    const EngineWeightsB::Choice& weightsB = {}, bool wantsB = true)
{
    State& s = S();
    std::lock_guard<std::mutex> life(s.life);
    bool moved = true;
    {
        std::lock_guard<std::mutex> lock(s.mutex);
        if (!again && s.seen && s.seenName == latched)
        {
            // Nothing moved, unless the weights name now means other weights (the same list, other files)
            moved = !s.name.empty() && s.manifestOk &&
                    EngineRules::WeightsNumber(s.manifest, weightsName) != s.weightsNumber;
            // (the check on its worker is given the choice and ends by itself)
            if (!moved && (s.name.empty() || s.checking || !s.manifest.hasModelB))
                return;
        }
        if (moved)
        {
            s.seen = true;
            s.seenName = latched;
        }
    }
    if (!moved)
    {
        LookAtWeightsB(s, weightsB, wantsB);
        return;
    }
    StopWorker(s);
    StopWorkerB(s);
    Job job;
    bool inlineNow = false;
    {
        std::lock_guard<std::mutex> lock(s.mutex);
        s.name.clear();
        s.manifest = {};
        s.manifestOk = true;
        s.manifestNewer = false;
        s.kind = EngineRules::Kind::Nvfp4;
        s.gpuRefusal.clear();
        s.filesRefusal.clear();
        s.damaged.clear();
        s.dllFailed = false;
        s.dllReason.clear();
        s.verified = false;
        s.damagedB.clear();
        s.damagedBFrom.clear();
        s.modelBOld = false;
        s.modelBOk = false;
        // The weights set is not part of this check: LookAtWeightsB sees it as a new choice when the engine is ready
        // and a pass runs Model B. A request to look at it again is answered by that too.
        s.weightsB = {};
        s.droppedB = false;
        RetryBRequested() = false;
        s.wantedB = wantsB;
        s.weightsBState = EngineRules::WeightsBState::Stock;
        s.weightsBKey.clear();
        s.weightsBHold.reset();
        s.weightsNumber = -1;
        s.total = 0;
        s.checked = 0;
        s.checking = false;
        Route().Retry();
        Route().SetState(false, false, L"");
        if (latched.empty())
            return;

        const std::filesystem::path dir = root / latched;
        std::string text;
        {
            std::ifstream in(dir / L"set.txt", std::ios::binary);
            if (!in)
                return;
            text.assign((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
            if (text.size() > (1u << 20))
                text.clear();
        }
        if (!EngineRules::IsEngineManifest(text))
            return; // an ordinary kernel set: the forwarder's

        s.name = latched;
        s.root = root;
        s.weightsName = weightsName;
        s.manifest = EngineRules::ParseManifest(text);
        s.manifestOk = s.manifest.valid;
        s.manifestNewer = s.manifest.needsNewer;
        if (!s.manifest.modelBWarning.empty())
            LOG_WARN("Engine set: the Model B lines of '{}' are not used ({}); Model A runs, Preset B stays on the DLL",
                     latched, s.manifest.modelBWarning);
        if (!s.manifestOk)
        {
            LOG_ERROR("Engine set: set.txt of '{}' is not usable: {}", latched, s.manifest.error);
            Route().SetState(true, false, L"");
            return;
        }
        s.kind = s.manifest.kind;
        LatchedKind() = (int) s.kind;
        // Set before any return below: "nothing moved" compares it, and a refused GPU or folder must not make every
        // call read set.txt and warn again
        s.weightsNumber = EngineRules::WeightsNumber(s.manifest, weightsName);
        const bool rtx20Only = EngineRules::IsRtx20Only(s.manifest);
        s.gpuRefusal =
            EngineRules::GpuRefusal(s.gpuName, s.kind, s.vendorId, EngineRules::HasRtx20Code(s.manifest), rtx20Only);
        if (!s.gpuRefusal.empty())
        {
            LOG_WARN("{} engine: this GPU is {}; the set needs {}", EngineRules::KindLabel(s.kind), s.gpuRefusal,
                     EngineRules::KindGpuNeed(s.kind, rtx20Only));
            Route().SetState(true, false, L"");
            return;
        }
        // Only the files of the chosen weights name are looked at (a set holds several 300 MB weights files)
        const std::filesystem::path osFolder = root.parent_path();
        const EngineRules::FilesProbe probe = EngineRules::ProbeFilesFrom(osFolder, s.manifest, s.weightsNumber);
        if (probe.state != EngineRules::FilesState::Ok)
        {
            s.filesRefusal = EngineRules::FilesFromLine(s.manifest, probe.state);
            LOG_WARN("{} engine: {}{}", EngineRules::KindLabel(s.kind), s.filesRefusal,
                     probe.file.empty() ? std::string() : " (" + probe.file + ")");
            Route().SetState(true, false, L"");
            return;
        }
        const EngineRules::SetPaths paths = EngineRules::PathsFor(s.manifest, dir, osFolder);
        job.filesRoot = paths.filesRoot;
        job.dllPath = paths.dll;
        job.packDir = paths.pack.wstring();
        job.manifest = s.manifest;
        job.files = EngineRules::NeededFiles(s.manifest, s.weightsNumber);
        job.stamp = EngineRules::FolderStamp(job.filesRoot, job.files, text, "w=" + std::to_string(s.weightsNumber));
        for (const auto& f : job.files)
            s.total += f.size;
        // Model B's files (in the set's own folder, and the pack's that only it needs) have their own stamp: a damaged
        // one does not make Model A's files be read again, and a set without them is checked exactly as before
        if (s.manifest.hasModelB)
        {
            job.setDir = dir;
            job.filesB = s.manifest.filesB;
            job.packB = s.manifest.packB;
            job.stampB = EngineRules::FolderStamp(dir, job.filesB, text, "b=" + std::to_string(s.manifest.modelB));
            const std::string inPack = EngineRules::FolderStamp(job.filesRoot, job.packB, text, "packb");
            job.stampB = job.stampB.empty() || inPack.empty() ? std::string() : job.stampB + "|" + inPack;
            s.total += s.manifest.TotalBytesB();
            s.jobB = {};
            s.jobB.ownDir = dir / L"modelB";
            s.jobB.cacheRoot = root / L"cache";
            s.jobB.kernelSet = latched;
            s.jobB.stockNumber = s.manifest.modelB;
            s.jobB.kind = s.manifest.kind;
            s.jobB.stock = EngineRules::OwnRecordsOf(s.manifest); // (a valid list always has them)
            s.jobB.found = &s.readingB;
        }
        Route().SetState(true, false, job.packDir);
        s.checking = true;
        // Everything read before and the plugin loaded: nothing to wait for, so no pass runs on Base in between. Model
        // B's files count too: its stamp is only kept when they matched, so a damaged one is read on the worker (a
        // 229 MB check on the render thread is a stall of a quarter of a second). A chosen Preset B weights set is
        // never read here.
        inlineNow = Verified().Has(job.stamp) && (job.filesB.empty() || Verified().Has(job.stampB));
        if (!inlineNow)
            s.worker = std::thread(Verify, &s, job);
    }
    if (inlineNow)
        Verify(&s, std::move(job));
}

// True when the set failed for a reason the player can fix outside the game (a folder put there, a file copied again):
// a flip of the Neural Rendering switch then looks again
inline bool NeedsRetry()
{
    State& s = S();
    std::lock_guard<std::mutex> lock(s.mutex);
    return !s.name.empty() && (!s.filesRefusal.empty() || !s.damaged.empty() || !s.damagedB.empty() || s.dllFailed ||
                               Route().ModelBFailed());
}

// The files of the latched engine set are being checked (a worker thread reads them, then loads the plugin). The render
// path skips its Neural Rendering pass meanwhile instead of building Base: the stock DLL refuses cards under RTX 50,
// and that failure would stay after the check ends. Always ends: the worker clears it when it finishes, fails or is
// cancelled (Shutdown, a new OnLatch), and a refusal before the worker starts never sets it.
inline bool Checking() { return S().checking.load(); }

// The weights number the files were checked for (what the plugin is told to create with); 0 when no set is latched
inline int CheckedWeightsNumber()
{
    State& s = S();
    std::lock_guard<std::mutex> lock(s.mutex);
    return s.weightsNumber < 0 ? 0 : s.weightsNumber;
}

// The menu thread asks for a Try again; the render thread's next look at the latched set acts on it (TakeRetryRequest).
// Retry itself stops the check worker and writes the router's state, which does not belong on the menu thread while a
// frame may be using the engine.
inline std::atomic<bool>& RetryRequested()
{
    static std::atomic<bool> wanted { false };
    return wanted;
}
inline void RequestRetry() { RetryRequested().store(true); }
inline bool TakeRetryRequest() { return RetryRequested().exchange(false); }

// The player asked to try again after a refusal: forget the failure and check again
inline void Retry()
{
    State& s = S();
    std::string name, weights;
    std::filesystem::path root;
    bool wantsB = true;
    {
        std::lock_guard<std::mutex> lock(s.mutex);
        name = s.name;
        wantsB = s.wantedB;
        weights = s.weightsName;
        root = s.root;
    }
    if (!name.empty())
        OnLatch(name, root, weights, true, {}, wantsB); // (the next look brings the Preset B weights set)
}

// A check cut short here is started again by the next look at the latched set
inline void Shutdown()
{
    State& s = S();
    std::lock_guard<std::mutex> life(s.life);
    StopWorker(s);
    StopWorkerB(s);
    std::lock_guard<std::mutex> lock(s.mutex);
    s.weightsBHold.reset();
    s.seen = false;
}

// True when the latched set is an engine set (even one that cannot run: the forwarder must not be handed it)
inline bool EngineSetLatched()
{
    State& s = S();
    std::lock_guard<std::mutex> lock(s.mutex);
    return !s.name.empty();
}

// Part of the rebuild key: features built before the engine was ready ran on the DLL's own kernels
inline std::string KeyPart()
{
    State& s = S();
    std::lock_guard<std::mutex> lock(s.mutex);
    if (s.name.empty())
        return {};
    if (!s.verified || Route().FailedEarlier())
        return "|e=0";
    // Model B ready (and whether Default runs on it): the passes that moved onto or off the engine are built again. A
    // Model B that failed at create or evaluate is another key: Preset B is on the DLL until Try again, which changes
    // it back so Preset B is tried once more.
    if (!s.modelBOk)
        return "|e=1";
    if (Route().ModelBFailed())
        return "|e=1bf";
    // Other Model B records under the same weights set name (its file was put there later): another key too, and so is
    // the set's own Model B in place of records that would not start
    return (s.dllHasSmall ? "|e=1bs" : "|e=1b") + (Route().ModelBFellBack() ? "|wf" : s.weightsBKey);
}

// The Preset B weights set as the rebuild key names it: `setting`, or nothing when no pass of `presets` that uses it is
// on the DLL. The engine's passes are named by the records they run (KeyPart), so a set that is being unpacked, or that
// cannot be used, builds nothing again. A pass on the DLL reads the setting itself: another name is another build. So
// the first such pass that is added while a set is chosen, and the last one that goes, builds every pass again once.
inline std::string BuiltWeightsB(const std::string& setting, const std::vector<unsigned>& presets)
{
    State& s = S();
    {
        std::lock_guard<std::mutex> lock(s.mutex);
        if (s.name.empty() || !s.verified || !s.modelBOk)
            return setting;
    }
    for (const unsigned preset : presets)
        if (preset != 1 && !Route().PassRunsOnEngine(preset))
            return setting;
    return {};
}

// Whether the engine runs passes now (what the surfaces and the page are made for)
inline bool EngineRunning() { return Route().WouldRun() && Route().EngineFeatures() > 0; }

// The name of the latched engine set ("" = none)
inline std::string LatchedSetName()
{
    State& s = S();
    std::lock_guard<std::mutex> lock(s.mutex);
    return s.name;
}

// The latched engine set lists Model B (its files may still be checked): the render path then needs the model DLL's
// version
inline bool LatchedHasModelB()
{
    State& s = S();
    std::lock_guard<std::mutex> lock(s.mutex);
    return !s.name.empty() && s.manifestOk && s.manifest.hasModelB;
}

// Does the engine run a pass of this preset (EngineRules::ModelFor): the one answer the render path and the page share
inline bool PassOnEngine(unsigned preset) { return Route().PassRunsOnEngine(preset); }

// The model DLL has the small network (EngineRules::SmallModelIn of its file version). Told by the render path as soon
// as it knows the file; false until then, so Default and the legacy 3 stay on the DLL.
inline void SetModelDll(bool hasSmall)
{
    State& s = S();
    {
        std::lock_guard<std::mutex> lock(s.mutex);
        s.dllHasSmall = hasSmall;
    }
    Route().SetDllSmall(hasSmall);
}

// What became of the Preset B weights set `current` (the setting) on the latched set. Stock = nothing to say about it:
// none is chosen, the set does not run Model B, or the check has not looked at this one yet. Reading only once it is
// known that there is a file: a check that reads Model A's files says nothing about it.
inline EngineRules::WeightsBState WeightsBNow(const std::string& current)
{
    State& s = S();
    std::lock_guard<std::mutex> lock(s.mutex);
    if (current.empty() || s.name.empty() || !s.manifestOk || !s.manifest.hasModelB || s.weightsB.name != current ||
        s.droppedB)
        return EngineRules::WeightsBState::Stock;
    if (s.readingB)
        return EngineRules::WeightsBState::Reading;
    if (s.checking || s.preparingB || !s.modelBOk)
        return EngineRules::WeightsBState::Stock;
    return Route().ModelBFellBack() ? EngineRules::WeightsBState::CannotStart : s.weightsBState;
}

// The same with who runs Model B, for the menu and the Status page (EngineRules::UseOfModelB)
inline EngineRules::ModelBFacts ModelBNow(const std::string& currentWeightsB)
{
    EngineRules::ModelBFacts f;
    f.state = WeightsBNow(currentWeightsB);
    f.dllSmall = Route().DllHasSmall();
    State& s = S();
    std::lock_guard<std::mutex> lock(s.mutex);
    f.kernelSet = s.name;
    f.kind = s.kind;
    f.usable = EngineRules::ModelBUsable(!s.name.empty() && s.manifestOk && s.manifest.hasModelB,
                                         !s.gpuRefusal.empty() || !s.filesRefusal.empty(), s.checking,
                                         s.modelBOk && Route().WouldRun() && Route().ModelBReady());
    return f;
}

// The kind of the latched engine set (Nvfp4 when none is latched), and its name for the player ("NVFP4")
inline EngineRules::Kind LatchedKindNow()
{
    State& s = S();
    std::lock_guard<std::mutex> lock(s.mutex);
    return s.kind;
}
inline const char* LatchedLabel() { return EngineRules::KindLabel(LatchedKindNow()); }

inline EngineRules::Manifest CurrentManifest()
{
    State& s = S();
    std::lock_guard<std::mutex> lock(s.mutex);
    return s.manifest;
}

// The manifest of a set folder for the menu, read straight from disk (a set that was chosen but not latched yet has not
// been looked at by OnLatch). Not valid for an ordinary set or an unreadable one. The menu asks several times a frame:
// the answer is kept for a second.
inline EngineRules::Manifest ReadManifestUncached(const std::filesystem::path& root, const std::string& name);
inline EngineRules::Manifest ReadManifest(const std::filesystem::path& root, const std::string& name)
{
    static std::mutex m;
    static std::string keptName;
    static EngineRules::Manifest kept;
    static std::chrono::steady_clock::time_point at {};
    const auto now = std::chrono::steady_clock::now();
    std::lock_guard<std::mutex> lock(m);
    if (at == std::chrono::steady_clock::time_point {} || keptName != name || now - at > std::chrono::seconds(1))
    {
        kept = ReadManifestUncached(root, name);
        keptName = name;
        at = now;
    }
    return kept;
}

inline EngineRules::Manifest ReadManifestUncached(const std::filesystem::path& root, const std::string& name)
{
    if (name.empty() || EngineRules::SafeRelativePath(name).empty())
        return {};
    std::ifstream in(root / std::filesystem::path(name) / L"set.txt", std::ios::binary);
    if (!in)
        return {};
    std::string text((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
    if (text.size() > (1u << 20) || !EngineRules::IsEngineManifest(text))
        return {};
    return EngineRules::ParseManifest(text);
}

// What the Kernels page knows about a set folder without choosing it: names and sizes only, no file is read and no
// plugin is loaded. `greyed` = the list shows the set but it cannot be chosen (its folder is missing or another
// version), or this GPU can never run its kind. The card comes first: a set the card cannot run is no use with any
// folder, so its grey reason is the card's, and the folder is not asked about.
struct SetInfo
{
    bool engine = false;
    EngineRules::Manifest manifest;
    EngineRules::FilesState files = EngineRules::FilesState::Ok;
    std::string filesLine; // why it is greyed, in the words of the page
    bool greyed = false;
    bool gpuReason = false; // filesLine is the card's reason, not the folder's
};

inline SetInfo Inspect(const std::filesystem::path& root, const std::string& name, const std::string& weightsName,
                       const std::string& gpuName = std::string(), unsigned vendorId = 0)
{
    SetInfo info;
    if (name.empty() || EngineRules::SafeRelativePath(name).empty())
        return info;
    std::ifstream in(root / std::filesystem::path(name) / L"set.txt", std::ios::binary);
    if (!in)
        return info;
    std::string text((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
    if (text.size() > (1u << 20) || !EngineRules::IsEngineManifest(text))
        return info;
    info.engine = true;
    info.manifest = EngineRules::ParseManifest(text);
    if (!info.manifest.valid)
        return info; // the status line says the set is damaged (or needs a newer OptiScaler) when it is chosen
    const bool rtx20Only = EngineRules::IsRtx20Only(info.manifest);
    if (const std::string refusal = EngineRules::GpuRefusal(gpuName, info.manifest.kind, vendorId,
                                                            EngineRules::HasRtx20Code(info.manifest), rtx20Only);
        !refusal.empty())
    {
        info.filesLine = EngineRules::GpuLine(info.manifest.kind, refusal, rtx20Only);
        info.greyed = true;
        info.gpuReason = true;
        return info;
    }
    const auto probe = EngineRules::ProbeFilesFrom(root.parent_path(), info.manifest,
                                                   EngineRules::WeightsNumber(info.manifest, weightsName));
    info.files = probe.state;
    info.filesLine = EngineRules::FilesFromLine(info.manifest, probe.state);
    info.greyed = probe.state != EngineRules::FilesState::Ok;
    return info;
}

// What the menu shows (the adapter's short name and the pass count are the caller's)
inline EngineRules::EngineInput Input()
{
    State& s = S();
    EngineRules::EngineInput in;
    std::lock_guard<std::mutex> lock(s.mutex);
    in.name = s.name;
    in.kind = s.kind;
    if (!s.manifest.dll.empty())
        in.dllName = s.manifest.dll;
    in.manifestOk = s.manifestOk;
    in.manifestNewer = s.manifestNewer;
    in.gpuRefusal = s.gpuRefusal;
    in.rtx20Only = EngineRules::IsRtx20Only(s.manifest);
    in.checking = s.checking.load();
    in.checkedBytes = s.checked.load();
    in.totalBytes = s.total;
    in.damagedFile = s.damaged;
    in.filesRefusal = s.filesRefusal;
    in.filesFrom = s.manifest.filesFrom;
    in.filesVersion = s.manifest.filesVersion;
    in.dllFailed = s.dllFailed;
    in.dllReason = s.dllReason;
    in.hasModelB = s.manifest.hasModelB;
    in.modelBReady = s.modelBOk && Route().ModelBReady();
    in.modelBFile = s.damagedB;
    in.modelBFileFrom = s.damagedBFrom;
    in.modelBOld = s.modelBOld;
    in.modelBDidFail = Route().ModelBFailed();
    in.modelBFailed = in.modelBDidFail ? Route().ModelBReason() : std::string();
    in.createReason = Route().FailureReason();
    in.failedEarlier = Route().FailedEarlier();
    in.engineRunning = EngineRunning();
    return in;
}
} // namespace DlssNr::Engine
