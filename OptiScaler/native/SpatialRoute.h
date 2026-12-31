#pragma once

// Who finishes a frame whose FSR 1 pass was replaced on D3D12 (native/SpatialSession.h), and how an HDR game's picture
// is read there. Pure, so a host test can run it (tests/fsr1_route_smoke.cpp).
//
// The replacement upscales inside the game's own command list. On its own it also feeds frame generation from there,
// and Optical F5Low's present step stands aside, Neural Rendering with it. With [Upscalers] ReplaceGameFsr1KeepF5Low
// the replacement only upscales: Optical F5Low then runs at the present as it does in a game without the replacement,
// with NR on the finished picture and frame generation fed from it. The two have a producer (flow, guides, history)
// each.

namespace native::fsr1
{
struct F5LowModes
{
    bool keep;           // [Upscalers] ReplaceGameFsr1KeepF5Low
    bool nativeMotion;   // [DlssNr] NativeMotion
    bool nativeUpscaler; // [DlssNr] NativeUpscaler, the "NR + frame generation" mode
};

// Only in the mode that feeds frame generation itself. In the others the present step would put NR on the picture while
// frame generation still took its inputs, and a picture without NR, from the replaced pass.
inline bool F5LowFinishesFrame(const F5LowModes& m) { return m.keep && m.nativeMotion && m.nativeUpscaler; }

// [Upscalers] ReplaceGameFsr1Hdr: what the values going into the game's FSR 1 pass mean while the screen is HDR. The
// swap chain does not say: the game may encode its picture before this pass or after it.
enum class HdrInput
{
    Off,     // not known: the game's own FSR 1 stays (default)
    Encoded, // already in display encoding (PQ), as FSR 1 is meant to be fed
    Linear,  // linear light, 1.0 = 80 nits
};

inline HdrInput HdrInputFromIni(int value)
{
    return value == 1 ? HdrInput::Encoded : value == 2 ? HdrInput::Linear : HdrInput::Off;
}

struct PictureRoute
{
    bool replace; // false: leave the game's pass alone
    bool linear;  // the upscaler gets its HDR flag
    bool pq;      // the flow measures PQ values
};

inline PictureRoute RoutePicture(bool hdrScreen, HdrInput input)
{
    if (!hdrScreen)
        return { true, false, false };

    return { input != HdrInput::Off, input == HdrInput::Linear, input == HdrInput::Encoded };
}
} // namespace native::fsr1
