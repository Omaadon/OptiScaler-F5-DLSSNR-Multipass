// Host check of native/SpatialRoute.h: who finishes a frame whose FSR 1 pass was replaced, and how an HDR picture is read.
// cl /std:c++20 /EHsc /W4 tests/fsr1_route_smoke.cpp
#include "../OptiScaler/native/SpatialRoute.h"

#include <cstdio>
#include <initializer_list>

using namespace native::fsr1;

static int fails = 0;
#define CHECK(c)                                                                                                       \
    do                                                                                                                 \
    {                                                                                                                  \
        if (!(c))                                                                                                      \
        {                                                                                                              \
            printf("FAIL line %d: %s\n", __LINE__, #c);                                                                \
            ++fails;                                                                                                   \
        }                                                                                                              \
    } while (0)

int main()
{
    // Optical F5Low finishes the frame only when asked to, and only in the mode that also feeds frame generation
    CHECK(F5LowFinishesFrame({ true, true, true }));
    CHECK(!F5LowFinishesFrame({ false, true, true }));
    CHECK(!F5LowFinishesFrame({ true, false, true }));
    CHECK(!F5LowFinishesFrame({ true, true, false }));

    // An unknown ini value is off, not a guess
    CHECK(HdrInputFromIni(0) == HdrInput::Off);
    CHECK(HdrInputFromIni(1) == HdrInput::Encoded);
    CHECK(HdrInputFromIni(2) == HdrInput::Linear);
    CHECK(HdrInputFromIni(3) == HdrInput::Off);
    CHECK(HdrInputFromIni(-1) == HdrInput::Off);

    // SDR: always replaced, whatever the HDR setting says
    for (const auto input : { HdrInput::Off, HdrInput::Encoded, HdrInput::Linear })
    {
        const auto sdr = RoutePicture(false, input);
        CHECK(sdr.replace && !sdr.linear && !sdr.pq);
    }

    // HDR: refused by default, else exactly one reading
    CHECK(!RoutePicture(true, HdrInput::Off).replace);
    const auto encoded = RoutePicture(true, HdrInput::Encoded);
    CHECK(encoded.replace && !encoded.linear && encoded.pq);
    const auto linear = RoutePicture(true, HdrInput::Linear);
    CHECK(linear.replace && linear.linear && !linear.pq);

    if (fails == 0)
        printf("PASS\n");

    return fails == 0 ? 0 : 1;
}
